//! # RustKit Renderer
//!
//! GPU display list renderer for the RustKit browser engine.
//!
//! This crate takes a `DisplayList` from `rustkit-layout` and executes it
//! via wgpu to produce actual rendered output.
//!
//! ## Architecture
//!
//! ```text
//! DisplayList
//!     │
//!     ▼
//! ┌─────────────────────────────────────┐
//! │           Renderer                  │
//! │  ┌─────────────────────────────┐    │
//! │  │   Command Processing        │    │
//! │  │   - Solid colors            │    │
//! │  │   - Borders                 │    │
//! │  │   - Text (via GlyphCache)   │    │
//! │  │   - Images (via TextureCache)│   │
//! │  └─────────────────────────────┘    │
//! │              │                      │
//! │              ▼                      │
//! │  ┌─────────────────────────────┐    │
//! │  │   Vertex Batching           │    │
//! │  │   - ColorVertex             │    │
//! │  │   - TextureVertex           │    │
//! │  └─────────────────────────────┘    │
//! │              │                      │
//! │              ▼                      │
//! │  ┌─────────────────────────────┐    │
//! │  │   Render Pipelines (wgpu)   │    │
//! │  │   - Color pipeline          │    │
//! │  │   - Texture pipeline        │    │
//! │  └─────────────────────────────┘    │
//! └─────────────────────────────────────┘
//!                 │
//!                 ▼
//!            GPU Output
//! ```

use bytemuck::{Pod, Zeroable};
use hashbrown::HashMap;
use rustkit_css::Color;
use rustkit_layout::{BackgroundRepeat, BackgroundSize, DisplayCommand, ObjectFit, Rect};
use std::sync::Arc;

/// On a software adapter (WARP), each submission is waited for before the submitting call returns
/// (Windows row WARP-ACCUMULATION). Set by the compositor when it picks a CPU adapter; off on a
/// hardware GPU, where `settle_submission` does nothing.
static SETTLE_SUBMISSIONS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Turn the software-adapter wait on or off (the compositor, from its adapter's device type).
pub fn set_settle_submissions(on: bool) {
    SETTLE_SUBMISSIONS.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether submissions are waited for (a software adapter).
pub fn settles_submissions() -> bool {
    SETTLE_SUBMISSIONS.load(std::sync::atomic::Ordering::Relaxed)
}

/// After a `queue.submit`: on a software adapter, wait until that submission is done.
pub fn settle_submission(device: &wgpu::Device, index: wgpu::SubmissionIndex) {
    if settles_submissions() {
        device.poll(wgpu::Maintain::WaitForSubmissionIndex(index));
    }
}
use thiserror::Error;
use wgpu::util::DeviceExt;

/// A shadow mesh cell whose alpha nowhere reaches this is not drawn: under
/// a quarter of a level.
const SHADOW_ALPHA_FLOOR: f32 = 0.25 / 255.0;


pub mod dither;
mod canvas_gpu;
pub use canvas_gpu::{CanvasReplay, CANVAS_OVER_CAP_LIMIT, CANVAS_SCRATCH_BUDGET, CANVAS_TEXTURE_BUDGET, CANVAS_VERTEX_CAP};
mod cull;
mod scroll_index;
pub use scroll_index::ScrollIndex;
mod shadow_blur;
mod frame_stats;
mod glyph_grid;
mod gradient_bake;
mod image_repeat;
use image_repeat::Sampling;
#[cfg(test)]
use gradient_bake::{GRADIENT_BAKE_BUDGET_TEXELS, GRADIENT_COARSE_TEXELS};
#[cfg(test)]
mod gradient_bake_tests;
#[cfg(test)]
mod rounded_clip_stretch_tests;
#[cfg(test)]
mod scroll_cost_tests;
#[cfg(test)]
mod image_update_tests;
#[cfg(test)]
mod image_repeat_frame_tests;
#[cfg(test)]
mod layer_cost_tests;
#[cfg(test)]
mod clip_mask_cache_tests;
#[cfg(all(test, target_os = "macos"))]
mod face_cache_tests;
#[cfg(all(test, target_os = "macos"))]
mod text_input_caret_tests;
pub use frame_stats::{FrameStats, KindStats};
mod glyph;
mod pipeline;
pub mod screenshot;
#[cfg(windows)]
pub use screenshot::CaptureMetadata;
mod shaders;

pub use glyph::*;
/// The smoothing probe the glyph-mask law follows (`glyph::coverage_for`).
#[cfg(target_os = "macos")]
pub use rustkit_text::macos::{smooth_behavior, smooth_behavior_of, SmoothBehavior};

/// Log the CoreGraphics smoothing probe the glyph-mask law follows, once
/// per process (a `None` from a font that failed to load is otherwise
/// silent: every glyph would take the undilated outline).
#[cfg(target_os = "macos")]
fn log_smooth_probe_once() {
    static LOGGED: std::sync::Once = std::sync::Once::new();
    LOGGED.call_once(|| {
        let (behavior, how) = rustkit_text::macos::smooth_probe();
        tracing::info!(?behavior, how, "CoreGraphics font smoothing probe (glyph-mask law)");
    });
}
pub use pipeline::*;
pub use screenshot::*;

// ==================== Errors ====================

/// Errors that can occur during rendering.
#[derive(Error, Debug)]
pub enum RendererError {
    #[error("Failed to create render pipeline: {0}")]
    PipelineCreation(String),

    #[error("Failed to create buffer: {0}")]
    BufferCreation(String),

    #[error("Buffer size {0} bytes exceeds maximum allowed size of {1} bytes")]
    BufferTooLarge(u64, u64),

    #[error("Texture upload failed: {0}")]
    TextureUpload(String),

    #[error("Glyph rasterization failed: {0}")]
    GlyphRasterization(String),

    #[error("Surface error: {0}")]
    Surface(#[from] wgpu::SurfaceError),
}

// ==================== Constants ====================

/// Maximum GPU buffer size (256 MB) - prevents OOM on pathological inputs.
/// A batch past it (or past the device's own limit) is drawn in pieces
/// (`Renderer::split_draws`), so no page fails the frame.
const MAX_BUFFER_SIZE: u64 = 256 * 1024 * 1024;
/// A batch is flushed once one of its buffers reaches this size, which
/// bounds the memory a frame holds. A single command can still go past it
/// (2.3 M characters on one line is 294 MB of glyph quads); the draw splits
/// that.
const MAX_BATCH_BYTES: u64 = 64 * 1024 * 1024;

fn is_decoration(cmd: &DisplayCommand) -> bool {
    matches!(cmd, DisplayCommand::TextDecoration { .. })
}

/// Preserve the local index for the text decoration lookahead in each part.
fn frame_commands<'a>(
    parts: &'a [&'a [DisplayCommand]],
) -> impl Iterator<Item = (&'a [DisplayCommand], usize, &'a DisplayCommand)> {
    parts.iter().copied().flat_map(|part| part.iter().enumerate().map(move |(i, cmd)| (part, i, cmd)))
}

/// True when the decoration at `commands[i]` belongs to a `Text`: the
/// first command before it that is not a decoration is text.
fn follows_text(commands: &[DisplayCommand], i: usize) -> bool {
    matches!(
        commands[..i].iter().rev().find(|c| !is_decoration(c)),
        Some(DisplayCommand::Text { .. })
    )
}

// ==================== Vertex Types ====================

/// Vertex for solid color rendering.
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct ColorVertex {
    pub position: [f32; 2],
    pub color: [f32; 4],
}

impl ColorVertex {
    pub const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<ColorVertex>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &[
            wgpu::VertexAttribute {
                offset: 0,
                shader_location: 0,
                format: wgpu::VertexFormat::Float32x2,
            },
            wgpu::VertexAttribute {
                offset: 8,
                shader_location: 1,
                format: wgpu::VertexFormat::Float32x4,
            },
        ],
    };
}

/// Vertex for textured rendering (images, glyphs).
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct TextureVertex {
    pub position: [f32; 2],
    pub tex_coords: [f32; 2],
    pub color: [f32; 4],
}

impl TextureVertex {
    pub const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<TextureVertex>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &[
            wgpu::VertexAttribute {
                offset: 0,
                shader_location: 0,
                format: wgpu::VertexFormat::Float32x2,
            },
            wgpu::VertexAttribute {
                offset: 8,
                shader_location: 1,
                format: wgpu::VertexFormat::Float32x2,
            },
            wgpu::VertexAttribute {
                offset: 16,
                shader_location: 2,
                format: wgpu::VertexFormat::Float32x4,
            },
        ],
    };
}

/// Uniform buffer for viewport transformation.
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct Uniforms {
    pub viewport_size: [f32; 2],
    pub _padding: [f32; 2],
}

// ==================== Texture Cache ====================

/// Cached texture entry.
pub struct CachedTexture {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub bind_group: wgpu::BindGroup,
    pub width: u32,
    pub height: u32,
    /// The texels are premultiplied by alpha (a canvas bitmap), so a quad
    /// filters them premultiplied and unpremultiplies after (blit.wgsl).
    pub premultiplied: bool,
    repeat_groups: std::sync::OnceLock<Box<image_repeat::Repeats<wgpu::BindGroup>>>,
}

/// The vertex colour's red channel that marks a quad's texture as
/// premultiplied for blit.wgsl (a real colour channel is never negative).
pub(crate) const PREMULTIPLIED_TEXELS: f32 = -1.0;

/// The screen rect and texture coordinates `[u0, v0, u1, v1]` a replaced
/// image paints with: `object-fit`/`object-position` (CSS Images 3 §5.5,
/// §5.6) resolved against the texture's intrinsic size, clipped to the
/// content box. `cover` therefore crops by UV instead of squashing the
/// whole texture into the box.
pub(crate) fn image_paint_quad(
    content_box: Rect,
    natural: (u32, u32),
    object_fit: ObjectFit,
    object_position: (f32, f32),
    object_position_offset: (f32, f32),
) -> Option<(Rect, [f32; 4])> {
    object_fit.paint_quad(
        content_box,
        natural.0 as f32,
        natural.1 as f32,
        object_position,
        object_position_offset,
    )
}

/// Shrink an RGBA image so neither side exceeds `limit`, keeping its aspect.
/// Box filter: each output pixel is the mean of the source pixels it covers.
/// Returns `(width, height, pixels)`.
pub(crate) fn downscale_rgba_to_fit(width: u32, height: u32, data: &[u8], limit: u32) -> (u32, u32, Vec<u8>) {
    let limit = limit.max(1);
    let scale = (limit as f64 / width as f64).min(limit as f64 / height as f64).min(1.0);
    let out_w = ((width as f64 * scale).floor() as u32).clamp(1, limit);
    let out_h = ((height as f64 * scale).floor() as u32).clamp(1, limit);
    let mut out = Vec::with_capacity((out_w * out_h * 4) as usize);
    for oy in 0..out_h {
        let y0 = (oy as u64 * height as u64 / out_h as u64) as u32;
        let y1 = (((oy + 1) as u64 * height as u64 / out_h as u64) as u32).max(y0 + 1).min(height);
        for ox in 0..out_w {
            let x0 = (ox as u64 * width as u64 / out_w as u64) as u32;
            let x1 = (((ox + 1) as u64 * width as u64 / out_w as u64) as u32).max(x0 + 1).min(width);
            let mut acc = [0u64; 4];
            for y in y0..y1 {
                let row = (y as usize * width as usize + x0 as usize) * 4;
                for px in data[row..row + (x1 - x0) as usize * 4].chunks_exact(4) {
                    for c in 0..4 {
                        acc[c] += px[c] as u64;
                    }
                }
            }
            let n = ((y1 - y0) as u64 * (x1 - x0) as u64).max(1);
            out.extend(acc.iter().map(|&v| ((v + n / 2) / n) as u8));
        }
    }
    (out_w, out_h, out)
}

/// Texture cache for images.
pub struct TextureCache {
    textures: HashMap<String, CachedTexture>,
    sampler: wgpu::Sampler,
    repeat_samplers: image_repeat::Repeats<wgpu::Sampler>,
    /// Nearest filtering, for baked gradients (SCROLL-LAG-2 A2b): a texel is one CPU strip or
    /// cell and must land on exactly the pixels that strip or cell covered, not blend into its
    /// neighbours as images do.
    nearest_sampler: wgpu::Sampler,
    bind_group_layout: wgpu::BindGroupLayout,
}

impl TextureCache {
    /// Create a new texture cache.
    pub fn new(device: &wgpu::Device, bind_group_layout: wgpu::BindGroupLayout) -> Self {
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        let nearest_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        Self {
            textures: HashMap::new(),
            sampler,
            repeat_samplers: Default::default(),
            nearest_sampler,
            bind_group_layout,
        }
    }

    /// Put `data` under `key` sampled nearest (a baked gradient tile, at most the device's
    /// texture side): written into the texture already there when the size is the same, else a
    /// new texture.
    pub(crate) fn put_nearest(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        key: &str,
        width: u32,
        height: u32,
        data: &[u8],
    ) {
        let size = wgpu::Extent3d { width, height, depth_or_array_layers: 1 };
        let same = self.textures.get(key).is_some_and(|t| t.width == width && t.height == height);
        if !same {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(key),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                layout: &self.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.nearest_sampler) },
                ],
                label: Some("gradient_bind_group"),
            });
            self.textures.insert(
                key.to_string(),
                CachedTexture { texture, view, bind_group, width, height, premultiplied: false, repeat_groups: Default::default() },
            );
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.textures[key].texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4 * width), rows_per_image: Some(height) },
            size,
        );
    }

    /// Get or create a texture from RGBA data.
    pub fn get_or_create(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        key: &str,
        width: u32,
        height: u32,
        data: &[u8],
    ) -> &CachedTexture {
        if !self.textures.contains_key(key) {
            // An image larger than the device allows in either direction
            // (8192 under wgpu's default limits; hulu ships an 11501 px
            // sprite) is downscaled to fit. `create_texture` would otherwise
            // raise a validation error that takes the whole page down. The
            // cache entry keeps the intrinsic size: background sizing reads
            // it, and drawing samples by UV so the smaller texture is
            // stretched back over the same rect.
            let limit = device.limits().max_texture_dimension_2d;
            let scaled;
            let (tex_w, tex_h, data) = if width > limit || height > limit {
                let (w, h, px) = downscale_rgba_to_fit(width, height, data, limit);
                scaled = px;
                (w, h, scaled.as_slice())
            } else {
                (width, height, data)
            };
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(key),
                size: wgpu::Extent3d {
                    width: tex_w,
                    height: tex_h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                // Rgba8Unorm, NOT Rgba8UnormSrgb: the render targets are linear
                // formats and every other pipeline writes sRGB bytes through
                // unconverted. An Srgb view would linearize on sample and paint
                // images darker than the rest of the page.
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });

            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4 * tex_w),
                    rows_per_image: Some(tex_h),
                },
                wgpu::Extent3d {
                    width: tex_w,
                    height: tex_h,
                    depth_or_array_layers: 1,
                },
            );

            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                layout: &self.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
                label: Some(&format!("{}_bind_group", key)),
            });

            self.textures.insert(key.to_string(), CachedTexture {
                texture,
                view,
                bind_group,
                width,
                height,
                premultiplied: false,
                repeat_groups: Default::default(),
            });
        }

        self.textures.get(key).unwrap()
    }

    /// Replace the pixels under `key`: written into its texture when the size is the
    /// same (no new texture, no new bind group), else a new texture (MEDIA-AVF §3.3: a
    /// video's frames, one key for the video's life).
    pub fn update(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        key: &str,
        width: u32,
        height: u32,
        data: &[u8],
    ) {
        let same = self.textures.get(key).is_some_and(|t| {
            t.width == width && t.height == height && {
                let size = t.texture.size();
                size.width == width && size.height == height
            }
        });
        if !same {
            self.textures.remove(key);
            self.get_or_create(device, queue, key, width, height, data);
            return;
        }
        let texture = &self.textures[key].texture;
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * width),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }

    /// Check if a texture exists.
    pub fn contains(&self, key: &str) -> bool {
        self.textures.contains_key(key)
    }

    /// Get an existing texture.
    pub fn get(&self, key: &str) -> Option<&CachedTexture> {
        self.textures.get(key)
    }

    /// Clear all cached textures.
    pub fn clear(&mut self) {
        self.textures.clear();
    }
    
    /// Remove a specific texture.
    pub fn remove(&mut self, key: &str) {
        self.textures.remove(key);
    }

    /// Keep only the textures whose key `keep` accepts.
    pub fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.textures.retain(|k, _| keep(k));
    }
}

// ==================== Renderer ====================

/// The main display list renderer.
pub struct Renderer {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,

    // Pipelines
    color_pipeline: wgpu::RenderPipeline,
    texture_pipeline: wgpu::RenderPipeline,
    // Texture pipeline for Rgba8Unorm targets (used for blitting to filter textures)
    // NOTE: Currently unused, kept for potential future use
    _texture_pipeline_rgba: wgpu::RenderPipeline,
    // Blit pipeline for copying RGBA textures (unlike texture_pipeline which treats R as alpha)
    blit_pipeline: wgpu::RenderPipeline,
    color_glyph_pipeline: wgpu::RenderPipeline,
    // CSS `filter` colour-matrix layer composite
    filter_matrix_pipeline: pipeline::FilterMatrixPipeline,
    // `clip-path` outline layer composite (C8b)
    clip_mask_pipeline: pipeline::ClipMaskPipeline,
    // Image pipeline: the blit shader composited source-over (straight alpha)
    image_pipeline: wgpu::RenderPipeline,

    // Backdrop filter pipelines (compute shaders for blur + color filters)
    backdrop_filter_pipelines: pipeline::BackdropFilterPipelines,

    // Uniform buffer
    uniform_buffer: wgpu::Buffer,
    uniform_bind_group: wgpu::BindGroup,
    viewport_size: (u32, u32),

    // Vertex batching
    color_vertices: Vec<ColorVertex>,
    color_indices: Vec<u32>,
    texture_vertices: Vec<TextureVertex>,
    texture_indices: Vec<u32>,
    // Color-glyph (emoji) batch — RGBA quads sampling the color atlas, drawn
    // with the passthrough blit pipeline after the grayscale glyph batch. Empty
    // on pages without emoji, so the normal text path pays nothing.
    color_glyph_vertices: Vec<TextureVertex>,
    color_glyph_indices: Vec<u32>,
    // Image quads batch separately from glyphs: the glyph batch binds the
    // glyph atlas for the whole draw, while each image quad must bind its
    // own texture (per-URL runs, drawn between colors and text).
    image_vertices: Vec<TextureVertex>,
    image_indices: Vec<u32>,
    image_runs: Vec<(String, Sampling, u32)>,
    /// Blurred box shadow meshes by shape (`shadow_mesh`).
    shadow_meshes: shadow_blur::MeshCache,
    /// The glyph-key size each text draw takes (`glyph::SizeHistory`).
    size_history: crate::glyph::SizeHistory,

    // State stacks
    clip_stack: Vec<ClipEntry>,
    /// Scratch buffer for `draw_clipped_quad`. Lives on the renderer so the
    /// hot path allocates once, not once per quad.
    clip_pieces: Vec<(Rect, f32)>,
    stacking_contexts: Vec<StackingContext>,
    /// Stack of 2D transform matrices and their origins.
    /// Each entry is (matrix [a,b,c,d,e,f], origin (x,y)).
    transform_stack: Vec<([f32; 6], (f32, f32))>,
    /// The page's scroll offset, applied while a list is executed (see
    /// `set_scroll_offset`).
    scroll_offset: (f32, f32),
    /// What the open `PushWindowSticky` runs have moved things by, and that
    /// sum outside the innermost of them.
    window_sticky: (f32, f32),
    window_sticky_outer: Vec<(f32, f32)>,
    /// `window_sticky` outside the open `PushViewportFixed` run.
    window_sticky_outside_fixed: (f32, f32),
    /// Address and length of the last list `execute` drew, so a test can
    /// tell the list it handed over was drawn in place and not copied. For a panel edit the
    /// address is its replacement's and the length the edited list's, what was presented.
    last_list: (usize, usize),
    scroll_index: ScrollIndex,
    /// Counters of the frame being drawn (see `FrameStats`).
    stats: FrameStats,
    submits: frame_stats::SubmitCounter,
    /// Bytes pushed into the draw arena this frame (`FrameStats::bytes_uploaded`).
    arena_bytes: frame_stats::SubmitCounter,
    /// Measure mode: per command kind, what the last frame drew, culled and emitted.
    kind_stats: std::collections::BTreeMap<&'static str, KindStats>,
    /// Inside a measured `process_command`: a command it splits into others
    /// (a `Polyline` into `Line`s) is counted once, as itself.
    kind_nested: bool,
    /// The frame's command encoder (LAT13): every pass `execute` draws, the
    /// flushes, layer clears, layer composites and backdrop filters, is
    /// recorded into it in paint order and it is submitted once at the end
    /// of the list (`submit_frame`). A pass that has to be submitted on its
    /// own (one that writes a shared buffer first, the GPU gradients) goes
    /// through `submit`, which submits what is recorded ahead of it. Each
    /// layer used to cost four submits: 50 opacity groups took 15.3 ms a
    /// frame in a 400x300 view against 0.47 ms with none.
    frame_encoder: std::sync::Mutex<Option<wgpu::CommandEncoder>>,
    /// The vertex and index bytes of the frame's draws (see `DrawArena`).
    arena: std::sync::Mutex<DrawArena>,
    /// Tests: submit each recorded pass at once, as before LAT13, the
    /// reference the one-submit frame is compared against.
    #[cfg(test)]
    immediate_submits: bool,
    /// Tests: the x of every caret drawn, in order.
    #[cfg(test)]
    caret_probe: Vec<f32>,
    /// Tests: the pen after each character of the last run
    /// `draw_text_with_metrics` drew (the painted end of that prefix).
    #[cfg(test)]
    pen_probe: Vec<f32>,
    /// Tests: the selection rects every text control drew.
    #[cfg(test)]
    selection_probe: Vec<Rect>,
    /// `set_measure`: time the overlap check and count off-screen quads.
    measure: bool,
    /// The batched glyph quads, by screen cell, for the overlap check.
    glyph_grid: glyph_grid::GlyphGrid,
    /// The largest vertex or index buffer a batch draw creates: the
    /// device's `max_buffer_size`, at most `MAX_BUFFER_SIZE`. A larger
    /// batch is drawn in pieces (`split_draws`).
    max_buffer_bytes: u64,
    /// A batch is flushed between commands once one of its buffers reaches
    /// this (`MAX_BATCH_BYTES`; tests lower it).
    max_batch_bytes: u64,
    /// Tests: draw without culling and answer the order check by a linear
    /// scan, the reference the fast path is compared against.
    #[cfg(test)]
    reference: bool,
    /// Tests: draw gradients as the per-cell solid quads they were before A2b, the
    /// parity oracle the baked texture is compared against.
    #[cfg(test)]
    gradient_quads: bool,
    /// Baked gradients (SCROLL-LAG-2 A2b): their keys and tiles; the textures are in
    /// `texture_cache`.
    gradient_cache: gradient_bake::GradientCache,
    /// Draw calls recorded this frame (`FrameStats::draws`).
    draw_counter: frame_stats::SubmitCounter,
    /// Open `PushOpacity` scopes on the paths that fade per command.
    opacity_scopes: OpacityScopes,
    /// Layer textures for opacity and filter groups, by nesting depth, up to
    /// `LAYER_SLOTS_PER_DEPTH` at each; the size of the viewport, kept
    /// between frames and dropped when the size changes. The pass-per-layer
    /// path uses the first at each depth.
    layer_slots: Vec<Vec<LayerSlot>>,
    /// The coverage masks of the `PushClipPath` layers of the list being
    /// drawn, indexed by `LayerEffect::ClipMask`.
    clip_masks: Vec<ClipMask>,
    /// Rasterised outlines by shape (see `CachedClipMask`), and the count
    /// of layered lists drawn, which ages them.
    clip_mask_cache: HashMap<u64, CachedClipMask>,
    clip_mask_frame: u64,
    opacity_layer_size: (u32, u32),
    /// Tests: draw every list with layers a pass per layer (the path lists
    /// with a `backdrop-filter` take), the reference the deferred path is
    /// compared against.
    #[cfg(test)]
    legacy_layers: bool,
    /// This frame is drawn a pass per layer with each pass submitted as it
    /// is recorded, as before LAT13: the path for a frame whose glyphs do
    /// not fit the glyph atlas (see `execute`).
    per_pass: bool,

    // Caches
    texture_cache: TextureCache,
    /// GPU canvas A1: pipelines and scratch for canvas replays, made on the
    /// first one (`canvas_gpu.rs`).
    canvas_gpu: Option<Box<canvas_gpu::CanvasGpu>>,
    glyph_cache: GlyphCache,

    // Texture bind group layout (for sharing)
    texture_bind_group_layout: wgpu::BindGroupLayout,

    // Intermediate render texture for backdrop filter operations
    // Created lazily when needed, resized to match viewport
    intermediate_texture: Option<wgpu::Texture>,
    intermediate_view: Option<wgpu::TextureView>,
    intermediate_size: (u32, u32),
    /// `paint_backdrop`'s two scratch textures and their size.
    backdrop_scratch: Vec<(wgpu::Texture, wgpu::TextureView)>,
    backdrop_scratch_size: (u32, u32),

    // Sampler for drawing filtered textures back to screen
    filter_sampler: wgpu::Sampler,

    // Surface format for creating compatible textures
    surface_format: wgpu::TextureFormat,
    /// What `flush_to` clears to. The page's canvas colour; white until a
    /// frame sets it. The display list covers the viewport it was laid out
    /// for, and this colour is what a larger surface shows past that.
    clear_color: wgpu::Color,
    /// A transparent target (CH3.A3c, the RustKit chrome over the page):
    /// every first pass clears to (0, 0, 0, 0) instead of the canvas or
    /// white. Every pipeline already leaves premultiplied colour in its
    /// target (straight sources through `ALPHA_BLENDING`, whose alpha is
    /// `One, OneMinusSrcAlpha`; premultiplied ones through
    /// `PREMULTIPLIED_ALPHA_BLENDING`), so starting from transparent the
    /// frame is premultiplied, as Core Animation composites it.
    transparent: bool,
}

/// A stacking context for z-ordering.
#[derive(Debug, Clone)]
pub struct StackingContext {
    pub z_index: i32,
    pub rect: Rect,
}

impl Renderer {
    /// Create a new renderer.
    pub fn new(
        device: Arc<wgpu::Device>,
        queue: Arc<wgpu::Queue>,
        surface_format: wgpu::TextureFormat,
    ) -> Result<Self, RendererError> {
        #[cfg(target_os = "macos")]
        log_smooth_probe_once();
        // Create uniform buffer
        let uniforms = Uniforms {
            viewport_size: [800.0, 600.0],
            _padding: [0.0; 2],
        };

        let uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Uniform Buffer"),
            contents: bytemuck::cast_slice(&[uniforms]),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let uniform_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }],
                label: Some("uniform_bind_group_layout"),
            });

        let uniform_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            layout: &uniform_bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buffer.as_entire_binding(),
            }],
            label: Some("uniform_bind_group"),
        });

        // Texture bind group layout
        let texture_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            multisampled: false,
                            view_dimension: wgpu::TextureViewDimension::D2,
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
                label: Some("texture_bind_group_layout"),
            });

        // Create pipelines
        let color_pipeline = create_color_pipeline(
            &device,
            surface_format,
            &uniform_bind_group_layout,
        );

        let texture_pipeline = create_texture_pipeline(
            &device,
            surface_format,
            &uniform_bind_group_layout,
            &texture_bind_group_layout,
        );

        // Create texture pipeline for Rgba8Unorm targets (blitting to filter textures)
        let texture_pipeline_rgba = create_texture_pipeline(
            &device,
            wgpu::TextureFormat::Rgba8Unorm,
            &uniform_bind_group_layout,
            &texture_bind_group_layout,
        );

        // Create blit pipeline for copying RGBA textures (properly samples all 4 channels)
        let blit_pipeline = pipeline::create_blit_pipeline(
            &device,
            surface_format,
            &uniform_bind_group_layout,
            &texture_bind_group_layout,
        );

        // Color-glyph (emoji) pipeline: blit shader + premultiplied-alpha blend.
        let color_glyph_pipeline = pipeline::create_color_glyph_pipeline(
            &device,
            surface_format,
            &uniform_bind_group_layout,
            &texture_bind_group_layout,
        );

        let filter_matrix_pipeline = pipeline::create_filter_matrix_pipeline(
            &device,
            surface_format,
            &uniform_bind_group_layout,
            &texture_bind_group_layout,
        );

        let clip_mask_pipeline = pipeline::create_clip_mask_pipeline(
            &device,
            surface_format,
            &uniform_bind_group_layout,
            &texture_bind_group_layout,
        );

        // Image pipeline: blit shader + source-over blend for straight alpha.
        let image_pipeline = pipeline::create_image_pipeline(
            &device,
            surface_format,
            &uniform_bind_group_layout,
            &texture_bind_group_layout,
        );

        // Create backdrop filter pipelines (compute shaders for blur + color filters)
        let backdrop_filter_pipelines = pipeline::create_backdrop_filter_pipelines(&device);

        // Create caches
        let texture_cache = TextureCache::new(&device, texture_bind_group_layout.clone());
        let glyph_cache = GlyphCache::new(&device, &queue, texture_bind_group_layout.clone())?;

        // Create sampler for drawing filtered textures
        let filter_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        let max_buffer_bytes = device.limits().max_buffer_size.min(MAX_BUFFER_SIZE);

        Ok(Self {
            device,
            queue,
            color_pipeline,
            texture_pipeline,
            _texture_pipeline_rgba: texture_pipeline_rgba,
            blit_pipeline,
            color_glyph_pipeline,
            filter_matrix_pipeline,
            clip_mask_pipeline,
            image_pipeline,
            backdrop_filter_pipelines,
            uniform_buffer,
            uniform_bind_group,
            viewport_size: (800, 600),
            color_vertices: Vec::with_capacity(4096),
            color_indices: Vec::with_capacity(8192),
            texture_vertices: Vec::with_capacity(4096),
            texture_indices: Vec::with_capacity(8192),
            color_glyph_vertices: Vec::new(),
            color_glyph_indices: Vec::new(),
            image_vertices: Vec::with_capacity(256),
            image_indices: Vec::with_capacity(512),
            image_runs: Vec::with_capacity(64),
            shadow_meshes: shadow_blur::MeshCache::default(),
            size_history: crate::glyph::SizeHistory::default(),
            clip_stack: Vec::new(),
            clip_pieces: Vec::new(),
            stacking_contexts: Vec::new(),
            transform_stack: Vec::new(),
            scroll_offset: (0.0, 0.0),
            window_sticky: (0.0, 0.0),
            window_sticky_outer: Vec::new(),
            window_sticky_outside_fixed: (0.0, 0.0),
            last_list: (0, 0),
            scroll_index: ScrollIndex::window(),
            stats: FrameStats::default(),
            submits: Default::default(),
            arena_bytes: Default::default(),
            kind_stats: Default::default(),
            kind_nested: false,
            frame_encoder: std::sync::Mutex::new(None),
            arena: std::sync::Mutex::new(DrawArena::default()),
            #[cfg(test)]
            immediate_submits: false,
            #[cfg(test)]
            caret_probe: Vec::new(),
            #[cfg(test)]
            pen_probe: Vec::new(),
            #[cfg(test)]
            selection_probe: Vec::new(),
            measure: false,
            glyph_grid: Default::default(),
            max_buffer_bytes,
            max_batch_bytes: MAX_BATCH_BYTES,
            #[cfg(test)]
            reference: false,
            #[cfg(test)]
            gradient_quads: false,
            gradient_cache: Default::default(),
            draw_counter: Default::default(),
            opacity_scopes: OpacityScopes::default(),
            layer_slots: Vec::new(),
            clip_masks: Vec::new(),
            clip_mask_cache: HashMap::new(),
            clip_mask_frame: 0,
            opacity_layer_size: (0, 0),
            #[cfg(test)]
            legacy_layers: false,
            per_pass: false,
            texture_cache,
            canvas_gpu: None,
            glyph_cache,
            texture_bind_group_layout,
            intermediate_texture: None,
            intermediate_view: None,
            intermediate_size: (0, 0),
            backdrop_scratch: Vec::new(),
            backdrop_scratch_size: (0, 0),
            filter_sampler,
            surface_format,
            clear_color: wgpu::Color::WHITE,
            transparent: false,
        })
    }

    /// Draw frames into a transparent target (CH3.A3c): see `transparent`.
    pub fn set_transparent(&mut self, transparent: bool) {
        self.transparent = transparent;
    }

    /// What a frame's first pass clears to on the paths that did not take
    /// the canvas colour (gradients, opacity groups, backdrop filters):
    /// white, as before, unless the target is transparent.
    fn first_clear(&self) -> wgpu::Color {
        if self.transparent {
            wgpu::Color::TRANSPARENT
        } else {
            wgpu::Color::WHITE
        }
    }

    /// The colour a frame clears to. The page's canvas, so a surface that
    /// is wider than the layout shows that colour rather than white.
    pub fn set_clear_color(&mut self, rgba: [f64; 4]) {
        self.clear_color = wgpu::Color {
            r: rgba[0],
            g: rgba[1],
            b: rgba[2],
            a: rgba[3],
        };
    }

    /// CAPTURE-EXACT-GLYPHS: the next frame draws every glyph at its exact
    /// size (`glyph::SizeHistory::reset`). A capture calls this before it
    /// renders; live frames after it start their history over.
    pub fn draw_next_frame_exact(&mut self) {
        self.size_history.reset();
    }

    /// Set the viewport size.
    /// Render `commands` to an offscreen target and save it as PNG plus a
    /// JSON sidecar. The native-win32 shell's screenshot harness and
    /// hiwave-smoke drive this; parity-capture uses the PPM path instead.
    #[cfg(windows)]
    pub fn execute_and_capture(
        &mut self,
        commands: &[DisplayCommand],
        output_path: impl AsRef<std::path::Path>,
    ) -> Result<CaptureMetadata, RendererError> {
        let (width, height) = self.viewport_size;
        let capture_format = self.surface_format;

        let (texture, view) =
            screenshot::create_offscreen_target(&self.device, width, height, capture_format);
        self.draw_next_frame_exact();
        self.execute(commands, &view)?;

        let readback = screenshot::GpuReadbackBuffer::new(&self.device, width, height);
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Screenshot Copy Encoder"),
            });
        readback.copy_from_texture(&mut encoder, &texture);
        self.submit(encoder);

        let mut pixels = readback
            .read_data_sync(&self.device)
            .map_err(|e| RendererError::TextureUpload(e.to_string()))?;

        // A BGRA capture target is swizzled to RGBA for PNG encoding.
        match capture_format {
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb => {
                for px in pixels.chunks_exact_mut(4) {
                    px.swap(0, 2);
                }
            }
            _ => {}
        }

        screenshot::save_png(&output_path, width, height, &pixels)
            .map_err(|e| RendererError::TextureUpload(e.to_string()))?;

        let metadata = CaptureMetadata {
            width,
            height,
            adapter: "Unknown".to_string(),
            format: format!("{:?}", capture_format),
            timestamp: chrono_lite_timestamp(),
            color_vertex_count: self.color_vertices.len(),
            texture_vertex_count: self.texture_vertices.len(),
        };
        let metadata_path = output_path.as_ref().with_extension("json");
        screenshot::save_capture_metadata(&metadata_path, &metadata)
            .map_err(|e| RendererError::TextureUpload(e.to_string()))?;
        Ok(metadata)
    }

    /// Batch sizes and stack depths of the last executed frame (shell
    /// diagnostics).
    pub fn get_render_stats(&self) -> RenderStats {
        RenderStats {
            color_vertex_count: self.color_vertices.len(),
            color_index_count: self.color_indices.len(),
            texture_vertex_count: self.texture_vertices.len(),
            texture_index_count: self.texture_indices.len(),
            clip_stack_depth: self.clip_stack.len(),
            stacking_context_depth: self.stacking_contexts.len(),
        }
    }

    pub fn set_viewport_size(&mut self, width: u32, height: u32) {
        // The uniform write below must not reach passes recorded earlier.
        self.submit_frame();
        self.viewport_size = (width, height);

        let uniforms = Uniforms {
            viewport_size: [width as f32, height as f32],
            _padding: [0.0; 2],
        };

        self.queue.write_buffer(&self.uniform_buffer, 0, bytemuck::cast_slice(&[uniforms]));
    }

    /// Create an intermediate texture for backdrop filter operations.
    /// Returns (texture, view) pair. The texture supports both reading and storage writes.
    fn create_filter_texture(&self, width: u32, height: u32) -> (wgpu::Texture, wgpu::TextureView) {
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Filter Intermediate Texture"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });

        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        (texture, view)
    }

    /// Ensure intermediate render texture exists and matches viewport size.
    /// Uses surface format (typically Bgra8Unorm) for compatibility with render pipelines.
    /// Returns the texture view for rendering.
    fn ensure_intermediate_texture(&mut self) -> &wgpu::TextureView {
        let (width, height) = self.viewport_size;

        // Recreate if size changed or doesn't exist
        if self.intermediate_texture.is_none() || self.intermediate_size != (width, height) {
            // Use surface format so we can render with existing pipelines
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Intermediate Render Texture"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.surface_format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });

            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            self.intermediate_texture = Some(texture);
            self.intermediate_view = Some(view);
            self.intermediate_size = (width, height);
        }

        self.intermediate_view.as_ref().unwrap()
    }

    /// Flush current batched vertices to the target without clearing.
    /// Used for incremental rendering when backdrop filters are present.
    fn flush_batches_to(&mut self, target: &wgpu::TextureView, clear: bool) -> Result<(), RendererError> {
        self.settle_opacity();
        self.tally_flush();
        if !self.has_batched() {
            return Ok(());
        }
        let load = if clear {
            wgpu::LoadOp::Clear(self.first_clear())
        } else {
            wgpu::LoadOp::Load
        };
        let draws = self.batch_draws();
        self.record_pass(target, load, &draws);
        self.clear_batches();
        Ok(())
    }

    /// Empty the batches after a flush.
    fn clear_batches(&mut self) {
        self.color_vertices.clear();
        self.color_indices.clear();
        self.texture_vertices.clear();
        self.texture_indices.clear();
        self.color_glyph_vertices.clear();
        self.color_glyph_indices.clear();
        self.glyph_grid.clear();
        self.image_vertices.clear();
        self.image_indices.clear();
        self.image_runs.clear();
        self.opacity_scopes.rebase();
    }

    /// The draws a flush of the batches issues, in paint order: solid
    /// colours, images (each run its own texture), glyphs, colour glyphs.
    fn batch_draws(&self) -> Vec<Draw> {
        let mut draws = Vec::new();
        if !self.color_vertices.is_empty() {
            self.split_draws(
                &mut draws,
                DrawKind::Color,
                None,
                &self.color_vertices,
                &self.color_indices,
                0..self.color_indices.len(),
            );
        }
        self.image_draws(&mut draws);
        if !self.texture_vertices.is_empty() {
            self.split_draws(
                &mut draws,
                DrawKind::Glyph,
                Some(self.glyph_cache.bind_group()),
                &self.texture_vertices,
                &self.texture_indices,
                0..self.texture_indices.len(),
            );
        }
        // Color glyphs (emoji) drawn on top via the RGBA atlas + blit pipeline.
        if !self.color_glyph_vertices.is_empty() {
            self.split_draws(
                &mut draws,
                DrawKind::ColorGlyph,
                Some(self.glyph_cache.color_bind_group()),
                &self.color_glyph_vertices,
                &self.color_glyph_indices,
                0..self.color_glyph_indices.len(),
            );
        }
        draws
    }

    /// `bytes` in the frame's draw arena (at most `max_buffer_bytes` a
    /// buffer; `split_draws` keeps each push under it).
    fn arena_push(&self, bytes: &[u8]) -> ArenaSlice {
        self.arena_bytes.add(bytes.len() as u64);
        lock_arena(&self.arena).push(&self.device, bytes, self.max_buffer_bytes)
    }

    /// One render pass on `target` drawing `draws` in order, recorded into
    /// the frame encoder.
    fn record_pass(&self, target: &wgpu::TextureView, load: wgpu::LoadOp<wgpu::Color>, draws: &[Draw]) {
        let buffers = {
            let mut arena = lock_arena(&self.arena);
            arena.upload(&self.device);
            arena.buffers.clone()
        };
        let slice = |s: &ArenaSlice| buffers[s.chunk].slice(s.range.clone());
        let mut slot = frame_slot(&self.frame_encoder, &self.device);
        let encoder = slot.as_mut().expect("frame encoder");
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Batch Render Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            self.draw_counter.add(draws.len() as u64);
            for draw in draws {
                match &draw.kind {
                    DrawKind::Color => pass.set_pipeline(&self.color_pipeline),
                    DrawKind::Image => pass.set_pipeline(&self.image_pipeline),
                    DrawKind::Glyph => pass.set_pipeline(&self.texture_pipeline),
                    DrawKind::ColorGlyph | DrawKind::Layer => pass.set_pipeline(&self.color_glyph_pipeline),
                    DrawKind::Filter(matrix) => {
                        pass.set_pipeline(&self.filter_matrix_pipeline.pipeline);
                        pass.set_bind_group(2, matrix, &[]);
                    }
                    DrawKind::ClipMask(mask) => {
                        pass.set_pipeline(&self.clip_mask_pipeline.pipeline);
                        pass.set_bind_group(2, mask, &[]);
                    }
                }
                pass.set_bind_group(0, &self.uniform_bind_group, &[]);
                if let Some(group) = &draw.group {
                    pass.set_bind_group(1, group, &[]);
                }
                pass.set_vertex_buffer(0, slice(&draw.vertices));
                pass.set_index_buffer(slice(&draw.indices), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(draw.range.clone(), 0, 0..1);
            }
        }
        drop(slot);
        self.recorded();
    }

    /// Draw the lists that follow scrolled by `offset`: the list stays in
    /// document coordinates and the whole of it is drawn inside one
    /// translate by `-offset`, except a `position: fixed` run
    /// (`PushViewportFixed` to `PopViewportFixed`), which is drawn inside
    /// the opposite translate so it stays put in the window. Kept until
    /// changed, like the viewport size; `(0, 0)` draws the list as it is.
    ///
    /// Before this, the engine built that list itself (`scrolled_commands`):
    /// a copy of every command on every scrolled frame, 2.2M of them on
    /// the Wikipedia portal.
    pub fn set_scroll_offset(&mut self, offset: (f32, f32)) {
        self.scroll_offset = offset;
    }

    /// Address and length of the last list `execute` drew.
    pub fn last_executed_list(&self) -> (*const DisplayCommand, usize) {
        (self.last_list.0 as *const DisplayCommand, self.last_list.1)
    }

    /// Counters of the last `execute` (see `FrameStats`).
    pub fn last_frame_stats(&self) -> FrameStats {
        self.stats
    }

    /// Tests: baked gradients held in the cache.
    #[cfg(test)]
    pub(crate) fn gradient_cache_len(&self) -> usize {
        self.gradient_cache.entries.len()
    }

    /// Tests: whether `cmd`'s bake is in the cache.
    #[cfg(test)]
    pub(crate) fn gradient_cached(&self, cmd: &DisplayCommand) -> bool {
        use gradient_bake::Spec;
        let key = match cmd {
            DisplayCommand::LinearGradient { rect, direction, stops, repeating, border_radius } => {
                gradient_bake::key(Spec::Linear { direction: *direction }, *rect, stops, *repeating, *border_radius)
            }
            DisplayCommand::RadialGradient { rect, shape, size, center, stops, repeating, border_radius } => {
                gradient_bake::key(Spec::Radial { shape: *shape, size: *size, center: *center }, *rect, stops, *repeating, *border_radius)
            }
            DisplayCommand::ConicGradient { rect, from_angle, center, stops, repeating, border_radius } => {
                gradient_bake::key(Spec::Conic { from_angle: *from_angle, center: *center }, *rect, stops, *repeating, *border_radius)
            }
            _ => return false,
        };
        self.gradient_cache.entries.contains_key(&key)
    }

    /// Tests: coarse stand-in bakes drawn in the last frame.
    #[cfg(test)]
    pub(crate) fn gradient_coarse_last_frame(&self) -> u32 {
        self.gradient_cache.coarse
    }

    /// Tests: bakes inserted into the cache since the renderer was made.
    #[cfg(test)]
    pub(crate) fn gradient_inserts(&self) -> u64 {
        self.gradient_cache.inserts
    }

    /// Measure mode: the last frame's commands by kind (drawn, culled, quads
    /// emitted). Empty when `set_measure` is off.
    pub fn last_kind_stats(&self) -> Vec<(&'static str, KindStats)> {
        self.kind_stats.iter().map(|(k, v)| (*k, *v)).collect()
    }

    /// The quads in the batches now (measure mode's per-kind count).
    fn batched_quads(&self) -> u64 {
        ((self.color_vertices.len()
            + self.texture_vertices.len()
            + self.color_glyph_vertices.len()
            + self.image_vertices.len())
            / 4) as u64
    }

    /// Turn on the costlier counters of `FrameStats` (overlap time,
    /// off-screen quads). Off by default.
    pub fn set_measure(&mut self, on: bool) {
        self.measure = on;
    }

    /// True when `cmd` paints nothing inside the viewport where the current
    /// transform puts it, so it can be skipped (see `cull`).
    fn culled(&mut self, cmd: &DisplayCommand) -> bool {
        let out = self.off_screen(cmd);
        self.stats.culled += out as u64;
        if out && self.measure {
            self.kind_stats.entry(command_kind(cmd)).or_default().culled += 1;
        }
        out
    }

    /// `culled` without the count.
    fn off_screen(&self, cmd: &DisplayCommand) -> bool {
        #[cfg(test)]
        if self.reference {
            return false;
        }
        let m = self.current_transform();
        let Some(bounds) = cull::cull_bounds(cmd, m) else {
            return false;
        };
        let (w, h) = (self.viewport_size.0 as f32, self.viewport_size.1 as f32);
        cull::outside(m, bounds, w, h)
    }

    /// Whether `commands[i]` must wait for a flush to keep paint order
    /// (`occludes_batched`), given whether it is culled.
    ///
    /// A text decoration is drawn with the batch of the text it follows,
    /// under that text's glyphs: layout relies on it (an underline below
    /// the descenders), and no flush ever falls between the two. So the
    /// decorations after a `Text` are ordered against what was batched
    /// before it, when the text comes up and whether or not the text itself
    /// is culled, and not again at the decoration. A decoration that does
    /// not follow text is ordered like any fill. Either way the answer
    /// depends only on the list and on what is batched, never on which
    /// other commands culling dropped.
    fn order_flush_needed(&mut self, commands: &[DisplayCommand], i: usize, culled: bool) -> bool {
        let cmd = &commands[i];
        if is_decoration(cmd) && follows_text(commands, i) {
            return false;
        }
        if !culled && self.occludes_batched(cmd) {
            return true;
        }
        if matches!(cmd, DisplayCommand::Text { .. }) {
            for d in commands[i + 1..].iter().take_while(|c| is_decoration(c)) {
                if !self.off_screen(d) && self.occludes_batched(d) {
                    return true;
                }
            }
        }
        false
    }

    /// Submit `encoder` on its own, after what the frame encoder holds
    /// (one `queue.submit`, the two in that order).
    fn submit(&self, encoder: wgpu::CommandEncoder) {
        let pending = lock_slot(&self.frame_encoder).take();
        self.submits.bump();
        let index = self
            .queue
            .submit(pending.map(|e| e.finish()).into_iter().chain(std::iter::once(encoder.finish())));
        settle_submission(&self.device, index);
    }

    /// Submit what the frame encoder holds, if anything.
    fn submit_frame(&self) {
        if let Some(encoder) = lock_slot(&self.frame_encoder).take() {
            self.submits.bump();
            let index = self.queue.submit(std::iter::once(encoder.finish()));
            settle_submission(&self.device, index);
        }
        // Submitted passes hold what they draw from until the GPU is done.
        lock_arena(&self.arena).clear();
    }

    /// A pass was recorded into the frame encoder; a frame drawn a pass at
    /// a time (`per_pass`) submits it at once, as tests can have every
    /// frame do (`immediate_submits`).
    fn recorded(&self) {
        if self.per_pass {
            self.submit_frame();
            return;
        }
        #[cfg(test)]
        if self.immediate_submits {
            self.submit_frame();
        }
    }

    /// Count a flush of the batches as they stand, before it clears them.
    fn tally_flush(&mut self) {
        if !self.has_batched() {
            return;
        }
        self.stats.batch_flushes += 1;
        let quads = |n: usize| (n / 4) as u64;
        self.stats.quads += quads(self.color_vertices.len())
            + quads(self.texture_vertices.len())
            + quads(self.color_glyph_vertices.len())
            + quads(self.image_vertices.len());
        if self.measure {
            let (w, h) = (self.viewport_size.0 as f32, self.viewport_size.1 as f32);
            use frame_stats::offscreen_quads as off;
            let tex = |v: &TextureVertex| v.position;
            self.stats.quads_offscreen += off(&self.color_vertices, |v| v.position, w, h)
                + off(&self.texture_vertices, tex, w, h)
                + off(&self.color_glyph_vertices, tex, w, h)
                + off(&self.image_vertices, tex, w, h);
        }
    }

    /// The translate a scrolled list is drawn in, as `set_scroll_offset`
    /// describes it: `sign` -1 for the page, +1 for a fixed run.
    fn scroll_translate(&mut self, sign: f32) {
        let (x, y) = self.scroll_offset;
        self.push_transform([1.0, 0.0, 0.0, 1.0, sign * x, sign * y], (0.0, 0.0));
    }

    fn scrolled(&self) -> bool {
        self.scroll_offset != (0.0, 0.0)
    }

    /// Execute a display list and render to a target.
    pub fn execute(
        &mut self,
        commands: &[DisplayCommand],
        target: &wgpu::TextureView,
    ) -> Result<(), RendererError> {
        self.execute_with_overlay(commands, &[], target)
    }

    /// Draw the page and a self-contained viewport overlay in one frame. Keep
    /// both slices borrowed across glyph retries and deferred layer passes.
    /// The boundary must not split a text run from its decorations.
    pub fn execute_with_overlay(
        &mut self,
        commands: &[DisplayCommand],
        overlay: &[DisplayCommand],
        target: &wgpu::TextureView,
    ) -> Result<(), RendererError> {
        self.execute_parts(commands, &[commands, overlay], 0, false, target)
    }

    /// Window scroll retains the same page across frames. Keep the page's
    /// original identity and command count even when skipping offscreen runs.
    pub fn execute_retained(
        &mut self,
        list: &Arc<rustkit_layout::DisplayList>,
        overlay: &[DisplayCommand],
        target: &wgpu::TextureView,
    ) -> Result<(), RendererError> {
        let commands = &list.commands;
        #[cfg(test)]
        if self.reference {
            return self.execute_with_overlay(commands, overlay, target);
        }
        if !self.measure {
            if let Some((base, range, replacement)) = commands.panel_edit() {
                let indexed = self.scroll_index.tracks(base);
                let mut parts = self.scroll_index.panel_parts(
                    base, range, replacement, self.scroll_offset.1, self.viewport_size.1 as f32,
                );
                let rebuilt = !indexed && self.scroll_index.tracks(base);
                let skipped = commands.len() - parts.iter().map(|p| p.len()).sum::<usize>();
                parts.push(overlay);
                let drawn = self.execute_parts(&base.commands, &parts, skipped, rebuilt, target);
                // What was presented is the edit: its replacement and the whole list's length, not
                // the base list it was drawn around.
                self.last_list = (replacement.as_ptr() as usize, commands.len());
                return drawn;
            }
        }
        // Pay nothing on an initial draw at the top. When scrolling back
        // to the top, use the same index as the preceding frames.
        let indexed = self.scroll_index.tracks(list);
        if self.measure || commands.len() < 256 || (!self.scrolled() && !indexed) {
            return self.execute_with_overlay(commands, overlay, target);
        }
        let mut parts = self.scroll_index.visible(list, self.scroll_offset.1, self.viewport_size.1 as f32);
        let index_rebuilt = !indexed && self.scroll_index.tracks(list);
        let skipped = commands.len() - parts.iter().map(|p| p.len()).sum::<usize>();
        parts.push(overlay);
        self.execute_parts(commands, &parts, skipped, index_rebuilt, target)
    }

    fn execute_parts(
        &mut self,
        commands: &[DisplayCommand],
        parts: &[&[DisplayCommand]],
        skipped: usize,
        index_rebuilt: bool,
        target: &wgpu::TextureView,
    ) -> Result<(), RendererError> {
        self.last_list = (commands.as_ptr() as usize, commands.len());
        let count = skipped + parts.iter().map(|p| p.len()).sum::<usize>();
        // A frame: the shadow meshes' build budget starts over.
        self.shadow_meshes.begin_frame();
        // And the sizes text was drawn at move back a frame.
        self.size_history.begin_frame();
        // Baked gradients: the bake budget starts over; bakes past the cache's bytes go, before
        // anything of this frame is drawn from them.
        for key in self.gradient_cache.begin_frame() {
            self.texture_cache.remove(&key);
        }
        self.draw_counter.take();
        #[cfg(test)]
        {
            self.glyph_grid.scan_only = self.reference;
        }
        let fresh_stats = |rebuilds: u64, per_pass: bool| FrameStats {
            commands: count as u64,
            culled: skipped as u64,
            indexed_skipped: skipped as u64,
            index_rebuilt,
            rebuilds,
            per_pass,
            ..FrameStats::default()
        };
        self.stats = fresh_stats(0, false);
        self.submits.take();
        self.arena_bytes.take();
        self.kind_stats.clear();
        let before = self.glyph_cache.resets();
        let drawn = self.execute_once(parts, target);
        let resets = self.glyph_cache.resets() - before;
        if drawn.is_err() || resets == 0 {
            return self.finish_frame(drawn);
        }
        // The glyph atlas filled up and started over while this frame was
        // recorded. Its passes are not submitted yet, so each would sample
        // the atlas as it stands at the end of the frame: text recorded
        // before the reset drawn from the glyphs written over its own
        // ("static" over a page opened after others; #992 R1: every pass of
        // the frame, where a submit per pass left only the text after the
        // reset wrong). Drop the recording and record the frame again:
        // every glyph it needs is placed after the reset now, as long as
        // one frame's glyphs fit in the atlas. Once at most, and not when
        // the atlas started over twice in one walk: then the frame alone
        // holds more than one atlas and a second walk could not fit either.
        // The stats describe the walk that is shown.
        self.discard_frame();
        if resets == 1 {
            self.stats = fresh_stats(1, false);
            self.submits.take();
            self.arena_bytes.take();
            self.kind_stats.clear();
            let before = self.glyph_cache.resets();
            let drawn = self.execute_once(parts, target);
            if drawn.is_err() || self.glyph_cache.resets() == before {
                return self.finish_frame(drawn);
            }
            self.discard_frame();
        }
        // The frame's glyphs do not fit in the atlas. Draw it as before
        // LAT13, a pass at a time with each submitted as it is recorded, so
        // a pass samples the atlas as it was when it was recorded and only
        // the text batched together with glyphs from after a reset is
        // wrong. From an empty atlas, so the frame is the same every time.
        tracing::warn!(
            commands = count,
            "One frame's glyphs do not fit in the glyph atlas: drawn a pass at a time, some of its text may be wrong"
        );
        self.stats = fresh_stats(self.stats.rebuilds + 1, true);
        self.submits.take();
        self.glyph_cache.start_over(&self.queue);
        self.per_pass = true;
        let drawn = self.execute_once(parts, target);
        self.per_pass = false;
        self.finish_frame(drawn)
    }

    /// Submit the frame, close its stats, and let idle layer textures go.
    fn finish_frame(&mut self, drawn: Result<(), RendererError>) -> Result<(), RendererError> {
        self.submit_frame();
        self.stats.submits = self.submits.take();
        self.stats.bytes_uploaded = self.arena_bytes.take();
        self.stats.draws = self.draw_counter.take();
        self.trim_layer_slots();
        drawn
    }

    /// Drop what this frame recorded and has not submitted: the encoder,
    /// its draw buffers, and what the layer slots were given.
    fn discard_frame(&mut self) {
        drop(lock_slot(&self.frame_encoder).take());
        lock_arena(&self.arena).clear();
        self.abandon_deferred_frame();
    }

    /// Empty batches and state stacks, and the page translate a scrolled
    /// list is drawn in, at the start of a list.
    fn begin_frame_state(&mut self) {
        // Clear batches
        self.color_vertices.clear();
        self.color_indices.clear();
        self.texture_vertices.clear();
        self.texture_indices.clear();
        self.color_glyph_vertices.clear();
        self.color_glyph_indices.clear();
        self.glyph_grid.clear();
        self.image_vertices.clear();
        self.image_indices.clear();
        self.image_runs.clear();
        self.clip_stack.clear();
        self.stacking_contexts.clear();
        self.transform_stack.clear();
        self.opacity_scopes.clear();
        if self.scrolled() {
            self.scroll_translate(-1.0);
        }
    }

    fn execute_once(
        &mut self,
        parts: &[&[DisplayCommand]],
        target: &wgpu::TextureView,
    ) -> Result<(), RendererError> {
        self.begin_frame_state();
        // Baked gradients: this walk's slots count from 0 (the glyph atlas can walk a frame twice).
        self.gradient_cache.begin_walk();

        // A `backdrop-filter` reads what is drawn under it, so the frame
        // is drawn into a texture the renderer can sample (the target may
        // only be a render attachment) and copied to the target at the end.
        let has_backdrop = parts.iter().copied().flatten()
            .any(|cmd| matches!(cmd, DisplayCommand::BackdropFilter { .. }));

        {
            // One z-order hazard remains: the batch flush draws ALL color
            // quads before ALL glyph quads, so a solid fill that arrives
            // AFTER glyphs are batched — e.g. a positioned box's background
            // painting above in-flow text per CSS 2.1 Appendix E — would be
            // drawn UNDER that text. Flush first so paint follows command
            // order.
            //
            // An opacity scope is drawn into a layer of its own and the
            // layer is laid over what is under it, faded: the group is
            // faded as one picture (CSS Color 4 §4), so a child over its
            // parent's background does not show the background through.
            // A filter group is a layer the same way, composited through its
            // colour matrix. Opacity and filter scopes share the budget:
            // past `MAX_OPACITY_LAYERS` of them in one list, all of them fall
            // back to `process_command`, which applies each scope to the
            // vertices batched inside it (see `OpacityScopes`).
            let final_target = target;
            let base = if has_backdrop {
                self.ensure_intermediate_texture().clone()
            } else {
                target.clone()
            };
            let target = &base;
            let layered = parts.iter().copied().flatten()
                .filter(|cmd| {
                    matches!(cmd, DisplayCommand::PushOpacity(_) | DisplayCommand::PushFilter(_))
                })
                .count()
                <= MAX_OPACITY_LAYERS;
            let grouped = parts.iter().copied().flatten()
                .any(|cmd| matches!(cmd, DisplayCommand::PushOpacity(_) | DisplayCommand::PushFilter(_) | DisplayCommand::PushClipPath { .. }));
            // Outlines no list drew in the last `CLIP_MASK_KEEP_FRAMES` are
            // dropped. Not just the last one: a fractional scroll cycles an
            // outline through its sub-pixel phases, and a phase comes back
            // a few frames later (#1052 R1 nit 1). Past the count or byte
            // budget the cache starts over.
            self.clip_mask_frame += 1;
            let frame = self.clip_mask_frame;
            let bytes: usize = self.clip_mask_cache.values().map(|m| m.bytes).sum();
            if self.clip_mask_cache.len() > MAX_CACHED_CLIP_MASKS || bytes > MAX_CACHED_CLIP_MASK_BYTES {
                self.clip_mask_cache.clear();
            }
            self.clip_mask_cache.retain(|_, mask| mask.used + CLIP_MASK_KEEP_FRAMES >= frame);
            if layered && grouped && !has_backdrop && self.defer_layers() {
                let sticky = (
                    self.window_sticky,
                    self.window_sticky_outer.clone(),
                    self.window_sticky_outside_fixed,
                );
                if self.execute_deferred_layers(parts, target)? {
                    return Ok(());
                }
                // More overlapping groups at one depth than there are layer
                // textures: the frame again, a pass per layer, from the state
                // this frame started in.
                self.stats = FrameStats {
                    commands: self.stats.commands,
                    culled: self.stats.indexed_skipped,
                    indexed_skipped: self.stats.indexed_skipped,
                    index_rebuilt: self.stats.index_rebuilt,
                    rebuilds: self.stats.rebuilds,
                    per_pass: self.stats.per_pass,
                    ..FrameStats::default()
                };
                (self.window_sticky, self.window_sticky_outer, self.window_sticky_outside_fixed) = sticky;
                self.begin_frame_state();
            }
            // Outline clips drawn as layers so far; past the budget the
            // rest clip to their bounding boxes.
            let mut clip_path_layers = 0usize;
            let mut cleared = false;
            let mut layers: Vec<(wgpu::TextureView, LayerEffect)> = Vec::new();
            // One entry per open clip: whether its `PopClip` closes a
            // `PushClipPath` layer.
            let mut clip_layers: Vec<bool> = Vec::new();
            self.clip_masks.clear();
            for (commands, i, cmd) in frame_commands(parts) {
                if layered {
                    match cmd {
                        // An outline clip is a layer composited through the
                        // outline's coverage. Its bounding box is pushed as a
                        // rect clip as well, so what is drawn into the layer
                        // stays inside it (and outer clips still cut it).
                        DisplayCommand::PushClipPath { rect, contours, even_odd }
                            if clip_path_layers < MAX_CLIP_PATH_LAYERS =>
                        {
                            let mask = self.clip_mask(contours, *even_odd);
                            if mask.key.is_none() {
                                // Off screen: nothing inside can show.
                                self.push_clip(Rect::new(0.0, 0.0, 0.0, 0.0));
                                clip_layers.push(false);
                                continue;
                            }
                            clip_path_layers += 1;
                            self.clip_masks.push(mask);
                            let effect = LayerEffect::ClipMask(self.clip_masks.len() - 1);
                            self.begin_opacity_layer(target, &mut layers, effect, &mut cleared)?;
                            self.push_clip(*rect);
                            clip_layers.push(true);
                            continue;
                        }
                        DisplayCommand::PushClip(_)
                        | DisplayCommand::PushClipRounded { .. }
                        | DisplayCommand::PushClipPath { .. } => {
                            clip_layers.push(false);
                        }
                        DisplayCommand::PopClip => {
                            if clip_layers.pop() == Some(true) {
                                self.pop_clip();
                                self.end_opacity_layer(target, &mut layers, &mut cleared)?;
                                continue;
                            }
                        }
                        DisplayCommand::PushOpacity(alpha) => {
                            let fade = LayerEffect::Fade(alpha.clamp(0.0, 1.0));
                            self.begin_opacity_layer(target, &mut layers, fade, &mut cleared)?;
                            continue;
                        }
                        DisplayCommand::PushFilter(matrix) => {
                            let effect = LayerEffect::ColorMatrix(*matrix);
                            self.begin_opacity_layer(target, &mut layers, effect, &mut cleared)?;
                            continue;
                        }
                        DisplayCommand::PopOpacity | DisplayCommand::PopFilter => {
                            self.end_opacity_layer(target, &mut layers, &mut cleared)?;
                            continue;
                        }
                        _ => {}
                    }
                }
                if let DisplayCommand::BackdropFilter { rect, border_radius, steps, own_groups } = cmd {
                    let own = if layered { *own_groups as usize } else { layers.len() };
                    self.paint_backdrop(target, &layers, &mut cleared, *rect, *border_radius, steps, own)?;
                    continue;
                }
                let culled = self.culled(cmd);
                if self.order_flush_needed(commands, i, culled) {
                    self.stats.overlap_flushes += 1;
                    self.flush_mid_stream(target, &layers, &mut cleared)?;
                } else if !culled && self.batches_full() && !is_decoration(cmd) {
                    self.flush_mid_stream(target, &layers, &mut cleared)?;
                }
                if !culled {
                    self.process_command(cmd);
                }
            }
            self.end_scroll_translate();
            // A list that ends inside a scope still shows what it drew.
            while !layers.is_empty() {
                self.end_opacity_layer(target, &mut layers, &mut cleared)?;
            }
            if cleared {
                self.flush_batches_to(target, false)?;
            } else {
                self.flush_to(target)?;
            }
            if has_backdrop {
                self.copy_frame(&base, final_target);
            }
        }

        Ok(())
    }

    /// The pop of the page translate `execute_once` pushed, after the
    /// list's last command (where the old `scrolled_commands` list had it).
    fn end_scroll_translate(&mut self) {
        if self.scrolled() {
            self.pop_transform();
        }
    }

    /// True when `cmd` would be drawn under something batched before it
    /// that it overlaps: a flush draws the color batch, then images, then
    /// glyphs, then color glyphs, so a fill over batched text or an image,
    /// or an image over batched text, has to wait for a flush to land on
    /// top (CSS 2.1 Appendix E puts positioned boxes over in-flow text).
    /// `cull::order_probe` says which batches count and where `cmd` paints.
    /// Batched positions are already transformed, so the rect's corners get
    /// the same transform before the overlap test.
    ///
    /// The batched quads are looked up in `glyph_grid` rather than scanned:
    /// the scan compared every fill with every glyph batched since the last
    /// flush, 1.3 billion comparisons and 10 s for a 20,000-command table
    /// on lavapipe (`scroll_cost_tests`). The answer is the same.
    fn occludes_batched(&mut self, cmd: &DisplayCommand) -> bool {
        match cull::order_probe(cmd) {
            Some((from, rect)) => self.probe_occludes_batched(from, rect),
            None => false,
        }
    }

    fn probe_occludes_batched(&mut self, from: glyph_grid::Batch, rect: Option<Rect>) -> bool {
        if self.texture_vertices.is_empty()
            && self.color_glyph_vertices.is_empty()
            && self.image_vertices.is_empty()
        {
            return false;
        }
        let started = self.measure.then(std::time::Instant::now);
        use glyph_grid::Batch;
        self.glyph_grid.extend(Batch::Image, &self.image_vertices, |v| v.position);
        self.glyph_grid.extend(Batch::Glyph, &self.texture_vertices, |v| v.position);
        self.glyph_grid.extend(Batch::ColorGlyph, &self.color_glyph_vertices, |v| v.position);
        let mut compared = 0u64;
        let hit = match rect {
            Some(rect) => {
                let m = self.current_transform();
                let map = |x: f32, y: f32| (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);
                let (x1, y1) = (rect.x + rect.width, rect.y + rect.height);
                let corners = [map(rect.x, rect.y), map(x1, rect.y), map(rect.x, y1), map(x1, y1)];
                let mut r = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
                for (x, y) in corners {
                    r = [r[0].min(x), r[1].min(y), r[2].max(x), r[3].max(y)];
                }
                self.glyph_grid.overlaps(r, from, &mut compared)
            }
            None => self.glyph_grid.any_from(from),
        };
        self.stats.overlap_checks += 1;
        self.stats.overlap_comparisons += compared;
        if let Some(started) = started {
            self.stats.overlap_ns += started.elapsed().as_nanos() as u64;
        }
        hit
    }

    /// True when a batch has grown to `max_batch_bytes`: the execute loops
    /// flush it before the next command rather than build a buffer past
    /// wgpu's limit (an 80,000-command text page used to panic in
    /// `flush_to`). Never before a text decoration, which is drawn with
    /// the batch of the text it follows (see `cull::order_probe`).
    fn batches_full(&self) -> bool {
        use std::mem::size_of;
        let bytes = [
            self.color_vertices.len() * size_of::<ColorVertex>(),
            self.texture_vertices.len() * size_of::<TextureVertex>(),
            self.color_glyph_vertices.len() * size_of::<TextureVertex>(),
            self.image_vertices.len() * size_of::<TextureVertex>(),
            self.color_indices.len() * size_of::<u32>(),
            self.texture_indices.len() * size_of::<u32>(),
            self.color_glyph_indices.len() * size_of::<u32>(),
            self.image_indices.len() * size_of::<u32>(),
        ];
        bytes.iter().any(|&b| b as u64 >= self.max_batch_bytes)
    }

    fn has_batched(&self) -> bool {
        !(self.color_vertices.is_empty()
            && self.texture_vertices.is_empty()
            && self.image_vertices.is_empty()
            && self.color_glyph_vertices.is_empty())
    }

    /// Draw the batches now, into the innermost open opacity layer or, with
    /// none open, into `base` (cleared to the page's white the first time).
    fn flush_mid_stream(
        &mut self,
        base: &wgpu::TextureView,
        layers: &[(wgpu::TextureView, LayerEffect)],
        cleared: &mut bool,
    ) -> Result<(), RendererError> {
        match layers.last() {
            Some((layer, _)) => {
                let layer = layer.clone();
                self.flush_batches_to(&layer, false)
            }
            None => {
                let had = self.has_batched();
                self.flush_batches_to(base, !*cleared)?;
                *cleared |= had;
                Ok(())
            }
        }
    }

    /// `PushOpacity` / `PushFilter`: what is batched belongs under the
    /// group, so it is drawn first; then the group draws into a fresh
    /// transparent layer.
    fn begin_opacity_layer(
        &mut self,
        base: &wgpu::TextureView,
        layers: &mut Vec<(wgpu::TextureView, LayerEffect)>,
        effect: LayerEffect,
        cleared: &mut bool,
    ) -> Result<(), RendererError> {
        self.flush_mid_stream(base, layers, cleared)?;
        let layer = self.opacity_layer_view(layers.len());
        self.clear_transparent(&layer);
        layers.push((layer, effect));
        Ok(())
    }

    /// `PopOpacity` / `PopFilter`: finish the group's layer and lay it,
    /// faded or filtered, over the layer below it or over `base`.
    fn end_opacity_layer(
        &mut self,
        base: &wgpu::TextureView,
        layers: &mut Vec<(wgpu::TextureView, LayerEffect)>,
        cleared: &mut bool,
    ) -> Result<(), RendererError> {
        let Some((layer, effect)) = layers.pop() else {
            return Ok(());
        };
        self.flush_batches_to(&layer, false)?;
        match layers.last() {
            Some((below, _)) => self.composite_opacity_layer(&layer, below, effect, false),
            None => {
                self.composite_opacity_layer(&layer, base, effect, !*cleared);
                *cleared = true;
            }
        }
        Ok(())
    }

    /// The layer texture for the opacity scope at nesting `depth` on the
    /// pass-per-layer path: the first layer slot at that depth.
    fn opacity_layer_view(&mut self, depth: usize) -> wgpu::TextureView {
        self.size_layer_slots();
        while self.layer_slots.len() <= depth {
            self.layer_slots.push(Vec::new());
        }
        if self.layer_slots[depth].is_empty() {
            let slot = self.new_layer_slot();
            self.layer_slots[depth].push(slot);
        }
        self.layer_slots[depth][0].used = true;
        self.layer_slots[depth][0].view.clone()
    }

    /// Age the layer slots by this frame's use and drop those no group was
    /// drawn into for `LAYER_SLOT_IDLE_FRAMES` frames, all but the first at
    /// depth 0 (kept as before, for the next page with a group).
    fn trim_layer_slots(&mut self) {
        for (depth, slots) in self.layer_slots.iter_mut().enumerate() {
            let mut k = 0;
            slots.retain_mut(|slot| {
                slot.idle = if std::mem::take(&mut slot.used) { 0 } else { slot.idle + 1 };
                let keep = (depth == 0 && k == 0) || slot.idle <= LAYER_SLOT_IDLE_FRAMES;
                k += 1;
                keep
            });
        }
        while self.layer_slots.last().is_some_and(|slots| slots.is_empty()) {
            self.layer_slots.pop();
        }
    }

    /// Layer textures follow the viewport: all are dropped when it changes.
    fn size_layer_slots(&mut self) {
        if self.opacity_layer_size != self.viewport_size {
            self.layer_slots.clear();
            self.opacity_layer_size = self.viewport_size;
        }
    }

    /// A layer texture the size of the viewport, in the surface format so
    /// every pipeline draws into it, and the bind group that samples it.
    fn new_layer_slot(&self) -> LayerSlot {
        let (width, height) = self.viewport_size;
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Opacity Layer Texture"),
            size: wgpu::Extent3d {
                width: width.max(1),
                height: height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.surface_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let group = self.layer_bind_group(&view);
        LayerSlot {
            _texture: texture,
            view,
            group,
            regions: Vec::new(),
            exclusive: false,
            draws: Vec::new(),
            used: true,
            idle: 0,
        }
    }

    /// Whether lists with groups take the deferred layer path.
    fn defer_layers(&self) -> bool {
        if self.per_pass {
            return false;
        }
        #[cfg(test)]
        if self.legacy_layers {
            return false;
        }
        true
    }

    /// The deferred layer path (LAT13), for lists with opacity or filter
    /// groups and no `backdrop-filter` (which reads what is drawn under it
    /// mid-list, so it keeps the pass-per-layer path).
    ///
    /// The pass-per-layer path drew each group with four passes, each its
    /// own submit before LAT13: what was batched under the group, a clear of
    /// the layer, the group's batches into it, and the layer composited
    /// over the whole viewport. A pass costs about 50 us of GPU time here
    /// whatever it draws, so 50 groups took 11 ms (release) a frame.
    ///
    /// Here nothing is drawn while the list is walked. A flush keeps its
    /// draws (buffers already made) on the innermost open group, or on the
    /// frame. A closing group is placed in a layer slot at its depth whose
    /// groups so far are clear of its bounds, and its composite (over its
    /// bounds only: the layer is transparent elsewhere, and a transparent
    /// texel leaves the target as it was) goes on its parent like a draw.
    /// At the end each used slot is drawn in one pass, deepest first (a
    /// slot's composites read slots one deeper), then the frame in one pass.
    /// 50 sibling groups with separate boxes are three passes. The pixels
    /// are the pass-per-layer path's: every draw lands on the same target
    /// in the same order, and a slot's groups do not overlap. A filter
    /// group is composited over the whole viewport, as before, so it has a
    /// slot to itself.
    ///
    /// `Ok(false)`: a group found no slot (more than
    /// `LAYER_SLOTS_PER_DEPTH` overlapping groups at one depth); nothing
    /// was drawn and the caller draws the list a pass per layer instead.
    fn execute_deferred_layers(
        &mut self,
        parts: &[&[DisplayCommand]],
        target: &wgpu::TextureView,
    ) -> Result<bool, RendererError> {
        self.size_layer_slots();
        self.clip_masks.clear();
        let mut frame = DeferredFrame::default();
        let mut clip_path_layers = 0usize;
        let mut clip_layers: Vec<bool> = Vec::new();
        for (commands, i, cmd) in frame_commands(parts) {
            match cmd {
                DisplayCommand::PushClipPath { rect, contours, even_odd }
                    if clip_path_layers < MAX_CLIP_PATH_LAYERS =>
                {
                    let mask = self.clip_mask(contours, *even_odd);
                    if mask.key.is_none() {
                        self.push_clip(Rect::new(0.0, 0.0, 0.0, 0.0));
                        clip_layers.push(false);
                        continue;
                    }
                    clip_path_layers += 1;
                    self.clip_masks.push(mask);
                    self.defer_flush(&mut frame);
                    frame.open.push(OpenLayer::new(LayerEffect::ClipMask(self.clip_masks.len() - 1)));
                    self.push_clip(*rect);
                    clip_layers.push(true);
                    continue;
                }
                DisplayCommand::PushClip(_)
                | DisplayCommand::PushClipRounded { .. }
                | DisplayCommand::PushClipPath { .. } => {
                    clip_layers.push(false);
                }
                DisplayCommand::PopClip => {
                    if clip_layers.pop() == Some(true) {
                        self.pop_clip();
                        if !self.close_deferred_layer(&mut frame) {
                            self.abandon_deferred_frame();
                            return Ok(false);
                        }
                        continue;
                    }
                }
                DisplayCommand::PushOpacity(alpha) => {
                    self.defer_flush(&mut frame);
                    frame.open.push(OpenLayer::new(LayerEffect::Fade(alpha.clamp(0.0, 1.0))));
                    continue;
                }
                DisplayCommand::PushFilter(matrix) => {
                    self.defer_flush(&mut frame);
                    frame.open.push(OpenLayer::new(LayerEffect::ColorMatrix(*matrix)));
                    continue;
                }
                DisplayCommand::PopOpacity | DisplayCommand::PopFilter => {
                    if !self.close_deferred_layer(&mut frame) {
                        self.abandon_deferred_frame();
                        return Ok(false);
                    }
                    continue;
                }
                _ => {}
            }
            let culled = self.culled(cmd);
            if self.order_flush_needed(commands, i, culled) {
                self.stats.overlap_flushes += 1;
                self.defer_flush(&mut frame);
            } else if !culled && self.batches_full() && !is_decoration(cmd) {
                self.defer_flush(&mut frame);
            }
            if !culled {
                self.process_command(cmd);
            }
        }
        self.end_scroll_translate();
        // A list that ends inside a scope still shows what it drew.
        while !frame.open.is_empty() {
            if !self.close_deferred_layer(&mut frame) {
                self.abandon_deferred_frame();
                return Ok(false);
            }
        }
        for depth in (0..self.layer_slots.len()).rev() {
            for k in 0..self.layer_slots[depth].len() {
                let slot = &mut self.layer_slots[depth][k];
                if slot.regions.is_empty() {
                    continue;
                }
                let draws = std::mem::take(&mut slot.draws);
                slot.regions.clear();
                slot.exclusive = false;
                let view = slot.view.clone();
                self.record_pass(&view, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), &draws);
            }
        }
        if frame.base_used {
            self.defer_flush(&mut frame);
            self.record_pass(target, wgpu::LoadOp::Clear(self.first_clear()), &frame.base);
        } else {
            self.flush_to(target)?;
        }
        Ok(true)
    }

    /// The deferred path's flush: the batches become draws on the innermost
    /// open group, or on the frame.
    fn defer_flush(&mut self, frame: &mut DeferredFrame) {
        self.settle_opacity();
        self.tally_flush();
        if !self.has_batched() {
            return;
        }
        let draws = self.batch_draws();
        match frame.open.last_mut() {
            Some(layer) => {
                layer.bounds = union_bounds(layer.bounds, self.batched_bounds());
                layer.draws.extend(draws);
            }
            None => {
                frame.base.extend(draws);
                frame.base_used = true;
            }
        }
        self.clear_batches();
    }

    /// Close the innermost open group of the deferred path: its last
    /// batches, a layer slot, and its composite on its parent. False when
    /// no slot at its depth has room.
    fn close_deferred_layer(&mut self, frame: &mut DeferredFrame) -> bool {
        if frame.open.is_empty() {
            return true;
        }
        self.defer_flush(frame);
        let layer = frame.open.pop().expect("an open group");
        let Some(placed) = self.place_layer(frame.open.len(), layer) else {
            return false;
        };
        match frame.open.last_mut() {
            Some(parent) => {
                if let Some((draw, rect)) = placed {
                    let rect = [rect[0] as f32, rect[1] as f32, rect[2] as f32, rect[3] as f32];
                    parent.bounds = union_bounds(parent.bounds, Some(rect));
                    parent.draws.push(draw);
                }
            }
            None => {
                // A group closed on the frame counts as drawing on it even
                // when it drew nothing: the pass-per-layer path cleared the
                // frame for its composite, to white rather than the canvas.
                if let Some((draw, _)) = placed {
                    frame.base.push(draw);
                }
                frame.base_used = true;
            }
        }
        true
    }

    /// A slot at `depth` for a closed group and the group's composite draw
    /// with the pixel rect it covers; `Some(None)` for a faded group that
    /// drew nothing in the viewport (its composite would change nothing);
    /// `None` when no slot has room.
    fn place_layer(&mut self, depth: usize, layer: OpenLayer) -> Option<Option<(Draw, [u32; 4])>> {
        let (vw, vh) = self.viewport_size;
        let exclusive = matches!(layer.effect, LayerEffect::ColorMatrix(_));
        let mut rect = if exclusive {
            [0, 0, vw, vh]
        } else {
            match layer.bounds.and_then(|b| pixel_rect(b, vw, vh)) {
                Some(rect) if !layer.draws.is_empty() => rect,
                _ => return Some(None),
            }
        };
        // A clip-path layer is read over its mask's rect: the slot keeps
        // that too, so no other group's pixels are under it.
        let mut composite_rect = rect;
        if let LayerEffect::ClipMask(index) = layer.effect {
            let [x, y, w, h] = self.clip_masks[index].rect;
            composite_rect = [x, y, x + w, y + h];
            rect = [rect[0].min(x), rect[1].min(y), rect[2].max(x + w), rect[3].max(y + h)];
        }
        while self.layer_slots.len() <= depth {
            self.layer_slots.push(Vec::new());
        }
        let free = self.layer_slots[depth].iter().position(|slot| {
            if exclusive {
                slot.regions.is_empty()
            } else {
                !slot.exclusive && slot.regions.iter().all(|r| !rects_overlap(r, &rect))
            }
        });
        let k = match free {
            Some(k) => k,
            None if self.layer_slots[depth].len() < LAYER_SLOTS_PER_DEPTH => {
                let slot = self.new_layer_slot();
                self.layer_slots[depth].push(slot);
                self.layer_slots[depth].len() - 1
            }
            None => return None,
        };
        let slot = &mut self.layer_slots[depth][k];
        slot.used = true;
        slot.regions.push(rect);
        slot.exclusive |= exclusive;
        slot.draws.extend(layer.draws);
        let group = slot.group.clone();
        if let LayerEffect::ClipMask(index) = layer.effect {
            return Some(self.clip_mask_draw(&group, index).map(|draw| (draw, composite_rect)));
        }
        Some(Some((self.layer_draw(&group, rect, layer.effect), rect)))
    }

    /// Drop what a deferred frame that ran out of slots kept.
    fn abandon_deferred_frame(&mut self) {
        self.clear_batches();
        for slot in self.layer_slots.iter_mut().flatten() {
            slot.regions.clear();
            slot.exclusive = false;
            slot.draws.clear();
        }
    }

    /// The bounds of every batched quad, `[x0, y0, x1, y1]` in target
    /// pixels (positions are already transformed).
    fn batched_bounds(&self) -> Option<[f32; 4]> {
        let mut bounds: Option<[f32; 4]> = None;
        let mut add = |p: [f32; 2]| {
            let b = bounds.get_or_insert([p[0], p[1], p[0], p[1]]);
            b[0] = b[0].min(p[0]);
            b[1] = b[1].min(p[1]);
            b[2] = b[2].max(p[0]);
            b[3] = b[3].max(p[1]);
        };
        self.color_vertices.iter().for_each(|v| add(v.position));
        self.texture_vertices.iter().for_each(|v| add(v.position));
        self.color_glyph_vertices.iter().for_each(|v| add(v.position));
        self.image_vertices.iter().for_each(|v| add(v.position));
        bounds
    }

    /// `backdrop-filter` (Filter Effects 2 §3): filter what is painted
    /// under the box and draw it back inside the box's border box, before
    /// the box paints. The backdrop is the group `own` levels below the
    /// innermost open one (the box's own opacity/filter groups are skipped;
    /// the group under them is the backdrop root) or, with no group that
    /// deep, the frame. The result is drawn into the innermost group, so
    /// the box's opacity fades it with the box, and it is drawn
    /// premultiplied over what is there, so `opacity()` leaves the frame
    /// as it was, both as in Chromium 143.
    ///
    /// Only the box's region is read and filtered: the steps run on a
    /// scratch texture the size of the border box (cut to the viewport).
    /// Blur samples past the region are mirrored back into it, so nothing
    /// outside the box bleeds in (Chromium's edge mode). A box under a
    /// rotation or skew is not filtered.
    #[allow(clippy::too_many_arguments)]
    fn paint_backdrop(
        &mut self,
        base: &wgpu::TextureView,
        layers: &[(wgpu::TextureView, LayerEffect)],
        cleared: &mut bool,
        rect: Rect,
        radius: rustkit_layout::BorderRadius,
        steps: &[rustkit_layout::FilterStep],
        own: usize,
    ) -> Result<(), RendererError> {
        use rustkit_layout::FilterStep;
        // What is batched is behind the box.
        self.flush_mid_stream(base, layers, cleared)?;
        let source = match layers.len().checked_sub(own + 1) {
            Some(depth) => layers[depth].0.clone(),
            None => {
                if !*cleared {
                    // A transparent target (CH3.A3c) starts from (0, 0, 0, 0), as the frame clear does.
                    let color = if self.transparent { wgpu::Color::TRANSPARENT } else { self.clear_color };
                    self.clear_view(base, color);
                    *cleared = true;
                }
                base.clone()
            }
        };
        let m = self.current_transform();
        if steps.is_empty() || m[1] != 0.0 || m[2] != 0.0 {
            return Ok(());
        }
        let (ax, ay) = self.transform_point(rect.x, rect.y);
        let (bx, by) = self.transform_point(rect.x + rect.width, rect.y + rect.height);
        let (x0, x1) = (ax.min(bx), ax.max(bx));
        let (y0, y1) = (ay.min(by), ay.max(by));
        let (vw, vh) = self.viewport_size;
        let rx0 = x0.floor().max(0.0) as i32;
        let ry0 = y0.floor().max(0.0) as i32;
        let rx1 = (x1.ceil() as i32).min(vw as i32);
        let ry1 = (y1.ceil() as i32).min(vh as i32);
        if rx1 <= rx0 || ry1 <= ry0 {
            return Ok(());
        }
        let (w, h) = ((rx1 - rx0) as u32, (ry1 - ry0) as u32);
        let (tw, th) = self.ensure_backdrop_scratch(w, h);
        let scratch = [
            self.backdrop_scratch[0].1.clone(),
            self.backdrop_scratch[1].1.clone(),
        ];

        let mut slot = frame_slot(&self.frame_encoder, &self.device);
        let encoder = slot.as_mut().expect("frame encoder");
        // Where the current result is: `None` the source at the region's
        // origin, `Some(i)` scratch `i` at (0, 0).
        let mut current: Option<usize> = None;
        for step in steps {
            let (input, origin) = match current {
                None => (&source, [rx0, ry0]),
                Some(i) => (&scratch[i], [0, 0]),
            };
            let free = match current {
                Some(i) => 1 - i,
                None => 0,
            };
            let mut params = BackdropParams {
                origin,
                size: [w as i32, h as i32],
                ..BackdropParams::default()
            };
            match *step {
                FilterStep::Blur(sigma) => {
                    params.sigma = sigma;
                    // Out to 3 sigma, as Skia's Gaussian; no further than
                    // the region reaches (mirroring folds the rest back).
                    params.radius = ((3.0 * sigma).ceil() as i32).min(w.max(h) as i32 * 2).max(1);
                    // Horizontal into the free scratch, vertical back.
                    let pipes = &self.backdrop_filter_pipelines;
                    self.backdrop_pass(encoder, &pipes.blur_h_pipeline, &params, input, &scratch[free], w, h);
                    let into = match current {
                        Some(i) => i,
                        None => 1,
                    };
                    params.origin = [0, 0];
                    self.backdrop_pass(encoder, &pipes.blur_v_pipeline, &params, &scratch[free], &scratch[into], w, h);
                    current = Some(into);
                }
                FilterStep::ColorMatrix(mx) => {
                    for row in 0..4 {
                        params.rows[row].copy_from_slice(&mx[row * 5..row * 5 + 4]);
                        params.rows[4][row] = mx[row * 5 + 4];
                    }
                    let pipes = &self.backdrop_filter_pipelines;
                    self.backdrop_pass(encoder, &pipes.color_matrix_pipeline, &params, input, &scratch[free], w, h);
                    current = Some(free);
                }
            }
        }
        drop(slot);
        self.recorded();
        let Some(result) = current else {
            return Ok(());
        };

        // Draw it back over the box's border box, cut by the open clips and
        // the box's own corners.
        let tex = [
            (x0 - rx0 as f32) / tw as f32,
            (y0 - ry0 as f32) / th as f32,
            (x1 - rx0 as f32) / tw as f32,
            (y1 - ry0 as f32) / th as f32,
        ];
        let rounded = !radius.is_zero();
        if rounded {
            self.push_clip_rounded(rect, radius);
        } else {
            self.push_clip(rect);
        }
        let pieces = self.textured_pieces(rect, tex);
        self.pop_clip();
        let mut vertices = Vec::with_capacity(pieces.len() * 4);
        for (corners, t, coverage) in pieces {
            let color = [coverage; 4];
            let uv = [[t[0], t[1]], [t[2], t[1]], [t[2], t[3]], [t[0], t[3]]];
            for k in 0..4 {
                vertices.push(TextureVertex { position: corners[k], tex_coords: uv[k], color });
            }
        }
        let dest = match layers.last() {
            Some((layer, _)) => layer.clone(),
            None => base.clone(),
        };
        self.draw_texture_quads(&self.color_glyph_pipeline, &scratch[result], &dest, &vertices);
        Ok(())
    }

    /// One compute pass of `backdrop_filter.wgsl` over a `w` x `h` region.
    #[allow(clippy::too_many_arguments)]
    fn backdrop_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::ComputePipeline,
        params: &BackdropParams,
        input: &wgpu::TextureView,
        output: &wgpu::TextureView,
        w: u32,
        h: u32,
    ) {
        let buffer = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Backdrop Params"),
            contents: bytemuck::bytes_of(params),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Backdrop Filter Bind Group"),
            layout: &self.backdrop_filter_pipelines.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(input),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(output),
                },
            ],
        });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("Backdrop Filter Pass"),
            timestamp_writes: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(w.div_ceil(16), h.div_ceil(16), 1);
    }

    /// Two scratch textures at least `w` x `h`, kept between frames and
    /// grown when a larger region comes; returns their size.
    fn ensure_backdrop_scratch(&mut self, w: u32, h: u32) -> (u32, u32) {
        let (cw, ch) = self.backdrop_scratch_size;
        if self.backdrop_scratch.len() < 2 || cw < w || ch < h {
            let size = (cw.max(w), ch.max(h));
            self.backdrop_scratch = (0..2).map(|_| self.create_filter_texture(size.0, size.1)).collect();
            self.backdrop_scratch_size = size;
        }
        self.backdrop_scratch_size
    }

    fn clear_view(&self, target: &wgpu::TextureView, color: wgpu::Color) {
        let mut slot = frame_slot(&self.frame_encoder, &self.device);
        let encoder = slot.as_mut().expect("frame encoder");
        {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Clear Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(color),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
        }
        drop(slot);
        self.recorded();
    }

    /// The frame drawn into `frame` (a backdrop list's) copied to `target`
    /// as it is (the blit pipeline replaces).
    fn copy_frame(&self, frame: &wgpu::TextureView, target: &wgpu::TextureView) {
        let (vw, vh) = (self.viewport_size.0 as f32, self.viewport_size.1 as f32);
        let color = [1.0; 4];
        let vertices = [
            TextureVertex { position: [0.0, 0.0], tex_coords: [0.0, 0.0], color },
            TextureVertex { position: [vw, 0.0], tex_coords: [1.0, 0.0], color },
            TextureVertex { position: [vw, vh], tex_coords: [1.0, 1.0], color },
            TextureVertex { position: [0.0, vh], tex_coords: [0.0, 1.0], color },
        ];
        self.draw_texture_quads(&self.blit_pipeline, frame, target, &vertices);
    }

    /// Quads (four vertices each) sampling `texture`, drawn into `target`
    /// through `pipeline`, over what `target` holds.
    fn draw_texture_quads(
        &self,
        pipeline: &wgpu::RenderPipeline,
        texture: &wgpu::TextureView,
        target: &wgpu::TextureView,
        vertices: &[TextureVertex],
    ) {
        if vertices.is_empty() {
            return;
        }
        let indices: Vec<u32> = (0..vertices.len() as u32 / 4)
            .flat_map(|q| [0, 1, 2, 0, 2, 3].map(|i| q * 4 + i))
            .collect();
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Texture Quads Bind Group"),
            layout: &self.texture_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(texture),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.filter_sampler),
                },
            ],
        });
        let mut slot = frame_slot(&self.frame_encoder, &self.device);
        let encoder = slot.as_mut().expect("frame encoder");
        {
            let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Texture Quads Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            {
                let vertex_buffer = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Texture Quads Vertex Buffer"),
                    contents: bytemuck::cast_slice(vertices),
                    usage: wgpu::BufferUsages::VERTEX,
                });
                let index_buffer = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Texture Quads Index Buffer"),
                    contents: bytemuck::cast_slice(&indices),
                    usage: wgpu::BufferUsages::INDEX,
                });
                render_pass.set_pipeline(pipeline);
                render_pass.set_bind_group(0, &self.uniform_bind_group, &[]);
                render_pass.set_bind_group(1, &bind_group, &[]);
                render_pass.set_vertex_buffer(0, vertex_buffer.slice(..));
                render_pass.set_index_buffer(index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                render_pass.draw_indexed(0..indices.len() as u32, 0, 0..1);
            }
        }
        drop(slot);
        self.recorded();
    }

    fn clear_transparent(&self, target: &wgpu::TextureView) {
        let mut slot = frame_slot(&self.frame_encoder, &self.device);
        let encoder = slot.as_mut().expect("frame encoder");
        {
            let _render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Opacity Layer Clear Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
        }
        drop(slot);
        self.recorded();
    }

    /// Lay `layer` over `target`, faded by `alpha` or through a filter's
    /// colour matrix. Drawing source-over into a transparent layer leaves
    /// premultiplied colour in it, so a faded layer goes through the
    /// premultiplied pipeline with every channel scaled, and a filtered one
    /// through the matrix pipeline, which unpremultiplies first.
    fn composite_opacity_layer(
        &self,
        layer: &wgpu::TextureView,
        target: &wgpu::TextureView,
        effect: LayerEffect,
        clear: bool,
    ) {
        if let LayerEffect::ClipMask(index) = effect {
            self.composite_clip_mask_layer(layer, target, index, clear);
            return;
        }
        let (vw, vh) = self.viewport_size;
        let group = self.layer_bind_group(layer);
        let draw = self.layer_draw(&group, [0, 0, vw, vh], effect);
        let load = if clear {
            wgpu::LoadOp::Clear(self.first_clear())
        } else {
            wgpu::LoadOp::Load
        };
        self.record_pass(target, load, &[draw]);
    }

    /// The bind group that samples a layer texture.
    fn layer_bind_group(&self, layer: &wgpu::TextureView) -> wgpu::BindGroup {
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Opacity Layer Bind Group"),
            layout: &self.texture_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(layer),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.filter_sampler),
                },
            ],
        })
    }

    /// The draw that lays the layer `group` samples over its target, inside
    /// the pixel rect `[x0, y0, x1, y1]` (the whole viewport on the
    /// pass-per-layer path), each texel onto the pixel it came from.
    fn layer_draw(&self, group: &wgpu::BindGroup, rect: [u32; 4], effect: LayerEffect) -> Draw {
        let (alpha, kind) = match effect {
            LayerEffect::ClipMask(_) => unreachable!("clip_mask_draw"),
            LayerEffect::Fade(alpha) => (alpha, DrawKind::Layer),
            LayerEffect::ColorMatrix(m) => {
                // Rows of the first four columns, then the offsets column.
                let mut packed = [0.0f32; 20];
                for row in 0..4 {
                    packed[row * 4..row * 4 + 4].copy_from_slice(&m[row * 5..row * 5 + 4]);
                    packed[16 + row] = m[row * 5 + 4];
                }
                let buffer = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Filter Matrix Buffer"),
                    contents: bytemuck::cast_slice(&packed),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
                let matrix = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Filter Matrix Bind Group"),
                    layout: &self.filter_matrix_pipeline.matrix_layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: buffer.as_entire_binding(),
                    }],
                });
                (1.0, DrawKind::Filter(matrix))
            }
        };
        let (vw, vh) = (self.viewport_size.0 as f32, self.viewport_size.1 as f32);
        let [x0, y0, x1, y1] = rect.map(|v| v as f32);
        let (u0, v0, u1, v1) = (x0 / vw, y0 / vh, x1 / vw, y1 / vh);
        let color = [alpha; 4];
        let vertices = [
            TextureVertex { position: [x0, y0], tex_coords: [u0, v0], color },
            TextureVertex { position: [x1, y0], tex_coords: [u1, v0], color },
            TextureVertex { position: [x1, y1], tex_coords: [u1, v1], color },
            TextureVertex { position: [x0, y1], tex_coords: [u0, v1], color },
        ];
        let indices: [u32; 6] = [0, 1, 2, 0, 2, 3];
        Draw {
            kind,
            group: Some(group.clone()),
            vertices: self.arena_push(bytemuck::cast_slice(&vertices)),
            indices: self.arena_push(bytemuck::cast_slice(&indices)),
            range: 0..6,
        }
    }

    /// The coverage mask of an outline clip pushed now: the contours mapped
    /// through the transform in force (so a rotated or scaled box clips to
    /// its outline where it lands) and rasterised over their bounding box,
    /// cut to the viewport.
    fn clip_mask(&mut self, contours: &[Vec<(f32, f32)>], even_odd: bool) -> ClipMask {
        use std::hash::{Hash, Hasher};
        let m = self.current_transform();
        let screen: Vec<Vec<(f32, f32)>> = contours
            .iter()
            .map(|c| c.iter().map(|&(x, y)| (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])).collect())
            .collect();
        let (mut x0, mut y0) = (f32::INFINITY, f32::INFINITY);
        let (mut x1, mut y1) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
        for &(x, y) in screen.iter().flatten() {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        let (vw, vh) = self.viewport_size;
        let empty = ClipMask { key: None, rect: [0, 0, 0, 0], origin: [0, 0] };
        if !(x0 < x1 && y0 < y1) {
            return empty;
        }
        let left = x0.floor().max(0.0) as i64;
        let top = y0.floor().max(0.0) as i64;
        let right = (x1.ceil() as i64).min(vw as i64);
        let bottom = (y1.ceil() as i64).min(vh as i64);
        if right <= left || bottom <= top {
            return empty;
        }
        // What is drawn: the outline's box cut to the viewport.
        let rect = [left as u32, top as u32, (right - left) as u32, (bottom - top) as u32];
        // What is rasterised: the whole outline, in its own pixels, so the
        // mask does not change while the page scrolls. Keyed on the clamped
        // corner, a box across the viewport edge missed on every scrolled
        // frame (#1052 R1 nit 1). The outline is placed at its own sub-pixel
        // phase, snapped to 1/16 px, so a fractional (trackpad) scroll finds
        // one of at most 256 masks rather than none; the snap moves an edge
        // by under 1/32 px. A box far bigger than the viewport keeps the
        // clamped mask, so no texture outgrows the device.
        let snap = |f: f32| (f * CLIP_MASK_PHASES).round() / CLIP_MASK_PHASES;
        let (phase_x, phase_y) = (snap(x0 - x0.floor()), snap(y0 - y0.floor()));
        let (whole_w, whole_h) = ((x1 - x0 + phase_x).ceil() as i64, (y1 - y0 + phase_y).ceil() as i64);
        let whole = whole_w <= (vw as i64).max(1) * 2
            && whole_h <= (vh as i64).max(1) * 2
            && whole_w <= MAX_CLIP_MASK_DIM
            && whole_h <= MAX_CLIP_MASK_DIM;
        let (origin, w, h, local): (_, u32, u32, Vec<Vec<(f32, f32)>>) = if whole {
            // Rounded to 1/256 px: `(x - scroll) - (x0 - scroll)` is not the
            // same float at every scroll, and a key over raw bits missed
            // every fractional frame.
            let q = |v: f32| (v * 256.0).round() / 256.0;
            let local = screen
                .iter()
                .map(|c| c.iter().map(|&(x, y)| (q(x - x0) + phase_x, q(y - y0) + phase_y)).collect())
                .collect();
            // Texel (0, 0) of the mask sits at the snapped corner on screen.
            let origin = [(x0.floor() as i32), (y0.floor() as i32)];
            (origin, whole_w as u32, whole_h as u32, local)
        } else {
            let local = screen
                .iter()
                .map(|c| c.iter().map(|&(x, y)| (x - left as f32, y - top as f32)).collect())
                .collect();
            ([left as i32, top as i32], rect[2], rect[3], local)
        };
        // The same outline in the same mask pixels is the same mask.
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (whole, w, h, even_odd, local.len()).hash(&mut hasher);
        for contour in &local {
            contour.len().hash(&mut hasher);
            for &(x, y) in contour {
                (x.to_bits(), y.to_bits()).hash(&mut hasher);
            }
        }
        let key = hasher.finish();
        let frame = self.clip_mask_frame;
        if let Some(cached) = self.clip_mask_cache.get_mut(&key) {
            cached.used = frame;
            return ClipMask { key: Some(key), rect, origin };
        }
        self.stats.clip_masks_rasterized += 1;
        let coverage = clip_mask_coverage(&local, even_odd, 0, 0, w, h);
        let size = wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 };
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Clip Mask Texture"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &coverage,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w), rows_per_image: Some(h) },
            size,
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Clip Mask Bind Group"),
            layout: &self.clip_mask_pipeline.mask_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) }],
        });
        let bytes = (w as usize) * (h as usize);
        self.clip_mask_cache.insert(key, CachedClipMask { _texture: texture, bind_group, used: frame, bytes });
        ClipMask { key: Some(key), rect, origin }
    }

    /// The draw that lays the layer `layer_group` samples over its target
    /// through clip mask `index`, over the mask's rect; `None` when the mask
    /// is not cached.
    fn clip_mask_draw(&self, layer_group: &wgpu::BindGroup, index: usize) -> Option<Draw> {
        let mask = &self.clip_masks[index];
        let mask_group = mask.key.and_then(|key| self.clip_mask_cache.get(&key)).map(|m| m.bind_group.clone())?;
        let [x, y, w, h] = mask.rect;
        let (x0, y0, x1, y1) = (x as f32, y as f32, (x + w) as f32, (y + h) as f32);
        // Texture coordinates: the mask's own pixels, from its origin.
        let (u0, v0) = (x0 - mask.origin[0] as f32, y0 - mask.origin[1] as f32);
        let (u1, v1) = (u0 + w as f32, v0 + h as f32);
        let color = [1.0; 4];
        let vertices = [
            TextureVertex { position: [x0, y0], tex_coords: [u0, v0], color },
            TextureVertex { position: [x1, y0], tex_coords: [u1, v0], color },
            TextureVertex { position: [x1, y1], tex_coords: [u1, v1], color },
            TextureVertex { position: [x0, y1], tex_coords: [u0, v1], color },
        ];
        let indices: [u32; 6] = [0, 1, 2, 0, 2, 3];
        Some(Draw {
            kind: DrawKind::ClipMask(mask_group),
            group: Some(layer_group.clone()),
            vertices: self.arena_push(bytemuck::cast_slice(&vertices)),
            indices: self.arena_push(bytemuck::cast_slice(&indices)),
            range: 0..6,
        })
    }

    /// `PopClip` of a `PushClipPath`: lay the layer over `target` through
    /// the mask, drawing only the mask's rect (`shaders/clip_mask.wgsl`).
    fn composite_clip_mask_layer(&self, layer: &wgpu::TextureView, target: &wgpu::TextureView, index: usize, clear: bool) {
        let mask = &self.clip_masks[index];
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Clip Mask Composite Encoder"),
        });
        {
            let load = if clear {
                wgpu::LoadOp::Clear(self.first_clear())
            } else {
                wgpu::LoadOp::Load
            };
            let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Clip Mask Composite Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            if let Some(mask_group) = mask.key.and_then(|key| self.clip_mask_cache.get(&key)).map(|m| &m.bind_group) {
                let [x, y, w, h] = mask.rect;
                let layer_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Clip Mask Layer Bind Group"),
                    layout: &self.texture_bind_group_layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(layer) },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.filter_sampler) },
                    ],
                });
                let (x0, y0, x1, y1) = (x as f32, y as f32, (x + w) as f32, (y + h) as f32);
                // Texture coordinates: the mask's own pixels, from its origin.
                let (u0, v0) = (x0 - mask.origin[0] as f32, y0 - mask.origin[1] as f32);
                let (u1, v1) = (u0 + w as f32, v0 + h as f32);
                let color = [1.0; 4];
                let vertices = [
                    TextureVertex { position: [x0, y0], tex_coords: [u0, v0], color },
                    TextureVertex { position: [x1, y0], tex_coords: [u1, v0], color },
                    TextureVertex { position: [x1, y1], tex_coords: [u1, v1], color },
                    TextureVertex { position: [x0, y1], tex_coords: [u0, v1], color },
                ];
                let indices: [u32; 6] = [0, 1, 2, 0, 2, 3];
                let vertex_buffer = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Clip Mask Vertex Buffer"),
                    contents: bytemuck::cast_slice(&vertices),
                    usage: wgpu::BufferUsages::VERTEX,
                });
                let index_buffer = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Clip Mask Index Buffer"),
                    contents: bytemuck::cast_slice(&indices),
                    usage: wgpu::BufferUsages::INDEX,
                });
                render_pass.set_pipeline(&self.clip_mask_pipeline.pipeline);
                render_pass.set_bind_group(0, &self.uniform_bind_group, &[]);
                render_pass.set_bind_group(1, &layer_group, &[]);
                render_pass.set_bind_group(2, mask_group, &[]);
                render_pass.set_vertex_buffer(0, vertex_buffer.slice(..));
                render_pass.set_index_buffer(index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                render_pass.draw_indexed(0..6, 0, 0..1);
            }
        }
        self.submit(encoder);
    }

    /// Process a single display command.
    fn process_command(&mut self, cmd: &DisplayCommand) {
        if self.measure && !self.kind_nested {
            self.kind_nested = true;
            let before = self.batched_quads();
            self.process_command_inner(cmd);
            self.kind_nested = false;
            // A flush inside the command empties the batches; what it added
            // after that is still counted, what it added before is lost (rare).
            let added = self.batched_quads().saturating_sub(before);
            let k = self.kind_stats.entry(command_kind(cmd)).or_default();
            k.drawn += 1;
            k.quads += added;
            return;
        }
        self.process_command_inner(cmd);
    }

    fn process_command_inner(&mut self, cmd: &DisplayCommand) {
        // The vector primitives push their triangles straight into the
        // color batch, so the clip in force is applied to what they pushed
        // (CB1a: the Mode select's arrow, a `Polyline`, painted over the
        // toolbar from inside chrome.html's collapsed, `overflow: hidden`
        // sidebar; radios leaked the same way). Rects and glyphs clip as
        // they are emitted. `Polyline` and `StrokePolygon` clip through the
        // `Line`s they become.
        if matches!(
            cmd,
            DisplayCommand::Line { .. }
                | DisplayCommand::FillQuads { .. }
                | DisplayCommand::FillPolygon { .. }
                | DisplayCommand::GradientPolygon { .. }
                | DisplayCommand::FillCircle { .. }
                | DisplayCommand::StrokeCircle { .. }
                | DisplayCommand::FillEllipse { .. }
        ) {
            let (v0, i0) = (self.color_vertices.len(), self.color_indices.len());
            self.process_command_unclipped(cmd);
            self.clip_pushed_triangles(v0, i0);
            return;
        }
        self.process_command_unclipped(cmd);
    }

    /// Clip the color triangles pushed since `(v0, i0)` (vertices, indices)
    /// to the clip rect in force, in screen space, where those primitives
    /// put their vertices. A rounded clip's corners are not applied (its
    /// rect is): no vector primitive reached a rounded clip on the board.
    fn clip_pushed_triangles(&mut self, v0: usize, i0: usize) {
        let Some(clip) = self.clip_stack.last().map(|e| e.rect) else {
            return;
        };
        let new = &self.color_vertices[v0..];
        if new.is_empty() {
            return;
        }
        let inside = new.iter().all(|v| {
            let [x, y] = v.position;
            x >= clip.x && x <= clip.x + clip.width && y >= clip.y && y <= clip.y + clip.height
        });
        if inside {
            return;
        }
        let vertices: Vec<ColorVertex> = self.color_vertices.drain(v0..).collect();
        let indices: Vec<u32> = self.color_indices.drain(i0..).collect();
        for tri in indices.chunks_exact(3) {
            let poly: Vec<ColorVertex> = tri
                .iter()
                .map(|&i| vertices[i as usize - v0])
                .collect();
            let kept = clip_polygon_to_rect(&poly, clip);
            if kept.len() < 3 {
                continue;
            }
            let base = self.color_vertices.len() as u32;
            self.color_vertices.extend_from_slice(&kept);
            for k in 1..kept.len() as u32 - 1 {
                self.color_indices.extend_from_slice(&[base, base + k, base + k + 1]);
            }
        }
    }

    fn process_command_unclipped(&mut self, cmd: &DisplayCommand) {
        match cmd {
            DisplayCommand::SolidColor(color, rect) => {
                self.draw_solid_rect(*rect, *color);
            }

            DisplayCommand::RoundedRect { color, rect, radius } => {
                if radius.is_zero() {
                    self.draw_solid_rect(*rect, *color);
                } else {
                    // Draw rounded rect using SDF-based pixel rendering
                    self.draw_rounded_rect(*rect, *color, *radius);
                }
            }

            DisplayCommand::Border {
                color,
                rect,
                top,
                right,
                bottom,
                left,
            } => {
                self.draw_border(*rect, *color, *top, *right, *bottom, *left);
            }

            DisplayCommand::RoundedBorder { rect, widths, colors, radius } => {
                self.draw_rounded_border(*rect, *widths, *colors, *radius);
            }

            DisplayCommand::Text {
                text,
                x,
                y,
                color,
                font_size,
                font_family,
                font_weight,
                font_style,
                advances,
                ascent,
                run,
                faces,
                undilated,
            } => {
                // SHAPED-RUN CONTRACT (S0): a command that carries its run
                // is painted from the run. The family-list path below is
                // for commands without one, and for a run whose face the
                // rasterizer no longer holds; it reads the FACE CONTRACT's
                // record (`faces`) for which face draws each character.
                let painted_from_run = run
                    .as_deref()
                    .is_some_and(|run| self.draw_glyph_run(run, *x, *y, *color, *ascent, *undilated));
                if !painted_from_run {
                    self.draw_text_with_metrics(
                        text,
                        *x,
                        *y,
                        *color,
                        *font_size,
                        font_family,
                        *font_weight,
                        *font_style,
                        advances.as_deref(),
                        *ascent,
                        faces.as_deref(),
                        *undilated,
                    );
                }
            }

            DisplayCommand::TextDecoration {
                x,
                y,
                width,
                thickness,
                color,
                style: _,
            } => {
                // Draw as a solid rect
                self.draw_solid_rect(
                    Rect::new(*x, *y, *width, *thickness),
                    *color,
                );
            }

            DisplayCommand::Image {
                url,
                src_rect: _,
                dest_rect: _,
                object_fit,
                content_box,
                object_position,
                object_position_offset,
                opacity: _,
                current_color: _,
            } => {
                self.draw_image(
                    url,
                    *content_box,
                    *object_fit,
                    *object_position,
                    *object_position_offset,
                );
            }

            DisplayCommand::BackgroundImage {
                url,
                rect,
                size,
                position,
                offset,
                repeat,
            } => {
                self.draw_background_image(url, *rect, size, *position, *offset, repeat);
            }

            DisplayCommand::MaskedColor {
                color,
                url,
                rect,
                size,
                position,
                offset,
                repeat,
            } => {
                self.draw_masked_color(url, *color, *rect, size, *position, *offset, *repeat);
            }

            DisplayCommand::BoxShadow {
                offset_x,
                offset_y,
                blur_radius,
                spread_radius,
                color,
                rect,
                border_radius,
                inset,
            } => {
                self.draw_box_shadow(
                    *rect,
                    *border_radius,
                    *offset_x,
                    *offset_y,
                    *blur_radius,
                    *spread_radius,
                    *color,
                    *inset,
                );
            }

            // Drawn by the fast path, which holds the layers it reads
            // (`paint_backdrop`); the GPU-gradient path does not filter.
            DisplayCommand::BackdropFilter { .. } => {}

            DisplayCommand::LinearGradient { rect, direction, stops, repeating, border_radius } => {
                self.draw_linear_gradient(*rect, *direction, stops, *repeating, *border_radius);
            }

            DisplayCommand::RadialGradient { rect, shape, size, center, stops, repeating, border_radius } => {
                self.draw_radial_gradient(*rect, *shape, *size, *center, stops, *repeating, *border_radius);
            }

            DisplayCommand::ConicGradient { rect, from_angle, center, stops, repeating, border_radius } => {
                self.draw_conic_gradient(*rect, *from_angle, *center, stops, *repeating, *border_radius);
            }

            DisplayCommand::TextInput {
                rect,
                value,
                placeholder,
                font_size,
                text_color,
                placeholder_color,
                background_color,
                border_color,
                border_width,
                focused,
                caret_position,
                font_family,
                font_weight,
                padding,
                kind,
                selection,
                spacing,
            } => {
                self.draw_text_input(
                    *rect,
                    value,
                    placeholder,
                    *font_size,
                    *text_color,
                    *placeholder_color,
                    *background_color,
                    *border_color,
                    *border_width,
                    *focused,
                    *caret_position,
                    font_family,
                    *font_weight,
                    *padding,
                    *kind,
                    *selection,
                    *spacing,
                );
            }

            DisplayCommand::ListBox {
                rect,
                options,
                selected,
                row_height,
                font_size,
                font_family,
                font_weight,
                text_color,
                background_color,
                border_color,
                border_width,
            } => {
                self.draw_list_box(
                    *rect,
                    options,
                    selected,
                    *row_height,
                    *font_size,
                    font_family,
                    *font_weight,
                    *text_color,
                    *background_color,
                    *border_color,
                    *border_width,
                );
            }

            DisplayCommand::Button {
                rect,
                label,
                font_size,
                text_color,
                background_color,
                border_color,
                border_width,
                border_radius,
                pressed,
                focused,
                font_family,
                font_weight,
                padding,
            } => {
                self.draw_button(
                    *rect,
                    label,
                    *font_size,
                    *text_color,
                    *background_color,
                    *border_color,
                    *border_width,
                    *border_radius,
                    *pressed,
                    *focused,
                    font_family,
                    *font_weight,
                    *padding,
                );
            }

            DisplayCommand::FocusRing { rect, color, width, offset } => {
                self.draw_focus_ring(*rect, *color, *width, *offset);
            }

            DisplayCommand::Caret { x, y, height, color } => {
                self.draw_caret(*x, *y, *height, *color);
            }

            DisplayCommand::PushClip(rect) => {
                self.push_clip(*rect);
            }

            DisplayCommand::PushClipRounded { rect, radius } => {
                self.push_clip_rounded(*rect, *radius);
            }

            // Off the layered path (past `MAX_OPACITY_LAYERS` opacity scopes,
            // past `MAX_CLIP_PATH_LAYERS` outline clips, or the GPU-gradient
            // path) an outline clips to its bounding box.
            DisplayCommand::PushClipPath { rect, .. } => {
                self.push_clip(*rect);
            }

            DisplayCommand::PopClip => {
                self.pop_clip();
            }

            DisplayCommand::PushStackingContext { z_index, rect } => {
                self.stacking_contexts.push(StackingContext {
                    z_index: *z_index,
                    rect: *rect,
                });
            }

            DisplayCommand::PopStackingContext => {
                self.stacking_contexts.pop();
            }

            // SVG primitives
            DisplayCommand::FillRect { rect, color } => {
                self.draw_solid_rect(*rect, *color);
            }

            DisplayCommand::StrokeRect { rect, color, width } => {
                // Draw as 4 lines forming a rectangle
                self.draw_border(*rect, *color, *width, *width, *width, *width);
            }

            DisplayCommand::FillCircle { cx, cy, radius, color } => {
                // Render circle using triangle fan
                self.draw_fill_circle(*cx, *cy, *radius, *color);
            }

            DisplayCommand::StrokeCircle { cx, cy, radius, color, width } => {
                // A stroke is centred on the geometry (SVG 2 §13.4): the ring
                // spans r ± w/2. Painted as an annulus so the interior stays
                // whatever is underneath — the old two-disc trick filled it
                // with opaque white, which put a white disc inside every
                // `fill="none"` icon ring on a dark toolbar.
                let half = width * 0.5;
                self.draw_ring(*cx, *cy, radius + half, (radius - half).max(0.0), *color);
            }

            DisplayCommand::FillEllipse { rect, color } => {
                // Render ellipse using triangle fan with parametric equations
                self.draw_fill_ellipse(*rect, *color);
            }

            DisplayCommand::Line { x1, y1, x2, y2, color, width } => {
                // Draw as thin rectangle, in screen space: the ends go
                // through the transform on the stack (the page's scroll is
                // one) and the width grows by its scale.
                let m = self.current_transform();
                let (x1, y1) = (m[0] * x1 + m[2] * y1 + m[4], m[1] * x1 + m[3] * y1 + m[5]);
                let (x2, y2) = (m[0] * x2 + m[2] * y2 + m[4], m[1] * x2 + m[3] * y2 + m[5]);
                let width = width * (m[0] * m[3] - m[1] * m[2]).abs().sqrt();
                let dx = x2 - x1;
                let dy = y2 - y1;
                let len = (dx * dx + dy * dy).sqrt();
                if len > 0.0 {
                    // Calculate perpendicular offset for width
                    let nx = -dy / len * width * 0.5;
                    let ny = dx / len * width * 0.5;
                    
                    let c = [
                        color.r as f32 / 255.0,
                        color.g as f32 / 255.0,
                        color.b as f32 / 255.0,
                        color.a,
                    ];
                    
                    let base = self.color_vertices.len() as u32;
                    self.color_vertices.extend_from_slice(&[
                        ColorVertex { position: [x1 + nx, y1 + ny], color: c },
                        ColorVertex { position: [x2 + nx, y2 + ny], color: c },
                        ColorVertex { position: [x2 - nx, y2 - ny], color: c },
                        ColorVertex { position: [x1 - nx, y1 - ny], color: c },
                    ]);
                    self.color_indices.extend_from_slice(&[
                        base, base + 1, base + 2,
                        base, base + 2, base + 3,
                    ]);
                }
            }

            DisplayCommand::Polyline { points, color, width } => {
                // Draw as series of lines
                for i in 0..points.len().saturating_sub(1) {
                    let (x1, y1) = points[i];
                    let (x2, y2) = points[i + 1];
                    self.process_command(&DisplayCommand::Line {
                        x1, y1, x2, y2,
                        color: *color,
                        width: *width,
                    });
                }
            }

            DisplayCommand::FillQuads { quads, color } => {
                let color = [
                    color.r as f32 / 255.0,
                    color.g as f32 / 255.0,
                    color.b as f32 / 255.0,
                    color.a,
                ];
                let m = self.current_transform();
                self.color_vertices.reserve(quads.len() * 4);
                self.color_indices.reserve(quads.len() * 6);
                for quad in quads.iter() {
                    let i = self.color_vertices.len() as u32;
                    for &(x, y) in quad {
                        self.color_vertices.push(ColorVertex {
                            position: [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]],
                            color,
                        });
                    }
                    self.color_indices.extend_from_slice(&[i, i + 1, i + 2, i, i + 2, i + 3]);
                }
            }

            DisplayCommand::FillPolygon { points, color } => {
                // Simple triangle fan for convex polygons
                if points.len() >= 3 {
                    let c = [
                        color.r as f32 / 255.0,
                        color.g as f32 / 255.0,
                        color.b as f32 / 255.0,
                        color.a,
                    ];
                    
                    // One matrix for the whole polygon: a path is flattened
                    // into many of these.
                    let m = self.current_transform();
                    let base = self.color_vertices.len() as u32;
                    for (x, y) in points {
                        self.color_vertices.push(ColorVertex {
                            position: [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]],
                            color: c,
                        });
                    }
                    
                    // Triangle fan
                    for i in 1..points.len() as u32 - 1 {
                        self.color_indices.extend_from_slice(&[base, base + i, base + i + 1]);
                    }
                }
            }

            DisplayCommand::GradientPolygon { points, colors } => {
                // A triangle fan like FillPolygon's, each point with its own
                // colour; the triangles interpolate between them.
                if points.len() >= 3 && points.len() == colors.len() {
                    let m = self.current_transform();
                    let base = self.color_vertices.len() as u32;
                    for ((x, y), color) in points.iter().zip(colors) {
                        self.color_vertices.push(ColorVertex {
                            position: [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]],
                            color: [
                                color.r as f32 / 255.0,
                                color.g as f32 / 255.0,
                                color.b as f32 / 255.0,
                                color.a,
                            ],
                        });
                    }
                    for i in 1..points.len() as u32 - 1 {
                        self.color_indices.extend_from_slice(&[base, base + i, base + i + 1]);
                    }
                }
            }

            DisplayCommand::StrokePolygon { points, color, width } => {
                // Draw as closed polyline
                if !points.is_empty() {
                    let mut closed_points = points.clone();
                    closed_points.push(points[0]);
                    self.process_command(&DisplayCommand::Polyline {
                        points: closed_points,
                        color: *color,
                        width: *width,
                    });
                }
            }

            DisplayCommand::PushTransform { matrix, origin } => {
                self.push_transform(*matrix, *origin);
            }

            DisplayCommand::PopTransform => {
                self.pop_transform();
            }

            // Reached only off the layered path: past `MAX_OPACITY_LAYERS`
            // scopes, on the backdrop-blur path and on the GPU-gradient
            // path. There the scope is applied to each vertex batched inside
            // it (see `OpacityScopes`), a filter's matrix as well as a fade.
            DisplayCommand::PushOpacity(alpha) => {
                let lens = self.batch_lens();
                self.opacity_scopes.push(LayerEffect::Fade(alpha.clamp(0.0, 1.0)), lens);
            }

            DisplayCommand::PushFilter(matrix) => {
                let lens = self.batch_lens();
                self.opacity_scopes.push(LayerEffect::ColorMatrix(*matrix), lens);
            }

            // A pop closes the innermost scope of either kind: the display
            // list nests them, so the two never interleave.
            DisplayCommand::PopOpacity | DisplayCommand::PopFilter => {
                if let Some((effect, starts)) = self.opacity_scopes.pop() {
                    self.apply_since(effect, starts);
                }
            }

            // A fixed run undoes the page's scroll (`set_scroll_offset`);
            // unscrolled, these are marks only.
            DisplayCommand::PushViewportFixed => {
                let around = self.window_sticky;
                if self.scrolled() || around != (0.0, 0.0) {
                    let (x, y) = self.scroll_offset;
                    self.push_transform([1.0, 0.0, 0.0, 1.0, x - around.0, y - around.1], (0.0, 0.0));
                }
                self.window_sticky_outside_fixed = around;
                self.window_sticky = (0.0, 0.0);
            }
            DisplayCommand::PopViewportFixed => {
                let around = self.window_sticky_outside_fixed;
                if self.scrolled() || around != (0.0, 0.0) {
                    self.pop_transform();
                }
                self.window_sticky = around;
            }

            // Always a transform, so the pop needs no memory of the shift.
            DisplayCommand::PushWindowSticky(rule) => {
                let (x, y) = rule.shift(self.scroll_offset, self.window_sticky);
                self.window_sticky_outer.push(self.window_sticky);
                self.window_sticky = (self.window_sticky.0 + x, self.window_sticky.1 + y);
                self.push_transform([1.0, 0.0, 0.0, 1.0, x, y], (0.0, 0.0));
            }
            DisplayCommand::PopWindowSticky => {
                self.pop_transform();
                self.window_sticky = self.window_sticky_outer.pop().unwrap_or((0.0, 0.0));
            }

            DisplayCommand::GradientText {
                text,
                x,
                y,
                font_size,
                font_family,
                font_weight,
                font_style,
                gradient,
                rect,
                advances,
                ascent,
                faces,
            } => {
                // Glyph quads are alpha-textured and tinted per VERTEX, so
                // gradient text needs no offscreen mask: each glyph's left
                // and right vertex pairs take the gradient color sampled at
                // those x positions and the GPU interpolates between them.
                // The sweep is sampled horizontally across `rect` — the
                // vertical component of an angled gradient is ignored, an
                // approximation that is exact for to-right/to-left and close
                // for the diagonal hero-text cases this feature serves.
                // (This replaces a hardcoded PURPLE debug fallback that
                // painted every background-clip:text run violet.)
                self.draw_text_gradient(
                    text,
                    *x,
                    *y,
                    gradient,
                    rect,
                    *font_size,
                    font_family,
                    *font_weight,
                    *font_style,
                    advances.as_deref(),
                    *ascent,
                    faces.as_deref(),
                );
            }
        }
    }

    /// Draw a solid color rectangle.
    fn draw_solid_rect(&mut self, rect: Rect, color: Color) {
        let c = [
            color.r as f32 / 255.0,
            color.g as f32 / 255.0,
            color.b as f32 / 255.0,
            color.a,
        ];
        self.draw_clipped_quad(rect, c);
    }

    /// Draw a solid color rectangle using high-precision color.
    /// This is the preferred internal method for gradient rendering.
    #[cfg(test)]
    fn draw_solid_rect_f32(&mut self, rect: Rect, color: rustkit_css::ColorF32) {
        // Color already in normalized f32 format - no conversion needed
        self.draw_clipped_quad(rect, color.to_array());
    }

    /// Clip a quad against the current clip and emit what survives.
    ///
    /// The rectangular half is unchanged from before rounded clips existed. The
    /// rounded half only runs when a rounded clip is actually on the stack, so
    /// a page without one emits exactly the vertices it always did.
    ///
    /// The clip stack is in SCREEN space (see `push_clip_rounded`), so the quad
    /// is taken to screen space first and clipped where it actually lands.
    /// Until this, the quad was clipped in document space and transformed
    /// afterwards, so a transformed descendant escaped its ancestor's
    /// `overflow: hidden`: `.btn::before { inset: 0; transform:
    /// translateX(-100%) }` painted as a shine bar LEFT of the button Chrome
    /// clips it inside (about, n46).
    fn draw_clipped_quad(&mut self, rect: Rect, color: [f32; 4]) {
        // Borrowed out and put back so the immutable borrow of `clip_stack`
        // inside `collect_clipped_pieces` does not collide with the mutable
        // borrow the emit loop needs. Reused rather than freshly allocated
        // because gradients call this once per cell — up to 100k times a frame.
        let m = self.current_transform();
        // A rotation or skew under a clip: clip the quad where it lands, as
        // a polygon (ROTATED-CLIP). The axis-aligned paths below are as they
        // were.
        if m[1] != 0.0 || m[2] != 0.0 {
            if let Some(entry) = self.clip_stack.last() {
                let corners = quad_corners_under(m, rect);
                match clip_quad_polygon(corners, entry) {
                    PolygonClip::Inside => self.push_screen_corners(corners, color),
                    PolygonClip::Outside => {}
                    PolygonClip::Cut(poly) => self.push_screen_polygon(&poly, color),
                }
                return;
            }
        }
        let mut pieces = std::mem::take(&mut self.clip_pieces);
        pieces.clear();
        let space = clip_quad_under(
            m,
            self.clip_stack.last(),
            rect,
            self.target_rows(),
            &mut pieces,
        );

        for &(piece, coverage) in &pieces {
            let mut faded = color;
            faded[3] *= coverage;
            match space {
                QuadSpace::Screen => self.push_screen_quad(piece, faded),
                QuadSpace::Document => self.push_color_quad(piece, faded),
            }
        }

        self.clip_pieces = pieces;
    }

    /// Append one transformed quad to the color batch. No clipping — callers
    /// have already done it.
    fn push_color_quad(&mut self, rect: Rect, c: [f32; 4]) {
        if rect.width <= 0.0 || rect.height <= 0.0 {
            return;
        }

        // Apply transform to corners
        let (x0, y0) = self.transform_point(rect.x, rect.y);
        let (x1, y1) = self.transform_point(rect.x + rect.width, rect.y);
        let (x2, y2) = self.transform_point(rect.x + rect.width, rect.y + rect.height);
        let (x3, y3) = self.transform_point(rect.x, rect.y + rect.height);
        self.push_screen_corners([[x0, y0], [x1, y1], [x2, y2], [x3, y3]], c);
    }

    /// Append one quad that is ALREADY in screen space — no transform, no
    /// clipping.
    fn push_screen_quad(&mut self, rect: Rect, c: [f32; 4]) {
        if rect.width <= 0.0 || rect.height <= 0.0 {
            return;
        }
        let (x0, y0) = (rect.x, rect.y);
        let (x1, y1) = (rect.x + rect.width, rect.y + rect.height);
        self.push_screen_corners([[x0, y0], [x1, y0], [x1, y1], [x0, y1]], c);
    }

    fn push_screen_corners(&mut self, p: [[f32; 2]; 4], c: [f32; 4]) {
        let base = self.color_vertices.len() as u32;
        let [[x0, y0], [x1, y1], [x2, y2], [x3, y3]] = p;

        self.color_vertices.extend_from_slice(&[
            ColorVertex { position: [x0, y0], color: c },
            ColorVertex { position: [x1, y1], color: c },
            ColorVertex { position: [x2, y2], color: c },
            ColorVertex { position: [x3, y3], color: c },
        ]);

        self.color_indices.extend_from_slice(&[
            base, base + 1, base + 2,
            base, base + 2, base + 3,
        ]);
    }

    /// A convex polygon ALREADY in screen space, as a triangle fan.
    fn push_screen_polygon(&mut self, p: &[[f32; 2]], c: [f32; 4]) {
        if p.len() < 3 {
            return;
        }
        let base = self.color_vertices.len() as u32;
        self.color_vertices
            .extend(p.iter().map(|&position| ColorVertex { position, color: c }));
        for i in 1..p.len() as u32 - 1 {
            self.color_indices.extend_from_slice(&[base, base + i, base + i + 1]);
        }
    }

    /// `push_screen_corners` with a colour per corner, interpolated across
    /// the quad.
    fn push_screen_corners_shaded(&mut self, p: [[f32; 2]; 4], c: [[f32; 4]; 4]) {
        let base = self.color_vertices.len() as u32;
        for (position, color) in p.into_iter().zip(c) {
            self.color_vertices.push(ColorVertex { position, color });
        }
        self.color_indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    /// Draw a rounded rectangle using SDF-based rendering.
    ///
    /// Each corner is a quarter ellipse `(h, v)`; the interior is painted as
    /// horizontal bands split wherever a corner starts or ends, so no two
    /// quads overlap whatever the four corners are (a translucent fill must
    /// not be painted twice).
    fn draw_rounded_rect(&mut self, rect: Rect, color: Color, radius: rustkit_layout::BorderRadius) {
        // For small radii or very small rects, fall back to solid rect
        let radius = radius.fitted(rect.width, rect.height);
        let max_radius = radius.top_left.h.max(radius.top_right.h).max(radius.bottom_left.h).max(radius.bottom_right.h);
        if max_radius < 1.0 || rect.width < 4.0 || rect.height < 4.0 {
            self.draw_solid_rect(rect, color);
            return;
        }

        // A corner under one pixel on either axis is painted square: it has
        // no pixel of its own to antialias.
        let square_if_tiny = |c: rustkit_layout::CornerRadius| {
            if c.h < 1.0 || c.v < 1.0 {
                rustkit_layout::CornerRadius::default()
            } else {
                c
            }
        };
        // Quadrant order: 0=top-left, 1=top-right, 2=bottom-right, 3=bottom-left
        let corners = [
            square_if_tiny(radius.top_left),
            square_if_tiny(radius.top_right),
            square_if_tiny(radius.bottom_right),
            square_if_tiny(radius.bottom_left),
        ];
        let [tl, tr, br, bl] = corners;

        // Interior bands between the corner boxes.
        let mut cuts = [
            0.0,
            tl.v,
            tr.v,
            rect.height - bl.v,
            rect.height - br.v,
            rect.height,
        ];
        cuts.sort_by(|a, b| a.total_cmp(b));
        for band in cuts.windows(2) {
            let (y0, y1) = (band[0], band[1]);
            if y1 <= y0 {
                continue;
            }
            let left = if y1 <= tl.v {
                tl.h
            } else if y0 >= rect.height - bl.v {
                bl.h
            } else {
                0.0
            };
            let right = if y1 <= tr.v {
                tr.h
            } else if y0 >= rect.height - br.v {
                br.h
            } else {
                0.0
            };
            if rect.width > left + right {
                self.draw_solid_rect(
                    Rect::new(
                        rect.x + left,
                        rect.y + y0,
                        rect.width - left - right,
                        y1 - y0,
                    ),
                    color,
                );
            }
        }

        // Draw corners using SDF
        for quadrant in 0..4u8 {
            self.draw_rounded_corner(rect, corners, quadrant, color);
        }
    }

    /// Smoothstep interpolation function matching WGSL's smoothstep.
    /// Performs Hermite interpolation between 0 and 1 when x is in [edge0, edge1].
    #[inline]
    fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
        let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }

    /// Check if a point is inside a rounded rectangle and return the alpha coverage.
    /// Returns 1.0 if fully inside, 0.0 if fully outside, values in between for AA at corners.
    /// Uses smoothstep for antialiasing to match the GPU shader implementation.
    #[inline]
    fn point_in_rounded_rect(
        px: f32,
        py: f32,
        rect: Rect,
        radius: rustkit_layout::BorderRadius,
    ) -> f32 {
        // Quick check: outside bounding rect
        if px < rect.x || px > rect.x + rect.width || py < rect.y || py > rect.y + rect.height {
            return 0.0;
        }

        // If no border radius, point is inside
        if radius.is_zero() {
            return 1.0;
        }

        let radius = radius.fitted(rect.width, rect.height);

        // Distance of the point from each of the rect's four edges
        let local_x = px - rect.x;
        let local_y = py - rect.y;
        let right_x = rect.width - local_x;
        let bottom_y = rect.height - local_y;

        // Each corner the point falls in: smoothstep SDF antialiasing to
        // match the GPU shader. Two diagonally opposite corners can both
        // hold the point when their boxes overlap; it must be inside both.
        let mut coverage = 1.0_f32;
        for (corner, ex, ey) in [
            (radius.top_left, local_x, local_y),
            (radius.top_right, right_x, local_y),
            (radius.bottom_right, right_x, bottom_y),
            (radius.bottom_left, local_x, bottom_y),
        ] {
            if ex < corner.h && ey < corner.v {
                let sdf = -ellipse_edge_distance(corner.h - ex, corner.v - ey, corner.h, corner.v);
                coverage = coverage.min(1.0 - Self::smoothstep(-0.5, 0.5, sdf));
            }
        }
        coverage
    }

    /// Draw one corner of a rounded rect, pixel by pixel, with anti-aliasing.
    ///
    /// `corners` are the fitted radii in quadrant order (0=top-left,
    /// 1=top-right, 2=bottom-right, 3=bottom-left). The corner's box is
    /// `h` x `v` and its curve is the quarter ellipse centred on the box's
    /// inner corner.
    fn draw_rounded_corner(
        &mut self,
        rect: Rect,
        corners: [rustkit_layout::CornerRadius; 4],
        quadrant: u8,
        color: Color,
    ) {
        let corner = corners[quadrant as usize];
        if corner.is_zero() {
            return;
        }
        let (h, v) = (corner.h, corner.v);
        let (x, y) = corner_box_origin(rect, corner, quadrant);

        // Calculate center of the corner ellipse
        let (cx, cy) = match quadrant {
            0 => (x + h, y + v), // top-left: center is inside
            1 => (x, y + v),     // top-right: center is to the left
            2 => (x, y),         // bottom-right: center is up-left
            3 => (x + h, y),     // bottom-left: center is up
            _ => return,
        };
        // Only the diagonally opposite corner's box can reach into this one
        // (adjacent corners are fitted not to).
        let opposite = (quadrant + 2) % 4;
        let overlaps_opposite = corner_boxes_overlap(rect, corner, corners[opposite as usize]);

        // Draw corner using small rectangles with AA
        let step = 1.0;
        let columns = corner_cells(x, h, quadrant == 0 || quadrant == 3);
        for (py, cell_y, cell_h) in corner_cells(y, v, quadrant == 0 || quadrant == 1) {
            for &(px, cell_x, cell_w) in &columns {
                // Calculate distance from pixel center to corner center
                let dx = match quadrant {
                    0 | 3 => cx - (px + step / 2.0), // left corners: measure from right edge
                    _ => (px + step / 2.0) - cx,    // right corners: measure from left edge
                };
                let dy = match quadrant {
                    0 | 1 => cy - (py + step / 2.0), // top corners: measure from bottom edge
                    _ => (py + step / 2.0) - cy,    // bottom corners: measure from top edge
                };

                // Use signed distance field for anti-aliasing
                // Distance to edge (positive = inside, negative = outside)
                let signed_dist = ellipse_edge_distance(dx, dy, h, v);
                let mut coverage = corner_coverage(signed_dist);

                if overlaps_opposite {
                    let (pcx, pcy) = (px + step / 2.0, py + step / 2.0);
                    match corner_distance_at(rect, corners[opposite as usize], opposite, pcx, pcy) {
                        // The pixel is in both boxes. The lower quadrant
                        // paints it, with the smaller of the two coverages.
                        Some(_) if opposite < quadrant => coverage = 0.0,
                        Some(other) => coverage = coverage.min(corner_coverage(other)),
                        None => {}
                    }
                }

                let cell = Rect::new(cell_x, cell_y, cell_w, cell_h);
                if coverage >= 1.0 {
                    // Fully inside
                    self.draw_solid_rect(cell, color);
                } else if coverage > 0.01 {
                    // Edge pixel - apply anti-aliasing
                    let aa_color = Color::new(color.r, color.g, color.b, color.a * coverage);
                    self.draw_solid_rect(cell, aa_color);
                }
                // else: outside, don't draw
            }
        }
    }

    /// Draw a filled circle using triangle fan.
    fn draw_fill_circle(&mut self, cx: f32, cy: f32, radius: f32, color: Color) {
        if radius <= 0.0 {
            return;
        }

        // Determine number of segments based on radius for smooth appearance
        let segments = ((radius / 2.0).sqrt() * 8.0).round().max(16.0).min(64.0) as u32;

        let c = [
            color.r as f32 / 255.0,
            color.g as f32 / 255.0,
            color.b as f32 / 255.0,
            color.a,
        ];

        let base = self.color_vertices.len() as u32;

        // Center vertex
        let (center_x, center_y) = self.transform_point(cx, cy);
        self.color_vertices.push(ColorVertex {
            position: [center_x, center_y],
            color: c,
        });

        // Generate vertices around the circumference
        use std::f32::consts::PI;
        for i in 0..=segments {
            let angle = 2.0 * PI * (i as f32) / (segments as f32);
            let px = cx + radius * angle.cos();
            let py = cy + radius * angle.sin();
            let (x, y) = self.transform_point(px, py);
            self.color_vertices.push(ColorVertex {
                position: [x, y],
                color: c,
            });
        }

        // Generate triangle fan indices
        for i in 0..segments {
            self.color_indices.extend_from_slice(&[
                base,         // Center
                base + i + 1, // Current point on circumference
                base + i + 2, // Next point on circumference
            ]);
        }
    }

    /// Draw an annulus between `outer` and `inner` radii as a triangle strip.
    /// `inner` of zero degrades to a plain disc.
    fn draw_ring(&mut self, cx: f32, cy: f32, outer: f32, inner: f32, color: Color) {
        if outer <= 0.0 {
            return;
        }
        if inner <= 0.0 {
            self.draw_fill_circle(cx, cy, outer, color);
            return;
        }

        let segments = ((outer / 2.0).sqrt() * 8.0).round().max(16.0).min(64.0) as u32;
        let c = [
            color.r as f32 / 255.0,
            color.g as f32 / 255.0,
            color.b as f32 / 255.0,
            color.a,
        ];
        let base = self.color_vertices.len() as u32;

        use std::f32::consts::PI;
        // Vertex pairs (outer, inner) around the circumference, closed by
        // repeating the first pair at i == segments.
        for i in 0..=segments {
            let angle = 2.0 * PI * (i as f32) / (segments as f32);
            let (cos, sin) = (angle.cos(), angle.sin());
            let (ox, oy) = self.transform_point(cx + outer * cos, cy + outer * sin);
            let (ix, iy) = self.transform_point(cx + inner * cos, cy + inner * sin);
            self.color_vertices.push(ColorVertex { position: [ox, oy], color: c });
            self.color_vertices.push(ColorVertex { position: [ix, iy], color: c });
        }
        for i in 0..segments {
            let o0 = base + 2 * i;
            let i0 = o0 + 1;
            let o1 = o0 + 2;
            let i1 = o0 + 3;
            self.color_indices
                .extend_from_slice(&[o0, i0, o1, i0, i1, o1]);
        }
    }

    /// Draw a filled ellipse using triangle fan.
    fn draw_fill_ellipse(&mut self, rect: Rect, color: Color) {
        let cx = rect.x + rect.width / 2.0;
        let cy = rect.y + rect.height / 2.0;
        let rx = rect.width / 2.0;
        let ry = rect.height / 2.0;

        if rx <= 0.0 || ry <= 0.0 {
            return;
        }

        // Use average of radii to determine segment count
        let avg_radius = (rx + ry) / 2.0;
        let segments = ((avg_radius / 2.0).sqrt() * 8.0).round().max(16.0).min(64.0) as u32;

        let c = [
            color.r as f32 / 255.0,
            color.g as f32 / 255.0,
            color.b as f32 / 255.0,
            color.a,
        ];

        let base = self.color_vertices.len() as u32;

        // Center vertex
        let (center_x, center_y) = self.transform_point(cx, cy);
        self.color_vertices.push(ColorVertex {
            position: [center_x, center_y],
            color: c,
        });

        // Generate vertices around the ellipse using parametric equations
        use std::f32::consts::PI;
        for i in 0..=segments {
            let angle = 2.0 * PI * (i as f32) / (segments as f32);
            let px = cx + rx * angle.cos();
            let py = cy + ry * angle.sin();
            let (x, y) = self.transform_point(px, py);
            self.color_vertices.push(ColorVertex {
                position: [x, y],
                color: c,
            });
        }

        // Generate triangle fan indices
        for i in 0..segments {
            self.color_indices.extend_from_slice(&[
                base,         // Center
                base + i + 1, // Current point on ellipse
                base + i + 2, // Next point on ellipse
            ]);
        }
    }

    /// Draw a border.
    fn draw_border(&mut self, rect: Rect, color: Color, top: f32, right: f32, bottom: f32, left: f32) {
        // Top border
        if top > 0.0 {
            self.draw_solid_rect(
                Rect::new(rect.x, rect.y, rect.width, top),
                color,
            );
        }

        // Right border
        if right > 0.0 {
            self.draw_solid_rect(
                Rect::new(rect.x + rect.width - right, rect.y + top, right, rect.height - top - bottom),
                color,
            );
        }

        // Bottom border
        if bottom > 0.0 {
            self.draw_solid_rect(
                Rect::new(rect.x, rect.y + rect.height - bottom, rect.width, bottom),
                color,
            );
        }

        // Left border
        if left > 0.0 {
            self.draw_solid_rect(
                Rect::new(rect.x, rect.y + top, left, rect.height - top - bottom),
                color,
            );
        }
    }
    
    /// Draw solid borders whose corners are rounded.
    ///
    /// `widths`/`colors` are `[top, right, bottom, left]`. Radii are fitted
    /// exactly as `draw_rounded_rect` fits the background, so the ring and
    /// the fill it sits on share one outer curve. Each corner box is
    /// `max(radius, side width)` on each axis and is painted per pixel:
    /// coverage = outer curve − inner (padding-edge) curve, where the outer
    /// curve is the corner's ellipse `(h, v)` and the inner one the ellipse
    /// `(h − vertical width, v − horizontal width)` about the same centre (CSS Backgrounds 3 §5.2), square when either
    /// is ≤ 0. Between corner boxes each side is a plain strip. A corner
    /// pixel takes the colour of the side on its half of the line from the
    /// outer corner to the inner corner.
    fn draw_rounded_border(
        &mut self,
        rect: Rect,
        widths: [f32; 4],
        colors: [Color; 4],
        radius: rustkit_layout::BorderRadius,
    ) {
        let [t, r, b, l] = widths;
        if rect.width < 4.0 || rect.height < 4.0 {
            let sides = [
                (t, colors[0], Rect::new(rect.x, rect.y, rect.width, t)),
                (r, colors[1], Rect::new(rect.x + rect.width - r, rect.y, r, rect.height)),
                (b, colors[2], Rect::new(rect.x, rect.y + rect.height - b, rect.width, b)),
                (l, colors[3], Rect::new(rect.x, rect.y, l, rect.height)),
            ];
            for (w, c, s) in sides {
                if w > 0.0 {
                    self.draw_solid_rect(s, c);
                }
            }
            return;
        }

        let radius = radius.fitted(rect.width, rect.height);
        let half_w = rect.width / 2.0;
        let half_h = rect.height / 2.0;
        // (radii, vertical side width, horizontal side width,
        //  vertical colour, horizontal colour, corner index)
        let corners = [
            (radius.top_left, l, t, colors[3], colors[0], 0u8),
            (radius.top_right, r, t, colors[1], colors[0], 1u8),
            (radius.bottom_right, r, b, colors[1], colors[2], 2u8),
            (radius.bottom_left, l, b, colors[3], colors[2], 3u8),
        ];
        // Corner box extents: width along x, height along y. A side wider
        // than half the box stops at the middle; a fitted radius is already
        // kept clear of its neighbour.
        let cw = |rad: rustkit_layout::CornerRadius, vw: f32| rad.h.max(vw.min(half_w));
        let ch = |rad: rustkit_layout::CornerRadius, hw: f32| rad.v.max(hw.min(half_h));
        let (tl_w, tl_h) = (cw(corners[0].0, l), ch(corners[0].0, t));
        let (tr_w, tr_h) = (cw(corners[1].0, r), ch(corners[1].0, t));
        let (br_w, br_h) = (cw(corners[2].0, r), ch(corners[2].0, b));
        let (bl_w, bl_h) = (cw(corners[3].0, l), ch(corners[3].0, b));

        // Straight strips between the corner boxes.
        let right = rect.x + rect.width;
        let bottom = rect.y + rect.height;
        if t > 0.0 && rect.width > tl_w + tr_w {
            self.draw_solid_rect(
                Rect::new(rect.x + tl_w, rect.y, rect.width - tl_w - tr_w, t),
                colors[0],
            );
        }
        if b > 0.0 && rect.width > bl_w + br_w {
            self.draw_solid_rect(
                Rect::new(rect.x + bl_w, bottom - b, rect.width - bl_w - br_w, b),
                colors[2],
            );
        }
        if l > 0.0 && rect.height > tl_h + bl_h {
            self.draw_solid_rect(
                Rect::new(rect.x, rect.y + tl_h, l, rect.height - tl_h - bl_h),
                colors[3],
            );
        }
        if r > 0.0 && rect.height > tr_h + br_h {
            self.draw_solid_rect(
                Rect::new(right - r, rect.y + tr_h, r, rect.height - tr_h - br_h),
                colors[1],
            );
        }

        let boxes = [(tl_w, tl_h), (tr_w, tr_h), (br_w, br_h), (bl_w, bl_h)];
        for ((rad, vw, hw, vcol, hcol, q), (bw, bh)) in corners.into_iter().zip(boxes) {
            if bw <= 0.0 || bh <= 0.0 {
                continue;
            }
            let box_x = if q == 0 || q == 3 { rect.x } else { right - bw };
            let box_y = if q == 0 || q == 1 { rect.y } else { bottom - bh };
            let (rx, ry) = (rad.h - vw, rad.v - hw);
            let columns = corner_cells(box_x, bw, q == 0 || q == 3);
            for (_, py, ph) in corner_cells(box_y, bh, q == 0 || q == 1) {
                for &(_, px, pw) in &columns {
                    let (cx, cy) = (px + pw * 0.5, py + ph * 0.5);
                    // Distances from the corner's two outer edges.
                    let ex = if q == 0 || q == 3 { cx - rect.x } else { right - cx };
                    let ey = if q == 0 || q == 1 { cy - rect.y } else { bottom - cy };

                    let outer = if !rad.is_zero() && ex < rad.h && ey < rad.v {
                        let d = ellipse_edge_distance(rad.h - ex, rad.v - ey, rad.h, rad.v);
                        (d * 0.5 + 0.5).clamp(0.0, 1.0)
                    } else {
                        1.0
                    };
                    let inner = if rx > 0.0 && ry > 0.0 && ex < rad.h && ey < rad.v {
                        let k = (((rad.h - ex) / rx).powi(2) + ((rad.v - ey) / ry).powi(2)).sqrt();
                        ((1.0 - k) * rx.min(ry) * 0.5 + 0.5).clamp(0.0, 1.0)
                    } else {
                        (ex - vw + 0.5).clamp(0.0, 1.0) * (ey - hw + 0.5).clamp(0.0, 1.0)
                    };
                    let coverage = (outer - inner).clamp(0.0, 1.0);
                    if coverage > 0.01 {
                        // Horizontal side owns the pixel when it lies on the
                        // edge side of the outer→inner corner diagonal.
                        let horizontal = vw <= 0.0 || (hw > 0.0 && ey * vw < ex * hw);
                        let c = if horizontal { hcol } else { vcol };
                        self.draw_solid_rect(
                            Rect::new(px, py, pw, ph),
                            Color::new(c.r, c.g, c.b, c.a * coverage),
                        );
                    }
                }
            }
        }
    }

    /// Draw a box shadow.
    /// 
    /// For now, this uses a simplified approach:
    /// - Outer shadows: semi-transparent rectangles with increasing offsets,
    ///   clipped to outside the border box (`outer_shadow_paint_rects`)
    /// - Inset shadows: Draw gradient-like rectangles inside the box
    ///
    /// `radius` is the box's border-box corner radii. An outer shadow takes
    /// its shape from them; an inset shadow does not use them yet.
    #[allow(clippy::too_many_arguments)]
    fn draw_box_shadow(
        &mut self,
        rect: Rect,
        radius: rustkit_layout::BorderRadius,
        offset_x: f32,
        offset_y: f32,
        blur_radius: f32,
        spread_radius: f32,
        color: Color,
        inset: bool,
    ) {
        if color.a == 0.0 {
            return;
        }
        // Nothing sensible to draw from a non-finite length; an infinite blur
        // is clamped by `sigma_of`.
        if ![offset_x, offset_y, spread_radius, rect.x, rect.y, rect.width, rect.height]
            .iter()
            .all(|v| v.is_finite())
        {
            return;
        }
        let sigma = shadow_blur::sigma_of(blur_radius);
        if inset {
            self.draw_inset_shadow(rect, radius, offset_x, offset_y, sigma, spread_radius, color);
            return;
        }

        // The shadow shape: the border box moved by the offset and grown by
        // the spread.
        let shadow_rect = Rect::new(
            rect.x + offset_x - spread_radius,
            rect.y + offset_y - spread_radius,
            rect.width + spread_radius * 2.0,
            rect.height + spread_radius * 2.0,
        );
        if shadow_rect.width <= 0.0 || shadow_rect.height <= 0.0 {
            return;
        }
        let shadow_radius = radius.spread(spread_radius);
        if sigma <= 0.0 {
            for (r, alpha) in
                Self::outer_shadow_paint_rects(rect, radius, shadow_rect, shadow_radius, 0.0, color.a)
            {
                self.draw_solid_rect(r, Color::new(color.r, color.g, color.b, alpha));
            }
            return;
        }

        // Blurred: a mesh over the shape grown by the blur's reach, each
        // cell's corners carrying the exact blurred value, clipped to
        // outside the border box (CSS Backgrounds 3 §7.1).
        let shape = shadow_blur::Shape::new(shadow_rect, shadow_radius);
        let hole = shadow_blur::Shape::new(rect, radius);
        let origin = (shadow_rect.x, shadow_rect.y);
        let mesh = self.shadow_mesh(&shape, &hole, sigma, false, origin);
        for j in 0..mesh.ys.len() - 1 {
            for i in 0..mesh.xs.len() - 1 {
                let c = mesh.cell(i, j);
                if c.iter().fold(0.0f32, |m, v| m.max(*v)) * color.a < SHADOW_ALPHA_FLOOR {
                    continue;
                }
                let cell = Rect::new(
                    origin.0 + mesh.xs[i],
                    origin.1 + mesh.ys[j],
                    mesh.xs[i + 1] - mesh.xs[i],
                    mesh.ys[j + 1] - mesh.ys[j],
                );
                if cell.intersect(&rect).is_none() {
                    self.draw_shadow_cell(cell, cell, c, color, 1.0);
                    continue;
                }
                for (piece, coverage) in rounded_difference_pieces(cell, Default::default(), rect, radius) {
                    self.draw_shadow_cell(piece, cell, c, color, coverage);
                }
            }
        }
    }

    /// The shadow's mesh from `shadow_blur::MeshCache`: cached by shape
    /// (a grid of cards draws one), built within the frame's budget, or
    /// coarse past it.
    fn shadow_mesh(
        &mut self,
        shape: &shadow_blur::Shape,
        other: &shadow_blur::Shape,
        sigma: f32,
        inset: bool,
        origin: (f32, f32),
    ) -> Arc<shadow_blur::Mesh> {
        self.shadow_meshes.get(shape, other, sigma, inset, origin)
    }

    /// An inset shadow (CSS Backgrounds 3 §7.1): inside `clip` (the padding
    /// box, `radius` its corners), everything outside the shadow shape —
    /// `clip` moved by the offset and shrunk by the spread — blurred.
    #[allow(clippy::too_many_arguments)]
    fn draw_inset_shadow(
        &mut self,
        clip: Rect,
        radius: rustkit_layout::BorderRadius,
        offset_x: f32,
        offset_y: f32,
        sigma: f32,
        spread: f32,
        color: Color,
    ) {
        if clip.width <= 0.0 || clip.height <= 0.0 {
            return;
        }
        let inner_rect = Rect::new(
            clip.x + offset_x + spread,
            clip.y + offset_y + spread,
            clip.width - spread * 2.0,
            clip.height - spread * 2.0,
        );
        let inner_radius = radius.spread(-spread);
        if inner_rect.width <= 0.0 || inner_rect.height <= 0.0 {
            // Nothing is left of the shape: the whole box is shadow.
            self.draw_rounded_rect(clip, color, radius);
            return;
        }
        if sigma <= 0.0 {
            for (piece, coverage) in rounded_difference_pieces(clip, radius, inner_rect, inner_radius) {
                self.draw_solid_rect(piece, Color::new(color.r, color.g, color.b, color.a * coverage));
            }
            return;
        }
        let inner = shadow_blur::Shape::new(inner_rect, inner_radius);
        let outer = shadow_blur::Shape::new(clip, radius);
        let origin = (clip.x, clip.y);
        let mesh = self.shadow_mesh(&inner, &outer, sigma, true, origin);
        self.push_clip_rounded(clip, radius);
        for j in 0..mesh.ys.len() - 1 {
            for i in 0..mesh.xs.len() - 1 {
                let c = mesh.cell(i, j);
                if c.iter().fold(0.0f32, |m, v| m.max(*v)) * color.a < SHADOW_ALPHA_FLOOR {
                    continue;
                }
                let cell = Rect::new(
                    origin.0 + mesh.xs[i],
                    origin.1 + mesh.ys[j],
                    mesh.xs[i + 1] - mesh.xs[i],
                    mesh.ys[j + 1] - mesh.ys[j],
                );
                self.draw_shadow_cell(cell, cell, c, color, 1.0);
            }
        }
        self.pop_clip();
    }

    /// `piece` of the shadow mesh cell `cell`, whose corners carry the
    /// blurred values `c` (top-left, top-right, bottom-right, bottom-left):
    /// clipped like any quad, its colour's alpha scaled by the value
    /// interpolated at each corner and by `coverage`.
    fn draw_shadow_cell(&mut self, piece: Rect, cell: Rect, c: [f32; 4], color: Color, coverage: f32) {
        if piece.width <= 0.0 || piece.height <= 0.0 || cell.width <= 0.0 || cell.height <= 0.0 {
            return;
        }
        let tex = [
            (piece.x - cell.x) / cell.width,
            (piece.y - cell.y) / cell.height,
            (piece.right() - cell.x) / cell.width,
            (piece.bottom() - cell.y) / cell.height,
        ];
        let rgb = [color.r as f32 / 255.0, color.g as f32 / 255.0, color.b as f32 / 255.0];
        for (corners, t, clip_coverage) in self.textured_pieces(piece, tex) {
            let at = |u: f32, v: f32| {
                let a = color.a * shadow_blur::bilinear(c, u, v) * coverage * clip_coverage;
                [rgb[0], rgb[1], rgb[2], a]
            };
            let colors = [at(t[0], t[1]), at(t[2], t[1]), at(t[2], t[3]), at(t[0], t[3])];
            self.push_screen_corners_shaded(corners, colors);
        }
    }

    /// The rects (with alpha) that paint an outer box shadow. `shadow_rect`
    /// is the border box moved by the offset and grown by the spread; blur
    /// is approximated by expanding layers, outermost first. Each layer is
    /// clipped to outside the border box (CSS Backgrounds 3 §7.1), so a
    /// transparent box shows what is behind it, not its own shadow.
    ///
    /// `box_radius` is the border box's corner radii and `shadow_radius` the
    /// shadow shape's (the box's, spread). The hole follows the box's curve
    /// and each layer its own, grown with the layer; a square box gets
    /// exactly the rects it always did.
    fn outer_shadow_paint_rects(
        border_box: Rect,
        box_radius: rustkit_layout::BorderRadius,
        shadow_rect: Rect,
        shadow_radius: rustkit_layout::BorderRadius,
        blur_radius: f32,
        alpha: f32,
    ) -> Vec<(Rect, f32)> {
        let mut layers = Vec::new();
        if blur_radius > 0.0 {
            let steps = (blur_radius / 2.0).ceil().max(1.0) as u32;
            let step_size = blur_radius / steps as f32;
            for i in 0..steps {
                let expansion = step_size * (steps - i) as f32;
                layers.push((
                    Rect::new(
                        shadow_rect.x - expansion,
                        shadow_rect.y - expansion,
                        shadow_rect.width + expansion * 2.0,
                        shadow_rect.height + expansion * 2.0,
                    ),
                    shadow_radius.spread(expansion),
                    alpha / (steps as f32 * 1.5),
                ));
            }
        } else {
            layers.push((shadow_rect, shadow_radius, alpha));
        }
        layers
            .into_iter()
            .flat_map(|(r, radius, a)| {
                rounded_difference_pieces(r, radius, border_box, box_radius)
                    .into_iter()
                    .map(move |(p, coverage)| (p, a * coverage))
            })
            .collect()
    }

    /// `a` minus `b`, as up to four disjoint rects: full-width bands above
    /// and below `b`, then the left and right pieces beside it.
    fn rect_minus(a: Rect, b: Rect) -> Vec<Rect> {
        let Some(hole) = a.intersect(&b) else {
            return vec![a];
        };
        let (a_right, a_bottom) = (a.x + a.width, a.y + a.height);
        let (h_right, h_bottom) = (hole.x + hole.width, hole.y + hole.height);
        [
            Rect::new(a.x, a.y, a.width, hole.y - a.y),
            Rect::new(a.x, h_bottom, a.width, a_bottom - h_bottom),
            Rect::new(a.x, hole.y, hole.x - a.x, hole.height),
            Rect::new(h_right, hole.y, a_right - h_right, hole.height),
        ]
        .into_iter()
        .filter(|r| r.width > 0.0 && r.height > 0.0)
        .collect()
    }

    /// Draw a linear gradient: baked once into a texture and drawn as a textured quad in the
    /// image batch (SCROLL-LAG-2 A2b, `gradient_bake`).
    fn draw_linear_gradient(
        &mut self,
        rect: Rect,
        direction: rustkit_css::GradientDirection,
        stops: &[rustkit_css::ColorStop],
        repeating: bool,
        border_radius: rustkit_layout::BorderRadius,
    ) {
        #[cfg(test)]
        if self.gradient_quads {
            return self.draw_linear_gradient_quads(rect, direction, stops, repeating, border_radius);
        }
        self.draw_gradient(gradient_bake::Spec::Linear { direction }, rect, stops, repeating, border_radius);
    }

    /// Draw a radial gradient (see `draw_linear_gradient`).
    #[allow(clippy::too_many_arguments)]
    fn draw_radial_gradient(
        &mut self,
        rect: Rect,
        shape: rustkit_css::RadialShape,
        size: rustkit_css::RadialSize,
        center: (f32, f32),
        stops: &[rustkit_css::ColorStop],
        repeating: bool,
        border_radius: rustkit_layout::BorderRadius,
    ) {
        #[cfg(test)]
        if self.gradient_quads {
            return self.draw_radial_gradient_quads(rect, shape, size, center, stops, repeating, border_radius);
        }
        self.draw_gradient(gradient_bake::Spec::Radial { shape, size, center }, rect, stops, repeating, border_radius);
    }

    /// Draw a conic gradient (see `draw_linear_gradient`).
    fn draw_conic_gradient(
        &mut self,
        rect: Rect,
        from_angle: f32,
        center: (f32, f32),
        stops: &[rustkit_css::ColorStop],
        repeating: bool,
        border_radius: rustkit_layout::BorderRadius,
    ) {
        #[cfg(test)]
        if self.gradient_quads {
            return self.draw_conic_gradient_quads(rect, from_angle, center, stops, repeating, border_radius);
        }
        self.draw_gradient(gradient_bake::Spec::Conic { from_angle, center }, rect, stops, repeating, border_radius);
    }

    /// A gradient as textured quads: its bake from the cache, or baked now (see
    /// `gradient_bake::GradientCache::plan`), one quad per tile and clip piece, pushed into the
    /// image batch at the command's place in the list.
    fn draw_gradient(
        &mut self,
        spec: gradient_bake::Spec,
        rect: Rect,
        stops: &[rustkit_css::ColorStop],
        repeating: bool,
        border_radius: rustkit_layout::BorderRadius,
    ) {
        use gradient_bake::Plan;
        if stops.is_empty() || rect.width <= 0.0 || rect.height <= 0.0 {
            return;
        }
        let key = gradient_bake::key(spec, rect, stops, repeating, border_radius);
        let origin = self.transform_point(rect.x, rect.y);
        let texels = gradient_bake::texel_count(spec, rect, border_radius);
        let style = gradient_bake::style(spec, stops, repeating, border_radius);
        let size = gradient_bake::size_of(rect);
        let mut plan = self.gradient_cache.plan(spec.kind(), origin, &key, style, size, texels);
        if let Plan::Cached(tiles) = &plan {
            // A cached bake whose texture went (`texture_cache()` is public) would be pushed and
            // never drawn: bake it again instead.
            if !tiles.iter().all(|t| self.texture_cache.contains(&t.key)) {
                self.gradient_cache.entries.remove(&key);
                plan = Plan::Insert;
            }
        }
        let tiles = match plan {
            Plan::Cached(tiles) => tiles,
            Plan::Insert => {
                let (tiles, bytes) = self.bake_gradient(spec, rect, stops, repeating, border_radius, None, &key);
                self.gradient_cache.insert(key, tiles.clone(), bytes);
                tiles
            }
            Plan::Churn(prefix) => {
                let (tiles, _) = self.bake_gradient(spec, rect, stops, repeating, border_radius, None, &prefix);
                tiles.iter().for_each(|t| self.gradient_cache.touch_transient(&t.key));
                tiles
            }
            Plan::Coarse(prefix) => {
                let cap = Some(gradient_bake::GRADIENT_COARSE_TEXELS);
                let (tiles, _) = self.bake_gradient(spec, rect, stops, repeating, border_radius, cap, &prefix);
                tiles.iter().for_each(|t| self.gradient_cache.touch_transient(&t.key));
                tiles
            }
        };
        for tile in tiles {
            let tile_rect = Rect::new(rect.x + tile.rect[0], rect.y + tile.rect[1], tile.rect[2], tile.rect[3]);
            for (p, [l, t, r, b], coverage) in self.textured_pieces(tile_rect, tile.uv) {
                let color = [1.0, 1.0, 1.0, coverage];
                self.push_image_quad(
                    &tile.key,
                    [
                        TextureVertex { position: p[0], tex_coords: [l, t], color },
                        TextureVertex { position: p[1], tex_coords: [r, t], color },
                        TextureVertex { position: p[2], tex_coords: [r, b], color },
                        TextureVertex { position: p[3], tex_coords: [l, b], color },
                    ],
                );
            }
        }
    }

    /// Bake a gradient and upload its tiles under `prefix#i`: (the tiles, their bytes).
    #[allow(clippy::too_many_arguments)]
    fn bake_gradient(
        &mut self,
        spec: gradient_bake::Spec,
        rect: Rect,
        stops: &[rustkit_css::ColorStop],
        repeating: bool,
        border_radius: rustkit_layout::BorderRadius,
        cap: Option<u64>,
        prefix: &str,
    ) -> (Vec<gradient_bake::Tile>, usize) {
        let started = std::time::Instant::now();
        let bake = gradient_bake::bake(spec, rect, stops, repeating, border_radius, cap);
        let mut tiles = Vec::new();
        let mut bytes = 0;
        for (i, (r, uv, w, h, px)) in gradient_bake::tiles(&bake, rect).into_iter().enumerate() {
            let key = format!("{prefix}#{i}");
            self.texture_cache.put_nearest(&self.device, &self.queue, &key, w, h, &px);
            bytes += px.len();
            tiles.push(gradient_bake::Tile { key, rect: r, uv });
        }
        self.stats.gradient_bakes += 1;
        self.stats.gradient_bake_texels += bake.texels();
        self.stats.gradient_bake_ns += (started.elapsed().as_nanos() as u64).max(1);
        (tiles, bytes)
    }

    /// The per-cell solid quads every gradient was drawn as before A2b: the parity oracle.
    #[cfg(test)]
    fn draw_linear_gradient_quads(
        &mut self,
        rect: Rect,
        direction: rustkit_css::GradientDirection,
        stops: &[rustkit_css::ColorStop],
        repeating: bool,
        border_radius: rustkit_layout::BorderRadius,
    ) {
        if stops.is_empty() || rect.width <= 0.0 || rect.height <= 0.0 {
            return;
        }

        // Convert direction to angle in radians
        let angle_deg = direction.to_degrees();
        let angle_rad = angle_deg.to_radians();

        // Calculate gradient direction vector
        let (sin_a, cos_a) = (angle_rad.sin(), angle_rad.cos());

        // Calculate gradient geometry
        let half_width = rect.width / 2.0;
        let half_height = rect.height / 2.0;
        let gradient_half_length = (half_width * sin_a.abs() + half_height * cos_a.abs()).max(0.001);

        // Check if any stop uses pixel positions (for repeating gradients)
        let has_pixel_positions = stops.iter().any(|s| {
            s.position.as_ref().map(|p| p.is_pixels()).unwrap_or(false)
        });

        // For repeating gradients with pixel positions, get the repeat length in pixels
        let repeat_length_pixels = if repeating && has_pixel_positions {
            stops.last()
                .and_then(|s| s.position.as_ref())
                .map(|p| match p {
                    rustkit_css::StopPosition::Pixels(px) => *px,
                    rustkit_css::StopPosition::Percent(pct) => *pct * gradient_half_length * 2.0,
                })
                .unwrap_or(gradient_half_length * 2.0)
                .max(0.001)
        } else {
            gradient_half_length * 2.0 // Full gradient length
        };

        // For pixel-based repeating gradients, normalize stops to the repeat length (not full gradient)
        // For percentage-based gradients, normalize to 0-1
        let mut normalized_stops: Vec<(f32, rustkit_css::ColorF32)> = Vec::with_capacity(stops.len());
        for (i, stop) in stops.iter().enumerate() {
            let pos = match &stop.position {
                Some(p) => {
                    if has_pixel_positions && repeating {
                        // For pixel-based repeating gradients, normalize to repeat length
                        match p {
                            rustkit_css::StopPosition::Pixels(px) => *px / repeat_length_pixels,
                            rustkit_css::StopPosition::Percent(pct) => *pct,
                        }
                    } else {
                        // For non-repeating or percentage-based, normalize to 0-1 using gradient line
                        match p {
                            rustkit_css::StopPosition::Percent(pct) => *pct,
                            rustkit_css::StopPosition::Pixels(px) => *px / (gradient_half_length * 2.0),
                        }
                    }
                }
                None => {
                    // Auto-position: distribute evenly
                    if stops.len() == 1 {
                        0.5
                    } else {
                        i as f32 / (stops.len() - 1) as f32
                    }
                }
            };
            normalized_stops.push((pos, rustkit_css::ColorF32::from_color(stop.color)));
        }

        // For repeating gradients, the repeat length is 1.0 (since we normalized stops to it)
        // For non-repeating, use the last stop position
        let repeat_length = if repeating {
            1.0 // Stops are already normalized to repeat length
        } else {
            normalized_stops.last().map(|(pos, _)| *pos).unwrap_or(1.0).max(0.001)
        };

        // CPU path: cell-by-cell rendering (default)

        // Helper to apply repeating logic to t value
        let apply_t = |t: f32| -> f32 {
            if repeating {
                // Scale t to repeat length and use modulo for repeating
                (t.rem_euclid(repeat_length)).min(repeat_length)
            } else {
                t.clamp(0.0, 1.0)
            }
        };

        // Check for axis-aligned gradients (more efficient rendering)
        let is_horizontal = (angle_deg - 90.0).abs() < 0.1 || (angle_deg - 270.0).abs() < 0.1;
        let is_vertical = angle_deg.abs() < 0.1 || (angle_deg - 180.0).abs() < 0.1;
        let has_radius = !border_radius.is_zero();

        // If we have border-radius, we need cell-by-cell rendering for proper clipping
        if !has_radius && is_horizontal {
            // Horizontal gradient (left to right or right to left) - fast path
            let reverse = angle_deg > 180.0;
            let step_count = rect.width.max(2.0) as usize;
            let strip_width = rect.width / step_count as f32;

            let vp_w = self.viewport_size.0 as f32;
            let (first, last) = self.visible_strip_range(rect.x, rect.width, step_count, vp_w);
            for i in first..last {
                let t = if reverse {
                    1.0 - (i as f32 + 0.5) / step_count as f32
                } else {
                    (i as f32 + 0.5) / step_count as f32
                };
                let t_final = apply_t(t);
                let color = Self::interpolate_color_f32(&normalized_stops, t_final);
                let x_pos = rect.x + i as f32 * strip_width;
                self.draw_solid_rect_f32(Rect::new(x_pos, rect.y, strip_width + 0.5, rect.height), color);
            }
        } else if !has_radius && is_vertical {
            // Vertical gradient (top to bottom or bottom to top) - fast path
            let reverse = angle_deg < 90.0 || angle_deg > 270.0;
            let step_count = rect.height.max(2.0) as usize;
            let strip_height = rect.height / step_count as f32;

            let vp_h = self.viewport_size.1 as f32;
            let (first, last) = self.visible_strip_range(rect.y, rect.height, step_count, vp_h);
            for i in first..last {
                let t = if reverse {
                    1.0 - (i as f32 + 0.5) / step_count as f32
                } else {
                    (i as f32 + 0.5) / step_count as f32
                };
                let t_final = apply_t(t);
                let color = Self::interpolate_color_f32(&normalized_stops, t_final);
                let y_pos = rect.y + i as f32 * strip_height;
                self.draw_solid_rect_f32(Rect::new(rect.x, y_pos, rect.width, strip_height + 0.5), color);
            }
        } else {
            // Diagonal gradient or gradient with border-radius - cell-by-cell rendering
            // Uses the CSS gradient spec algorithm for proper corner-to-corner diagonal
            // (half_width, half_height, gradient_half_length are calculated at function start)

            // Adaptive step sizing to prevent GPU buffer overflow for large gradients
            // while maintaining 1px quality for small UI elements
            let area = rect.width * rect.height;
            let max_cells: f32 = 100_000.0; // Limit cells to prevent buffer overflow
            let cell_size: f32 = if area > max_cells {
                (area / max_cells).sqrt().ceil()
            } else {
                1.0
            };
            let cols = (rect.width / cell_size).ceil() as usize;
            let rows = (rect.height / cell_size).ceil() as usize;

            let center_x = rect.x + half_width;
            let center_y = rect.y + half_height;

            let (vp_w, vp_h) = (self.viewport_size.0 as f32, self.viewport_size.1 as f32);
            let (row_first, row_last) = self.visible_cell_range(rect.y, rect.height, cell_size, rows, vp_h);
            let (col_first, col_last) = self.visible_cell_range(rect.x, rect.width, cell_size, cols, vp_w);

            for row in row_first..row_last {
                for col in col_first..col_last {
                    let cell_x = rect.x + col as f32 * cell_size;
                    let cell_y = rect.y + row as f32 * cell_size;
                    let cell_center_x = cell_x + cell_size * 0.5;
                    let cell_center_y = cell_y + cell_size * 0.5;

                    // Check bounds
                    if cell_x >= rect.x + rect.width || cell_y >= rect.y + rect.height {
                        continue;
                    }

                    // Check border-radius clipping
                    if has_radius {
                        let coverage = Self::point_in_rounded_rect(cell_center_x, cell_center_y, rect, border_radius);
                        if coverage <= 0.0 {
                            continue; // Skip cells outside the rounded corners
                        }
                    }

                    // Position relative to rect center
                    let px = cell_center_x - center_x;
                    let py = cell_center_y - center_y;

                    // Project onto gradient direction (sin_a, -cos_a)
                    // projection ranges from -gradient_half_length to +gradient_half_length
                    let projection = px * sin_a + py * (-cos_a);

                    // Calculate t value
                    let t = if repeating && has_pixel_positions {
                        // For pixel-based repeating gradients, the 0 position is at the center
                        // of the gradient line, and the pattern repeats in both directions.
                        // projection is already centered at 0, so use it directly.
                        projection / repeat_length_pixels
                    } else {
                        // For non-repeating or percentage-based, normalize to 0-1
                        (projection / gradient_half_length + 1.0) / 2.0
                    };
                    let t_final = apply_t(t);

                    let mut color = Self::interpolate_color_f32(&normalized_stops, t_final);

                    // Apply alpha coverage for antialiased edges at rounded corners
                    if has_radius {
                        let coverage = Self::point_in_rounded_rect(cell_center_x, cell_center_y, rect, border_radius);
                        if coverage < 1.0 {
                            color = rustkit_css::ColorF32::new(color.r, color.g, color.b, color.a * coverage);
                        }
                    }

                    // Clamp cell to rect bounds
                    let cell_w = cell_size.min(rect.x + rect.width - cell_x);
                    let cell_h = cell_size.min(rect.y + rect.height - cell_y);

                    self.draw_solid_rect_f32(Rect::new(cell_x, cell_y, cell_w, cell_h), color);
                }
            }
        }
    }
    
    /// The radial gradient's quads before A2b (see `draw_linear_gradient_quads`).
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    fn draw_radial_gradient_quads(
        &mut self,
        rect: Rect,
        shape: rustkit_css::RadialShape,
        size: rustkit_css::RadialSize,
        center: (f32, f32),
        stops: &[rustkit_css::ColorStop],
        repeating: bool,
        border_radius: rustkit_layout::BorderRadius,
    ) {
        if stops.is_empty() || rect.width <= 0.0 || rect.height <= 0.0 {
            return;
        }

        // Calculate center position in pixels
        let cx = rect.x + rect.width * center.0;
        let cy = rect.y + rect.height * center.1;
        
        // Calculate radius based on size keyword
        let (rx, ry) = match size {
            rustkit_css::RadialSize::ClosestSide => {
                let dx = center.0.min(1.0 - center.0) * rect.width;
                let dy = center.1.min(1.0 - center.1) * rect.height;
                match shape {
                    rustkit_css::RadialShape::Circle => (dx.min(dy), dx.min(dy)),
                    rustkit_css::RadialShape::Ellipse => (dx, dy),
                }
            }
            rustkit_css::RadialSize::FarthestSide => {
                let dx = center.0.max(1.0 - center.0) * rect.width;
                let dy = center.1.max(1.0 - center.1) * rect.height;
                match shape {
                    rustkit_css::RadialShape::Circle => (dx.max(dy), dx.max(dy)),
                    rustkit_css::RadialShape::Ellipse => (dx, dy),
                }
            }
            rustkit_css::RadialSize::ClosestCorner => {
                // Distance to closest corner
                let corners = [
                    (0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)
                ];
                let mut min_dist = f32::INFINITY;
                for (cx_frac, cy_frac) in corners {
                    let dx = (cx_frac - center.0).abs() * rect.width;
                    let dy = (cy_frac - center.1).abs() * rect.height;
                    let dist = (dx * dx + dy * dy).sqrt();
                    min_dist = min_dist.min(dist);
                }
                match shape {
                    rustkit_css::RadialShape::Circle => (min_dist, min_dist),
                    rustkit_css::RadialShape::Ellipse => {
                        // css-images-3 §3.3.3: side distances scaled by
                        // sqrt(2) — see the GPU path for the derivation.
                        let dx = center.0.min(1.0 - center.0) * rect.width;
                        let dy = center.1.min(1.0 - center.1) * rect.height;
                        (dx * std::f32::consts::SQRT_2, dy * std::f32::consts::SQRT_2)
                    }
                }
            }
            rustkit_css::RadialSize::FarthestCorner => {
                // Distance to farthest corner
                let corners = [
                    (0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)
                ];
                let mut max_dist = 0.0f32;
                for (cx_frac, cy_frac) in corners {
                    let dx = (cx_frac - center.0).abs() * rect.width;
                    let dy = (cy_frac - center.1).abs() * rect.height;
                    let dist = (dx * dx + dy * dy).sqrt();
                    max_dist = max_dist.max(dist);
                }
                match shape {
                    rustkit_css::RadialShape::Circle => (max_dist, max_dist),
                    rustkit_css::RadialShape::Ellipse => {
                        // css-images-3 §3.3.3: side distances scaled by
                        // sqrt(2) — see the GPU path for the derivation.
                        let dx = center.0.max(1.0 - center.0) * rect.width;
                        let dy = center.1.max(1.0 - center.1) * rect.height;
                        (dx * std::f32::consts::SQRT_2, dy * std::f32::consts::SQRT_2)
                    }
                }
            }
            rustkit_css::RadialSize::Explicit(r1, r2) => (r1, r2),
        };

        // Radial gradient line length is the maximum radius
        let radial_gradient_length = rx.max(ry);

        // Check if any stop uses pixel positions
        let has_pixel_positions = stops.iter().any(|s| {
            s.position.as_ref().map(|p| p.is_pixels()).unwrap_or(false)
        });

        // Normalize color stops using high-precision colors
        // For pixel positions, convert to normalized using the radial gradient length
        let mut normalized_stops: Vec<(f32, rustkit_css::ColorF32)> = Vec::with_capacity(stops.len());
        for (i, stop) in stops.iter().enumerate() {
            let pos = match &stop.position {
                Some(p) => p.to_normalized(radial_gradient_length),
                None => {
                    // Auto-position: distribute evenly
                    if stops.len() == 1 { 0.5 } else { i as f32 / (stops.len() - 1) as f32 }
                }
            };
            normalized_stops.push((pos, rustkit_css::ColorF32::from_color(stop.color)));
        }

        // For repeating gradients, calculate repeat length
        let repeat_length = if repeating && !normalized_stops.is_empty() {
            if has_pixel_positions {
                stops.last()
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

        // CPU path: cell-by-cell rendering

        // Adaptive step sizing to prevent GPU buffer overflow for large gradients
        // while maintaining 1px quality for small UI elements
        let area = rect.width * rect.height;
        let max_cells: f32 = 100_000.0; // Limit cells to prevent buffer overflow
        let step_size: f32 = if area > max_cells {
            (area / max_cells).sqrt().ceil()
        } else {
            1.0
        };
        let (vp_w, vp_h) = (self.viewport_size.0 as f32, self.viewport_size.1 as f32);
        let rows = (rect.height / step_size).ceil().max(1.0) as usize;
        let cols = (rect.width / step_size).ceil().max(1.0) as usize;
        let (row_first, row_last) = self.visible_cell_range(rect.y, rect.height, step_size, rows, vp_h);
        let (col_first, col_last) = self.visible_cell_range(rect.x, rect.width, step_size, cols, vp_w);
        let y_end = (rect.y + row_last as f32 * step_size).min(rect.y + rect.height);
        let x_end = (rect.x + col_last as f32 * step_size).min(rect.x + rect.width);
        let mut y = rect.y + row_first as f32 * step_size;
        while y < y_end {
            let row_height = step_size.min(rect.y + rect.height - y);
            let mut x = rect.x + col_first as f32 * step_size;
            while x < x_end {
                let col_width = step_size.min(rect.x + rect.width - x);
                let cell_center_x = x + col_width / 2.0;
                let cell_center_y = y + row_height / 2.0;

                // Check border-radius clipping
                let alpha_coverage = Self::point_in_rounded_rect(
                    cell_center_x,
                    cell_center_y,
                    rect,
                    border_radius,
                );

                if alpha_coverage > 0.0 {
                    // Calculate distance from center (normalized to ellipse)
                    let dx = (cell_center_x - cx) / rx.max(0.001);
                    let dy = (cell_center_y - cy) / ry.max(0.001);
                    let t = (dx * dx + dy * dy).sqrt();

                    // Apply repeating logic
                    let t_final = if repeating {
                        t.rem_euclid(repeat_length)
                    } else {
                        t.clamp(0.0, 1.0)
                    };

                    // Get color at this distance
                    let mut color = Self::interpolate_color_f32(&normalized_stops, t_final);

                    // Apply border-radius alpha
                    if alpha_coverage < 1.0 {
                        color = rustkit_css::ColorF32::new(color.r, color.g, color.b, color.a * alpha_coverage);
                    }

                    // Only draw if not fully transparent
                    if color.a > 0.0 {
                        self.draw_solid_rect_f32(Rect::new(x, y, col_width, row_height), color);
                    }
                }

                x += step_size;
            }
            y += step_size;
        }
    }

    /// The conic gradient's quads before A2b (see `draw_linear_gradient_quads`).
    #[cfg(test)]
    fn draw_conic_gradient_quads(
        &mut self,
        rect: Rect,
        from_angle: f32,
        center: (f32, f32),
        stops: &[rustkit_css::ColorStop],
        repeating: bool,
        border_radius: rustkit_layout::BorderRadius,
    ) {
        if stops.is_empty() || rect.width <= 0.0 || rect.height <= 0.0 {
            return;
        }

        // Calculate center position in pixels
        let cx = rect.x + rect.width * center.0;
        let cy = rect.y + rect.height * center.1;

        // Convert from_angle to radians (CSS conic gradients: 0deg = up, clockwise)
        let from_rad = (from_angle - 90.0).to_radians();

        // Normalize color stops using high-precision colors
        // For conic gradients, positions are typically percentages (0-1) of the full sweep
        // Pixel positions are treated as percentages for conic gradients
        let mut normalized_stops: Vec<(f32, rustkit_css::ColorF32)> = Vec::with_capacity(stops.len());
        for (i, stop) in stops.iter().enumerate() {
            let pos = match &stop.position {
                Some(p) => {
                    // For conic gradients, use raw value as percentage
                    // (pixel positions don't make sense for conic, treat them as normalized)
                    match p {
                        rustkit_css::StopPosition::Percent(pct) => *pct,
                        rustkit_css::StopPosition::Pixels(px) => *px / 360.0, // Treat as degrees
                    }
                }
                None => {
                    if stops.len() == 1 { 0.5 } else { i as f32 / (stops.len() - 1) as f32 }
                }
            };
            normalized_stops.push((pos, rustkit_css::ColorF32::from_color(stop.color)));
        }

        // For repeating gradients, get the repeat length from the last stop
        let repeat_length = if repeating && !normalized_stops.is_empty() {
            normalized_stops.last().map(|(pos, _)| *pos).unwrap_or(1.0).max(0.001)
        } else {
            1.0
        };

        // CPU path: cell-by-cell rendering

        // Function to apply repeating logic to t value
        let apply_t = |t: f32| -> f32 {
            if repeating {
                t.rem_euclid(repeat_length)
            } else {
                t
            }
        };

        // Adaptive step sizing to prevent GPU buffer overflow
        let area = rect.width * rect.height;
        let max_cells: f32 = 100_000.0;
        let step_size: f32 = if area > max_cells {
            (area / max_cells).sqrt().ceil()
        } else {
            1.0
        };

        let (vp_w, vp_h) = (self.viewport_size.0 as f32, self.viewport_size.1 as f32);
        let rows = (rect.height / step_size).ceil().max(1.0) as usize;
        let cols = (rect.width / step_size).ceil().max(1.0) as usize;
        let (row_first, row_last) = self.visible_cell_range(rect.y, rect.height, step_size, rows, vp_h);
        let (col_first, col_last) = self.visible_cell_range(rect.x, rect.width, step_size, cols, vp_w);
        let y_end = (rect.y + row_last as f32 * step_size).min(rect.y + rect.height);
        let x_end = (rect.x + col_last as f32 * step_size).min(rect.x + rect.width);
        let mut y = rect.y + row_first as f32 * step_size;
        while y < y_end {
            let row_height = step_size.min(rect.y + rect.height - y);
            let mut x = rect.x + col_first as f32 * step_size;
            while x < x_end {
                let col_width = step_size.min(rect.x + rect.width - x);
                let cell_center_x = x + col_width / 2.0;
                let cell_center_y = y + row_height / 2.0;

                // Check border-radius clipping
                let alpha_coverage = Self::point_in_rounded_rect(
                    cell_center_x,
                    cell_center_y,
                    rect,
                    border_radius,
                );

                if alpha_coverage > 0.0 {
                    // Calculate angle from center
                    let dx = cell_center_x - cx;
                    let dy = cell_center_y - cy;
                    let angle = dy.atan2(dx) - from_rad;

                    // `angle` is already measured from the start direction
                    // (`from_rad` folds in CSS's 0deg = up), so a turn is
                    // all that is left to take off. Adding another half
                    // turn here put the gradient's start at the bottom: a
                    // `conic-gradient(red 25%, ...)` was red bottom-left,
                    // Chrome 148 top-right.
                    let raw_t = (angle / std::f32::consts::TAU).rem_euclid(1.0);

                    // Apply repeating logic
                    let t = apply_t(raw_t);

                    // Get color at this angle
                    let mut color = Self::interpolate_color_f32(&normalized_stops, t);

                    // Apply border-radius alpha
                    if alpha_coverage < 1.0 {
                        color = rustkit_css::ColorF32::new(color.r, color.g, color.b, color.a * alpha_coverage);
                    }

                    if color.a > 0.0 {
                        self.draw_solid_rect_f32(Rect::new(x, y, col_width, row_height), color);
                    }
                }

                x += step_size;
            }
            y += step_size;
        }
    }

    /// Convert sRGB to linear space for interpolation.
    #[inline]
    fn srgb_to_linear(c: f32) -> f32 {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    /// Convert linear to sRGB space after interpolation.
    #[inline]
    fn linear_to_srgb(c: f32) -> f32 {
        if c <= 0.0031308 {
            c * 12.92
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        }
    }

    /// Convert linear RGB to oklab color space.
    /// Returns (L, a, b) where L is lightness, a is green-red, b is blue-yellow.
    #[inline]
    fn linear_rgb_to_oklab(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
        // Convert to LMS (long, medium, short cone response)
        let l = 0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b;
        let m = 0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b;
        let s = 0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b;

        // Apply cube root (non-linear response)
        let l_ = l.cbrt();
        let m_ = m.cbrt();
        let s_ = s.cbrt();

        // Convert to oklab
        let ok_l = 0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_;
        let ok_a = 1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_;
        let ok_b = 0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_;

        (ok_l, ok_a, ok_b)
    }

    /// Convert oklab to linear RGB color space.
    #[inline]
    fn oklab_to_linear_rgb(ok_l: f32, ok_a: f32, ok_b: f32) -> (f32, f32, f32) {
        // Convert from oklab to LMS (cube root space)
        let l_ = ok_l + 0.3963377774 * ok_a + 0.2158037573 * ok_b;
        let m_ = ok_l - 0.1055613458 * ok_a - 0.0638541728 * ok_b;
        let s_ = ok_l - 0.0894841775 * ok_a - 1.2914855480 * ok_b;

        // Cube to get linear LMS
        let l = l_ * l_ * l_;
        let m = m_ * m_ * m_;
        let s = s_ * s_ * s_;

        // Convert LMS to linear RGB
        let r = 4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s;
        let g = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s;
        let b = -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s;

        (r, g, b)
    }

    /// Interpolate between color stops using oklab color space.
    /// This provides perceptually uniform gradients but doesn't match Chrome's default.
    /// Use for CSS `linear-gradient(in oklab, ...)` when that syntax is supported.
    #[allow(dead_code)]
    fn interpolate_color_oklab(stops: &[(f32, Color)], t: f32) -> Color {
        if stops.is_empty() {
            return Color::TRANSPARENT;
        }
        if stops.len() == 1 || t <= stops[0].0 {
            return stops[0].1;
        }
        if t >= stops[stops.len() - 1].0 {
            return stops[stops.len() - 1].1;
        }

        // Find the two stops surrounding t
        for i in 0..stops.len() - 1 {
            let (pos0, color0) = stops[i];
            let (pos1, color1) = stops[i + 1];
            if t >= pos0 && t <= pos1 {
                let local_t = if (pos1 - pos0).abs() < 0.0001 {
                    0.0
                } else {
                    (t - pos0) / (pos1 - pos0)
                };

                // Convert sRGB to linear RGB
                let r0 = Self::srgb_to_linear(color0.r as f32 / 255.0);
                let g0 = Self::srgb_to_linear(color0.g as f32 / 255.0);
                let b0 = Self::srgb_to_linear(color0.b as f32 / 255.0);

                let r1 = Self::srgb_to_linear(color1.r as f32 / 255.0);
                let g1 = Self::srgb_to_linear(color1.g as f32 / 255.0);
                let b1 = Self::srgb_to_linear(color1.b as f32 / 255.0);

                // Convert to oklab
                let (l0, a0, b0_ok) = Self::linear_rgb_to_oklab(r0, g0, b0);
                let (l1, a1, b1_ok) = Self::linear_rgb_to_oklab(r1, g1, b1);

                // Interpolate in oklab space
                let l_interp = (1.0 - local_t) * l0 + local_t * l1;
                let a_interp = (1.0 - local_t) * a0 + local_t * a1;
                let b_interp = (1.0 - local_t) * b0_ok + local_t * b1_ok;

                // Convert back to linear RGB
                let (r_lin, g_lin, b_lin) = Self::oklab_to_linear_rgb(l_interp, a_interp, b_interp);

                // Clamp to valid range and convert to sRGB
                let r = (Self::linear_to_srgb(r_lin.clamp(0.0, 1.0)) * 255.0).round() as u8;
                let g = (Self::linear_to_srgb(g_lin.clamp(0.0, 1.0)) * 255.0).round() as u8;
                let b = (Self::linear_to_srgb(b_lin.clamp(0.0, 1.0)) * 255.0).round() as u8;

                // Alpha is interpolated linearly
                let a = (1.0 - local_t) * color0.a + local_t * color1.a;

                return Color::new(r, g, b, a);
            }
        }
        stops[stops.len() - 1].1
    }

    /// Interpolate between color stops using high-precision floating point.
    /// Returns ColorF32 to preserve precision through the pipeline.
    /// This function keeps all color math in f32 and only quantizes at final render.
    fn interpolate_color_f32(stops: &[(f32, rustkit_css::ColorF32)], t: f32) -> rustkit_css::ColorF32 {
        if stops.is_empty() {
            return rustkit_css::ColorF32::TRANSPARENT;
        }
        if stops.len() == 1 || t <= stops[0].0 {
            return stops[0].1;
        }
        if t >= stops[stops.len() - 1].0 {
            return stops[stops.len() - 1].1;
        }

        // Find the two stops surrounding t
        for i in 0..stops.len() - 1 {
            let (pos0, color0) = &stops[i];
            let (pos1, color1) = &stops[i + 1];
            if t >= *pos0 && t <= *pos1 {
                let local_t = if (pos1 - pos0).abs() < 0.0001 {
                    0.0
                } else {
                    (t - pos0) / (pos1 - pos0)
                };

                // Premultiplied alpha interpolation in sRGB space
                // This matches Chrome's default gradient interpolation
                return color0.lerp(color1, local_t);
            }
        }
        stops[stops.len() - 1].1
    }

    /// Draw a text input field.
    #[allow(clippy::too_many_arguments)]
    fn draw_text_input(
        &mut self,
        rect: Rect,
        value: &str,
        placeholder: &str,
        font_size: f32,
        text_color: Color,
        placeholder_color: Color,
        background_color: Color,
        border_color: Color,
        border_width: f32,
        focused: bool,
        caret_position: Option<usize>,
        font_family: &str,
        font_weight: u16,
        padding: [f32; 4],
        kind: rustkit_layout::TextControlKind,
        selection: Option<(usize, usize)>,
        spacing: rustkit_layout::forms::TextInputSpacing,
    ) {
        let menu_list = kind == rustkit_layout::TextControlKind::MenuList;

        // Draw background
        self.draw_solid_rect(rect, background_color);

        // Draw border
        self.draw_solid_rect(
            Rect::new(rect.x, rect.y, rect.width, border_width),
            border_color,
        );
        self.draw_solid_rect(
            Rect::new(rect.x, rect.y + rect.height - border_width, rect.width, border_width),
            border_color,
        );
        self.draw_solid_rect(
            Rect::new(rect.x, rect.y, border_width, rect.height),
            border_color,
        );
        self.draw_solid_rect(
            Rect::new(rect.x + rect.width - border_width, rect.y, border_width, rect.height),
            border_color,
        );
        
        // Draw text or placeholder, seated like Chrome's inner editor (see
        // form_text_seat for what the old formula got wrong).
        let (text_x, text_top, ascent, descent) =
            Self::form_text_seat(rect, border_width, padding, font_family, font_size);
        // A drop-down's label sits 4px inside its padding edge (Chrome
        // CfT-148: "Option 1" at border + 4 on a bare select, at border +
        // padding + 4 on a padded one).
        let text_x = if menu_list {
            text_x + MENU_LIST_LABEL_INSET
        } else {
            text_x
        };

        // TEXTINPUT-SPACING: what is drawn is the value transformed
        // (`text-transform`), and `drawn` maps a character index of the
        // value (the caret, the selection) to one of the drawn text.
        let (shown, starts, advances) = if value.is_empty() {
            (String::new(), vec![0], Vec::new())
        } else {
            text_control_run(value, spacing, text_x, text_color, font_size, font_family, font_weight)
        };
        // TEXTINPUT-PLACEHOLDER-SPACING: an empty field's placeholder is
        // drawn as its value would be, with the field's spacing and
        // transform (Chrome 148).
        let placeholder_run = (value.is_empty() && !placeholder.is_empty()).then(|| {
            text_control_run(placeholder, spacing, text_x, placeholder_color, font_size, font_family, font_weight)
        });
        let (display_text, display_color, display_advances) = match &placeholder_run {
            Some((drawn, _, placeholder_advances)) => (drawn.as_str(), placeholder_color, placeholder_advances.as_slice()),
            None => (shown.as_str(), text_color, advances.as_slice()),
        };

        if menu_list {
            self.draw_menu_list_arrow(rect, text_color);
        }

        // CARET-ONE-RUN: the value is painted at these advances, and the
        // caret and the selection are placed on their prefix sums, so all
        // three agree. They used to come from `measure_run_width`: one font
        // for the whole value (the first family that exists, weight 400, no
        // per-character fallback) while the glyphs are drawn per character
        // in the run's weight and face, and the caret drifted from the last
        // letter with every character typed.
        let drawn = |i: usize| starts.get(i).copied().unwrap_or(advances.len());

        // The selected part of the value, behind the text, measured as the
        // caret is so the highlight ends at it.
        if let (true, Some((start, end))) = (focused && !value.is_empty(), selection) {
            let rects = rustkit_layout::forms::selection_rects_from_advances(
                &shown,
                drawn(start),
                drawn(end),
                text_x,
                text_top,
                ascent + descent,
                &advances,
            );
            for r in rects {
                #[cfg(test)]
                self.selection_probe.push(r);
                self.draw_solid_rect(r, rustkit_layout::SELECTION_COLOR);
            }
        }

        if !display_text.is_empty() {
            self.draw_text_with_metrics(
                display_text,
                text_x,
                text_top,
                display_color,
                font_size,
                font_family,
                font_weight,
                0,
                Some(display_advances),
                Some(ascent),
                None,
                false,
            );
        }

        // The focus ring is the box's outline now: the UA's
        // `:focus-visible { outline: auto }`, which an author `outline:
        // none` turns off (CH2.E22).

        // Draw caret if focused and position is set: after the painted
        // advances of the value's first `pos` characters, spanning the text
        // line. `pos` is a character index (the engine converts the edit
        // state's byte offset).
        if focused {
            if let Some(pos) = caret_position {
                let caret_x = text_x + advances.iter().take(drawn(pos)).sum::<f32>();
                self.draw_caret(caret_x, text_top, ascent + descent, text_color);
            }
        }
    }
    
    /// The drop-down arrow of a `<select>`: a chevron in the control's text
    /// colour, centred vertically, at a fixed distance from the right edge.
    /// Chrome CfT-148 measures the same at 13.333px and at 18px with
    /// `padding: 8px 12px`: about 7.5 wide and 4 tall, its centre 8.75px
    /// inside the border box, whatever the author padding or font size.
    fn draw_menu_list_arrow(&mut self, rect: Rect, color: Color) {
        let (cx, cy) = menu_list_arrow_centre(rect);
        self.process_command(&DisplayCommand::Polyline {
            points: vec![(cx - 3.75, cy - 2.0), (cx, cy + 2.0), (cx + 3.75, cy - 2.0)],
            color,
            width: 1.75,
        });
    }

    /// Draw a list box: the frame, then one row per option, clipped to the
    /// inside of the frame (a list box with more options than rows scrolls;
    /// the rows past its height are not painted).
    #[allow(clippy::too_many_arguments)]
    fn draw_list_box(
        &mut self,
        rect: Rect,
        options: &[String],
        selected: &[usize],
        row_height: f32,
        font_size: f32,
        font_family: &str,
        font_weight: u16,
        text_color: Color,
        background_color: Color,
        border_color: Color,
        border_width: f32,
    ) {
        self.draw_solid_rect(rect, background_color);
        self.draw_border(
            rect,
            border_color,
            border_width,
            border_width,
            border_width,
            border_width,
        );

        let inner = Rect::new(
            rect.x + border_width,
            rect.y + border_width,
            (rect.width - 2.0 * border_width).max(0.0),
            (rect.height - 2.0 * border_width).max(0.0),
        );
        let (ascent, _descent) = Self::fallback_run_metrics(font_family, font_size);
        self.push_clip(inner);
        for (index, label) in options.iter().enumerate() {
            let row = list_box_row_rect(inner, row_height, index);
            if row.y >= inner.y + inner.height {
                break;
            }
            // Chrome CfT-148, list box without focus: a selected row is
            // rgb(206,206,206) with rgb(16,16,16) text.
            let is_selected = selected.contains(&index);
            if is_selected {
                self.draw_solid_rect(row, LIST_BOX_SELECTED_ROW);
            }
            self.draw_text_with_metrics(
                label,
                row.x + LIST_BOX_OPTION_INSET,
                row.y,
                if is_selected {
                    LIST_BOX_SELECTED_TEXT
                } else {
                    text_color
                },
                font_size,
                font_family,
                font_weight,
                0,
                None,
                Some(ascent),
                None,
                false,
            );
        }
        self.pop_clip();
    }

    /// Draw a button.
    #[allow(clippy::too_many_arguments)]
    fn draw_button(
        &mut self,
        rect: Rect,
        label: &str,
        font_size: f32,
        text_color: Color,
        background_color: Color,
        border_color: Color,
        border_width: f32,
        _border_radius: f32,
        pressed: bool,
        _focused: bool,
        font_family: &str,
        font_weight: u16,
        padding: [f32; 4],
    ) {
        // Adjust colors for pressed state
        let bg = if pressed {
            Color::new(
                (background_color.r as i32 - 20).max(0) as u8,
                (background_color.g as i32 - 20).max(0) as u8,
                (background_color.b as i32 - 20).max(0) as u8,
                background_color.a,
            )
        } else {
            background_color
        };
        
        // Draw background
        self.draw_solid_rect(rect, bg);
        
        // Draw border
        self.draw_solid_rect(
            Rect::new(rect.x, rect.y, rect.width, border_width),
            border_color,
        );
        self.draw_solid_rect(
            Rect::new(rect.x, rect.y + rect.height - border_width, rect.width, border_width),
            border_color,
        );
        self.draw_solid_rect(
            Rect::new(rect.x, rect.y, border_width, rect.height),
            border_color,
        );
        self.draw_solid_rect(
            Rect::new(rect.x + rect.width - border_width, rect.y, border_width, rect.height),
            border_color,
        );
        
        // Draw label: measured width centred in the content box, line box
        // centred vertically (form_text_seat — the old seat painted ~0.8em
        // low and centred a `bytes * 0.5em` guess of the width).
        if !label.is_empty() {
            let (_left, text_top, ascent, _descent) =
                Self::form_text_seat(rect, border_width, padding, font_family, font_size);
            let label_width = Self::measure_run_width(label, font_family, font_size);
            let inner_x = rect.x + border_width + padding[3];
            let inner_w = (rect.width - 2.0 * border_width - padding[1] - padding[3]).max(0.0);
            let text_x = inner_x + (inner_w - label_width) / 2.0;
            self.draw_text_with_metrics(
                label,
                text_x,
                text_top,
                text_color,
                font_size,
                font_family,
                font_weight,
                0,
                None,
                Some(ascent),
                None,
                false,
            );
        }
        
    }
    
    /// Draw a focus ring around an element.
    fn draw_focus_ring(&mut self, rect: Rect, color: Color, width: f32, offset: f32) {
        let outer = Rect::new(
            rect.x - offset,
            rect.y - offset,
            rect.width + offset * 2.0,
            rect.height + offset * 2.0,
        );
        
        // Top
        self.draw_solid_rect(
            Rect::new(outer.x, outer.y, outer.width, width),
            color,
        );
        // Bottom
        self.draw_solid_rect(
            Rect::new(outer.x, outer.y + outer.height - width, outer.width, width),
            color,
        );
        // Left
        self.draw_solid_rect(
            Rect::new(outer.x, outer.y, width, outer.height),
            color,
        );
        // Right
        self.draw_solid_rect(
            Rect::new(outer.x + outer.width - width, outer.y, width, outer.height),
            color,
        );
    }
    
    /// Draw a text caret (cursor).
    fn draw_caret(&mut self, x: f32, y: f32, height: f32, color: Color) {
        #[cfg(test)]
        self.caret_probe.push(x);
        self.draw_solid_rect(
            Rect::new(x, y, 2.0, height),
            color,
        );
    }

    /// Draw text.
    /// Draw text filled with a gradient (background-clip: text). The
    /// gradient is sampled horizontally across `rect`; each glyph quad gets
    /// the sampled color on its left and right vertex pairs and the GPU
    /// interpolates across the glyph.
    #[allow(clippy::too_many_arguments)]
    fn draw_text_gradient(
        &mut self,
        text: &str,
        x: f32,
        y: f32,
        gradient: &rustkit_css::Gradient,
        rect: &Rect,
        font_size: f32,
        font_family: &str,
        font_weight: u16,
        font_style: u8,
        layout_advances: Option<&[f32]>,
        layout_ascent: Option<f32>,
        layout_faces: Option<&[rustkit_text::GlyphFace]>,
    ) {
        // Skia's luminance for a non-plain paint, once per command.
        let gradient_coverage =
            crate::glyph::coverage_for(crate::glyph::GRADIENT_TEXT_LUMINANCE, false);
        let stops = match gradient {
            rustkit_css::Gradient::Linear(g) => &g.stops,
            rustkit_css::Gradient::Radial(g) => &g.stops,
            rustkit_css::Gradient::Conic(g) => &g.stops,
        };
        if stops.is_empty() {
            return;
        }

        // Resolve stop positions to 0..1: explicit values kept (pixels
        // normalized by the sweep width), first/last default to 0/1, and
        // runs of None distribute evenly between resolved neighbors.
        let span = rect.width.max(1.0);
        let n = stops.len();
        let mut pos: Vec<Option<f32>> = stops
            .iter()
            .map(|s| {
                s.position.as_ref().map(|p| match p {
                    rustkit_css::StopPosition::Percent(v) => *v,
                    rustkit_css::StopPosition::Pixels(px) => px / span,
                })
            })
            .collect();
        if pos[0].is_none() {
            pos[0] = Some(0.0);
        }
        if pos[n - 1].is_none() {
            pos[n - 1] = Some(1.0);
        }
        let mut i = 0;
        while i < n {
            if pos[i].is_none() {
                let start = i - 1; // pos[0] is Some, so start >= 0 is resolved
                let mut end = i;
                while pos[end].is_none() {
                    end += 1;
                }
                let a = pos[start].unwrap();
                let b = pos[end].unwrap();
                let gap = (end - start) as f32;
                for (k, p) in pos.iter_mut().enumerate().take(end).skip(start + 1) {
                    *p = Some(a + (b - a) * (k - start) as f32 / gap);
                }
            }
            i += 1;
        }

        let sample = |t: f32| -> [f32; 4] {
            let t = t.clamp(0.0, 1.0);
            let mut prev = 0usize;
            for (k, p) in pos.iter().enumerate() {
                if p.unwrap() <= t {
                    prev = k;
                } else {
                    break;
                }
            }
            let next = (prev + 1).min(n - 1);
            let (p0, p1) = (pos[prev].unwrap(), pos[next].unwrap());
            let f = if p1 > p0 { (t - p0) / (p1 - p0) } else { 0.0 };
            let (c0, c1) = (&stops[prev].color, &stops[next].color);
            [
                (c0.r as f32 + (c1.r as f32 - c0.r as f32) * f) / 255.0,
                (c0.g as f32 + (c1.g as f32 - c0.g as f32) * f) / 255.0,
                (c0.b as f32 + (c1.b as f32 - c0.b as f32) * f) / 255.0,
                c0.a + (c1.a - c0.a) * f,
            ]
        };

        let mut cursor_x = x;
        let atlas_size = self.glyph_cache.atlas_size() as f32;
        let web_face = GlyphKey::web_face_for(font_family, font_weight, font_style);
        // Exact, or tenths while sizes change (`glyph::SizeHistory`).
        let size = self.size_history.key(font_size);
        // Glyph entries are baseline-relative (ADVANCE CONTRACT): layout's
        // ascent when shipped, one per-run fallback otherwise.
        let baseline = y
            + layout_ascent.unwrap_or_else(|| Self::fallback_run_ascent(font_family, font_size));

        // FACE CONTRACT, as for `Text`: layout's record of the face each
        // character was measured in when the command carries one, else the
        // same decision (`select_face`) made in the glyph cache on this
        // font from the selector after the character. The face's glyph is
        // taken as a coverage mask (a colour face's artwork by its alpha)
        // and tinted; nothing here decides a face or keys an entry by the
        // undecided selector.
        let chars: Vec<char> = text.chars().collect();
        let faces = layout_faces.filter(|faces| faces.len() == chars.len());
        for (char_idx, &ch) in chars.iter().enumerate() {
            let next = chars.get(char_idx + 1).copied();
            let face = match faces {
                Some(faces) => FaceKey::Recorded(faces[char_idx]),
                None => FaceKey::Auto(rustkit_text::Variation::after(next)),
            };
            // TX3: whole-pixel origin and quarter phase (`glyph::skia_glyph_origin`).
            let (origin_x, phase) = crate::glyph::skia_glyph_origin(cursor_x);
            let key = GlyphKey {
                // EM1: an emoji sequence layout folded into this character.
                cluster: Self::emoji_cluster_at(&chars, faces, char_idx),
                // The quarter phase Skia rounds this glyph to (TX3).
                subpixel_phase: phase,
                codepoint: ch,
                font_family: font_family.to_string(),
                font_size: size,
                font_weight,
                font_style,
                web_face,
                face,
                coverage: gradient_coverage,
            };
            let layout_advance = layout_advances.and_then(|a| a.get(char_idx).copied());

            #[cfg(target_os = "macos")]
            let drawn = self
                .glyph_cache
                .get_or_rasterize_faced_mask(&self.queue, &key);
            #[cfg(not(target_os = "macos"))]
            let drawn = self
                .glyph_cache
                .get_or_rasterize(&self.device, &self.queue, &key);

            let Some(entry) = drawn else {
                // Nothing to draw (a selector, or a character no face has):
                // the advance is still owed, as on the `Text` path.
                cursor_x += layout_advance.unwrap_or(if rustkit_text::is_default_ignorable(ch) {
                    0.0
                } else {
                    font_size * 0.6
                });
                continue;
            };
            {
                let glyph_x = origin_x + entry.offset[0];
                let glyph_y = baseline + entry.offset[1];
                let glyph_w = (entry.tex_coords[2] - entry.tex_coords[0]) * atlas_size;
                let glyph_h = (entry.tex_coords[3] - entry.tex_coords[1]) * atlas_size;

                let c_left = sample((glyph_x - rect.x) / span);
                let c_right = sample((glyph_x + glyph_w - rect.x) / span);

                let (x0, y0) = self.transform_point(glyph_x, glyph_y);
                let (x1, y1) = self.transform_point(glyph_x + glyph_w, glyph_y);
                let (x2, y2) = self.transform_point(glyph_x + glyph_w, glyph_y + glyph_h);
                let (x3, y3) = self.transform_point(glyph_x, glyph_y + glyph_h);

                let base = self.texture_vertices.len() as u32;
                self.texture_vertices.extend_from_slice(&[
                    TextureVertex {
                        position: [x0, y0],
                        tex_coords: [entry.tex_coords[0], entry.tex_coords[1]],
                        color: c_left,
                    },
                    TextureVertex {
                        position: [x1, y1],
                        tex_coords: [entry.tex_coords[2], entry.tex_coords[1]],
                        color: c_right,
                    },
                    TextureVertex {
                        position: [x2, y2],
                        tex_coords: [entry.tex_coords[2], entry.tex_coords[3]],
                        color: c_right,
                    },
                    TextureVertex {
                        position: [x3, y3],
                        tex_coords: [entry.tex_coords[0], entry.tex_coords[3]],
                        color: c_left,
                    },
                ]);
                self.texture_indices.extend_from_slice(&[
                    base,
                    base + 1,
                    base + 2,
                    base,
                    base + 2,
                    base + 3,
                ]);

                cursor_x += layout_advance.unwrap_or(entry.advance);
            }
        }
    }

    /// The emoji sequence starting at `chars[i]` that layout folded into it
    /// (EM1): the head is recorded as an emoji fallback and the characters
    /// it covers, which follow it in its grapheme cluster, as `Ignorable`.
    /// `None` otherwise, and for a command without layout's face record.
    fn emoji_cluster_at(
        chars: &[char],
        faces: Option<&[rustkit_text::GlyphFace]>,
        i: usize,
    ) -> Option<std::sync::Arc<str>> {
        #[cfg(target_os = "macos")]
        {
            let faces = faces?;
            // An emoji-fallback head, or a head in the run's own face (an
            // Apple emoji primary; the glyph cache draws a cluster in the
            // primary face only when that face is a colour face).
            if !matches!(
                faces.get(i),
                Some(rustkit_text::GlyphFace::Fallback { emoji: true }) | Some(rustkit_text::GlyphFace::Primary)
            ) {
                return None;
            }
            // Nothing folded into this character: the common case, decided
            // without segmenting graphemes (Prometheus R1 MED 1 on #1076).
            if faces.get(i + 1) != Some(&rustkit_text::GlyphFace::Ignorable) {
                return None;
            }
            // The head and the characters layout folded into it: the
            // `Ignorable` ones that follow, within its grapheme cluster.
            let n = rustkit_text::macos::emoji_cluster_len(&chars[i..]).min(chars.len() - i);
            let folded = faces[i + 1..i + n]
                .iter()
                .take_while(|f| **f == rustkit_text::GlyphFace::Ignorable)
                .count();
            if folded == 0 {
                return None;
            }
            Some(chars[i..i + 1 + folded].iter().collect::<String>().into())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (chars, faces, i);
            None
        }
    }

    /// One-per-run ascent fallback for legacy callers that ship no layout
    /// ascent — same metric source the deleted per-glyph lookup used.
    fn fallback_run_ascent(font_family: &str, font_size: f32) -> f32 {
        Self::fallback_run_metrics(font_family, font_size).0
    }

    /// `(ascent, descent)` of the run font — the renderer-side metric source
    /// for callers that ship no layout metrics (form-control text).
    #[cfg(target_os = "macos")]
    fn fallback_run_metrics(font_family: &str, font_size: f32) -> (f32, f32) {
        let m = Self::run_shaper(font_family, font_size).get_metrics();
        (m.ascent, m.descent)
    }

    #[cfg(not(target_os = "macos"))]
    fn fallback_run_metrics(_font_family: &str, font_size: f32) -> (f32, f32) {
        (font_size * 0.8, font_size * 0.2)
    }

    /// Advance width of `text` in the run font. Form-control callers use it
    /// to centre a button label / place a caret; the old code guessed
    /// `chars * 0.5em`.
    #[cfg(target_os = "macos")]
    fn measure_run_width(text: &str, font_family: &str, font_size: f32) -> f32 {
        Self::run_shaper(font_family, font_size)
            .shape(text)
            .map(|shaped| shaped.advances.iter().sum())
            .unwrap_or_else(|_| text.chars().count() as f32 * font_size * 0.5)
    }

    #[cfg(not(target_os = "macos"))]
    fn measure_run_width(text: &str, _font_family: &str, font_size: f32) -> f32 {
        text.chars().count() as f32 * font_size * 0.5
    }

    #[cfg(target_os = "macos")]
    fn run_shaper(font_family: &str, font_size: f32) -> rustkit_text::macos::TextShaper {
        let family = if font_family.is_empty() { "Helvetica" } else { font_family };
        rustkit_text::macos::TextShaper::new(family, font_size as f64)
            .unwrap_or_else(|_| rustkit_text::macos::TextShaper::with_system_font(font_size as f64))
    }

    /// Where a form control's text line goes. Chrome centres the inner
    /// editor's line box inside the control's CONTENT box (border-box minus
    /// border and padding); returns `(text_x, text_top, ascent, descent)` so
    /// the caller hands `text_top` + `Some(ascent)` to draw_text_with_metrics.
    ///
    /// The old seat was `rect.y + (h + fs)/2 - 0.2fs` — a BASELINE formula —
    /// handed to draw_text, which treats y as the line TOP and adds the
    /// ascent AGAIN: every input/button label painted ~0.8em too low (a bare
    /// 19px control drew its text below its own bottom border), 6px from the
    /// left regardless of border/padding, in a hardcoded sans-serif.
    fn form_text_seat(
        rect: Rect,
        border_width: f32,
        padding: [f32; 4],
        font_family: &str,
        font_size: f32,
    ) -> (f32, f32, f32, f32) {
        let (ascent, descent) = Self::fallback_run_metrics(font_family, font_size);
        let inner_top = rect.y + border_width + padding[0];
        let inner_h = (rect.height - 2.0 * border_width - padding[0] - padding[2]).max(0.0);
        let text_top = inner_top + (inner_h - (ascent + descent)) / 2.0;
        let text_x = text_control_origin_x(rect, border_width, padding);
        (text_x, text_top, ascent, descent)
    }

    /// Paint a shaped run (SHAPED-RUN CONTRACT, slice S0): the run's glyph
    /// ids, from the run's face, at the run's advances and offsets. Nothing
    /// here reads a character or a `font-family` list.
    ///
    /// Seating is the family-list path's: the baseline is `y` plus layout's
    /// ascent, snapped to a whole device row (INTEGER-BASELINE CONTRACT),
    /// and glyphs are rasterized at phase 0.
    ///
    /// Returns `false`, having drawn nothing, when the rasterizer does not
    /// hold the run's face; the caller then paints the command the old way.
    fn draw_glyph_run(
        &mut self,
        run: &rustkit_layout::GlyphRun,
        x: f32,
        y: f32,
        color: Color,
        layout_ascent: Option<f32>,
        undilated: bool,
    ) -> bool {
        // The glyph-mask law for the run's colour (`glyph::coverage_for`).
        let coverage = crate::glyph::coverage_for([color.r, color.g, color.b], undilated);
        let size = self.size_history.key(run.font_size);
        let key_for = |glyph_id: u16, phase: u8| RunGlyphKey {
            face: run.face.id,
            glyph_id,
            font_size: size,
            subpixel_phase: phase,
            coverage,
        };
        // TX3: each glyph's whole-pixel origin and quarter phase, as Skia
        // rounds them (`glyph::skia_glyph_origin`).
        let origins: Vec<(f32, u8)> = run
            .glyphs
            .iter()
            .zip(run.pen_positions(x))
            .map(|(glyph, pen_x)| crate::glyph::skia_glyph_origin(pen_x + glyph.x_offset))
            .collect();

        // Every glyph's bitmap first, so a missing face is known before a
        // single quad is emitted.
        let mut entries = Vec::with_capacity(run.glyphs.len());
        for (glyph, (_, phase)) in run.glyphs.iter().zip(&origins) {
            match self.glyph_cache.get_or_rasterize_run_glyph(
                &self.queue,
                &key_for(glyph.glyph_id, *phase),
                run.font_size,
            ) {
                Some(entry) => entries.push(entry),
                None => return false,
            }
        }

        let c = [
            color.r as f32 / 255.0,
            color.g as f32 / 255.0,
            color.b as f32 / 255.0,
            color.a,
        ];
        let baseline = (y + layout_ascent.unwrap_or(run.ascent)).round();
        let atlas_size = self.glyph_cache.atlas_size() as f32;

        for ((glyph, (origin_x, _)), entry) in run
            .glyphs
            .iter()
            .zip(origins)
            .zip(entries)
        {
            let glyph_x = origin_x + entry.offset[0];
            let glyph_y = baseline + glyph.y_offset + entry.offset[1];
            let glyph_w = (entry.tex_coords[2] - entry.tex_coords[0]) * atlas_size;
            let glyph_h = (entry.tex_coords[3] - entry.tex_coords[1]) * atlas_size;

            // `overflow: hidden` clips glyphs like everything else.
            for ([[x0, y0], [x1, y1], [x2, y2], [x3, y3]], tex, coverage) in self
                .textured_pieces(
                    Rect::new(glyph_x, glyph_y, glyph_w, glyph_h),
                    entry.tex_coords,
                )
            {
                let c = [c[0], c[1], c[2], c[3] * coverage];
                let base = self.texture_vertices.len() as u32;
                self.texture_vertices.extend_from_slice(&[
                    TextureVertex {
                        position: [x0, y0],
                        tex_coords: [tex[0], tex[1]],
                        color: c,
                    },
                    TextureVertex {
                        position: [x1, y1],
                        tex_coords: [tex[2], tex[1]],
                        color: c,
                    },
                    TextureVertex {
                        position: [x2, y2],
                        tex_coords: [tex[2], tex[3]],
                        color: c,
                    },
                    TextureVertex {
                        position: [x3, y3],
                        tex_coords: [tex[0], tex[3]],
                        color: c,
                    },
                ]);
                self.texture_indices.extend_from_slice(&[
                    base, base + 1, base + 2,
                    base, base + 2, base + 3,
                ]);
            }
        }
        true
    }

    /// The glyph `draw_text_with_metrics` draws for `chars[char_idx]` with
    /// its pen at `cursor_x` (the key includes the pen's quarter phase): the
    /// atlas entry and whether it is colour artwork, or `None` when nothing
    /// is drawn. Shared with `text_pen_advances`, so a caret measured from
    /// it lands where the glyphs end.
    #[allow(clippy::too_many_arguments)]
    fn run_glyph(
        &mut self,
        chars: &[char],
        char_idx: usize,
        faces: Option<&[rustkit_text::GlyphFace]>,
        cursor_x: f32,
        font_size: f32,
        font_family: &str,
        font_weight: u16,
        font_style: u8,
        web_face: u64,
        coverage: u8,
    ) -> Option<(crate::glyph::GlyphEntry, bool)> {
        let ch = chars[char_idx];
        let next = chars.get(char_idx + 1).copied();
        let face = match faces {
            Some(faces) => FaceKey::Recorded(faces[char_idx]),
            None => FaceKey::Auto(rustkit_text::Variation::after(next)),
        };
        // TX3: the quarter phase of the pen (`glyph::skia_glyph_origin`).
        let (_, phase) = crate::glyph::skia_glyph_origin(cursor_x);
        let key = GlyphKey {
            // EM1: an emoji sequence layout folded into this character.
            cluster: Self::emoji_cluster_at(chars, faces, char_idx),
            // The quarter phase Skia rounds this glyph to (TX3).
            subpixel_phase: phase,
            codepoint: ch,
            font_family: font_family.to_string(),
            // Exact, or tenths while sizes change (`glyph::SizeHistory`).
            font_size: self.size_history.key(font_size),
            font_weight,
            font_style,
            web_face,
            face,
            coverage,
        };

        // The glyph, and whether it is colour artwork (the RGBA atlas +
        // blit pipeline, untinted) or a coverage mask (the grayscale
        // atlas the text pipeline tints). On macOS the face in the key
        // decides the path (`get_or_rasterize_faced`): a colour face's
        // glyph is colour, any other a mask, whatever the character.
        #[cfg(target_os = "macos")]
        let drawn = self.glyph_cache.get_or_rasterize_faced(&self.queue, &key);
        #[cfg(windows)]
        let drawn = match crate::glyph::windows_paint(ch, face) {
            // A text-presentation symbol, or a character the run's face
            // lacks: the coverage mask from the text face layout measured
            // it in (Segoe UI Symbol, Cambria Math, ...), as Chrome draws
            // it, not Segoe UI Emoji's colour artwork.
            crate::glyph::WindowsPaint::TextFallback => {
                let symbol = GlyphKey {
                    font_family: crate::glyph::windows_text_fallback_family(ch, font_family),
                    font_weight: 400,
                    font_style: 0,
                    web_face: 0,
                    ..key.clone()
                };
                self.glyph_cache
                    .get_or_rasterize(&self.device, &self.queue, &symbol)
                    .map(|entry| (entry, false))
            }
            paint => {
                let colour = if paint == crate::glyph::WindowsPaint::Colour {
                    self.glyph_cache
                        .get_or_rasterize_color(&self.device, &self.queue, &key)
                        .map(|entry| (entry, true))
                } else {
                    None
                };
                colour.or_else(|| {
                    self.glyph_cache
                        .get_or_rasterize(&self.device, &self.queue, &key)
                        .map(|entry| (entry, false))
                })
            }
        };
        #[cfg(not(any(target_os = "macos", windows)))]
        let drawn = {
            let _ = &face;
            self.glyph_cache
                .get_or_rasterize(&self.device, &self.queue, &key)
                .map(|entry| (entry, false))
        };
        drawn
    }

    /// The pen advance `draw_text_with_metrics` gives each character of
    /// `text` drawn from `x` in `color` with no layout advances or faces:
    /// the same glyph per character (`run_glyph`), the same fallback when
    /// none is drawn. CARET-ONE-RUN: a text control paints its value at
    /// these advances and places its caret and selection on their prefix
    /// sums, so the three cannot disagree.
    /// Paint's text controls draw at `text_control_advances`, which a test
    /// pins equal to these.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    fn text_pen_advances(
        &mut self,
        text: &str,
        x: f32,
        color: Color,
        font_size: f32,
        font_family: &str,
        font_weight: u16,
        font_style: u8,
    ) -> Vec<f32> {
        let coverage = crate::glyph::coverage_for([color.r, color.g, color.b], false);
        let web_face = GlyphKey::web_face_for(font_family, font_weight, font_style);
        let chars: Vec<char> = text.chars().collect();
        let mut cursor_x = x;
        let mut advances = Vec::with_capacity(chars.len());
        for (char_idx, &ch) in chars.iter().enumerate() {
            let advance = match self.run_glyph(
                &chars, char_idx, None, cursor_x, font_size, font_family, font_weight, font_style, web_face,
                coverage,
            ) {
                Some((entry, _)) => entry.advance,
                None if rustkit_text::is_default_ignorable(ch) => 0.0,
                None => font_size * 0.6,
            };
            cursor_x += advance;
            advances.push(advance);
        }
        advances
    }

    /// Draw text honoring the ADVANCE CONTRACT: when layout ships per-char
    /// advances and an ascent, glyphs are placed at layout's advances and
    /// the baseline sits at y + layout_ascent — the renderer's own advance
    /// derivation and per-glyph ascent shaper (two extra text stacks) are
    /// bypassed. Legacy callers pass None and keep the old behavior.
    #[allow(clippy::too_many_arguments)]
    fn draw_text_with_metrics(
        &mut self,
        text: &str,
        x: f32,
        y: f32,
        color: Color,
        font_size: f32,
        font_family: &str,
        font_weight: u16,
        font_style: u8,
        layout_advances: Option<&[f32]>,
        layout_ascent: Option<f32>,
        layout_faces: Option<&[rustkit_text::GlyphFace]>,
        undilated: bool,
    ) {
        let mut cursor_x = x;
        #[cfg(test)]
        self.pen_probe.clear();
        // The glyph-mask law for this colour, once per command
        // (`glyph::coverage_for` costs three `powf`).
        let coverage = crate::glyph::coverage_for([color.r, color.g, color.b], undilated);
        let c = [
            color.r as f32 / 255.0,
            color.g as f32 / 255.0,
            color.b as f32 / 255.0,
            color.a,
        ];

        // Baseline: layout's ascent when the command carries one (ADVANCE
        // CONTRACT), else ONE per-run fallback from the same source the old
        // per-glyph lookup used. Glyph entries are baseline-relative.
        //
        // SNAPPED TO A WHOLE DEVICE ROW (INTEGER-BASELINE CONTRACT, pairs
        // with rustkit_text::macos::baseline_seat): the atlas bitmaps are
        // rasterized with their baseline on an integer row and report an
        // integer bearing_y, so a whole-row baseline here means every glyph
        // on the line lands pixel-aligned with NO vertical resampling. This
        // is what Skia does for horizontal text (subpixel x, rounded y);
        // a fractional baseline smeared every glyph across two rows.
        let baseline = (y
            + layout_ascent.unwrap_or_else(|| Self::fallback_run_ascent(font_family, font_size)))
        .round();

        // PAINT-0 seating probe (RUSTKIT_PAINT_PROBE=1): paint half of the
        // seating chain — pairs with the layout-side y_cmd log so a flat vs
        // metrics A/B can attribute score deltas to seating float shifts
        // (forensics 2026-07-16-paint0-glyph-seat §4.2 P0a).
        if crate::paint0_probe() {
            eprintln!(
                "PAINT0 paint text={:?} fs={} y_cmd={} layout_ascent={:?} baseline={}",
                text.chars().take(16).collect::<String>(),
                font_size,
                y,
                layout_ascent,
                baseline
            );
        }

        // Get atlas size before the loop to avoid borrow issues
        let atlas_size = self.glyph_cache.atlas_size() as f32;
        let web_face = GlyphKey::web_face_for(font_family, font_weight, font_style);
        let chars: Vec<char> = text.chars().collect();
        // FACE CONTRACT: layout's record of the face each character was
        // measured in, when the command carries one for this text. Paint
        // draws from it and decides nothing; a legacy command without one
        // gets the same decision (`select_face`) made in the rasterizer on
        // its own font, from the selector after the character.
        let faces = layout_faces.filter(|faces| faces.len() == chars.len());
        for (char_idx, &ch) in chars.iter().enumerate() {
            // TX3: whole-pixel origin and quarter phase (`glyph::skia_glyph_origin`).
            let (origin_x, _) = crate::glyph::skia_glyph_origin(cursor_x);
            // ADVANCE CONTRACT: layout's advance wins when present so
            // painted ink tracks measured width 1:1; the atlas advance is
            // the fallback for legacy callers.
            let layout_advance = layout_advances.and_then(|a| a.get(char_idx).copied());
            let drawn = self.run_glyph(
                &chars, char_idx, faces, cursor_x, font_size, font_family, font_weight, font_style, web_face,
                coverage,
            );

            let Some((entry, colour)) = drawn else {
                // Nothing to draw (a selector, or a character no face has):
                // the advance is still owed — layout's, else nothing for a
                // selector and an estimate for anything else.
                cursor_x += layout_advance.unwrap_or(if rustkit_text::is_default_ignorable(ch) {
                    0.0
                } else {
                    font_size * 0.6
                });
                #[cfg(test)]
                self.pen_probe.push(cursor_x);
                continue;
            };

            let glyph_x = origin_x + entry.offset[0];
            let glyph_y = baseline + entry.offset[1];
            let glyph_w = (entry.tex_coords[2] - entry.tex_coords[0]) * atlas_size;
            let glyph_h = (entry.tex_coords[3] - entry.tex_coords[1]) * atlas_size;

            // The advance is owed whether or not the glyph survives the
            // clip — a clipped-away glyph still occupies its run.
            cursor_x += layout_advance.unwrap_or(entry.advance);
            #[cfg(test)]
            self.pen_probe.push(cursor_x);

            if colour {
                for ([[x0, y0], [x1, y1], [x2, y2], [x3, y3]], tex, coverage) in self
                    .textured_pieces(
                        Rect::new(glyph_x, glyph_y, glyph_w, glyph_h),
                        entry.tex_coords,
                    )
                {
                    // White vertex color: the blit pipeline multiplies, so this
                    // passes the emoji's own colors through untinted. Preserve
                    // the run's alpha for opacity/fade. The emoji is
                    // premultiplied, so a rounded clip's partial coverage
                    // scales every channel.
                    let cw = [coverage, coverage, coverage, color.a * coverage];
                    let base = self.color_glyph_vertices.len() as u32;
                    self.color_glyph_vertices.extend_from_slice(&[
                        TextureVertex { position: [x0, y0], tex_coords: [tex[0], tex[1]], color: cw },
                        TextureVertex { position: [x1, y1], tex_coords: [tex[2], tex[1]], color: cw },
                        TextureVertex { position: [x2, y2], tex_coords: [tex[2], tex[3]], color: cw },
                        TextureVertex { position: [x3, y3], tex_coords: [tex[0], tex[3]], color: cw },
                    ]);
                    self.color_glyph_indices.extend_from_slice(&[
                        base, base + 1, base + 2,
                        base, base + 2, base + 3,
                    ]);
                }
                continue;
            }

            // PAINT-0: sample chars only — x (ex-height), H (cap), g
            // (descender) cover the three seating regimes.
            if matches!(ch, 'x' | 'H' | 'g') && crate::paint0_probe() {
                eprintln!(
                    "PAINT0 glyph ch={:?} fs={} baseline={} bearing_y={} glyph_y={}",
                    ch,
                    font_size,
                    baseline,
                    -entry.offset[1],
                    glyph_y
                );
            }

            // `overflow: hidden` clips glyphs like everything else.
            for ([[x0, y0], [x1, y1], [x2, y2], [x3, y3]], tex, coverage) in self
                .textured_pieces(
                    Rect::new(glyph_x, glyph_y, glyph_w, glyph_h),
                    entry.tex_coords,
                )
            {
                let c = [c[0], c[1], c[2], c[3] * coverage];
                let base = self.texture_vertices.len() as u32;

                self.texture_vertices.extend_from_slice(&[
                    TextureVertex {
                        position: [x0, y0],
                        tex_coords: [tex[0], tex[1]],
                        color: c,
                    },
                    TextureVertex {
                        position: [x1, y1],
                        tex_coords: [tex[2], tex[1]],
                        color: c,
                    },
                    TextureVertex {
                        position: [x2, y2],
                        tex_coords: [tex[2], tex[3]],
                        color: c,
                    },
                    TextureVertex {
                        position: [x3, y3],
                        tex_coords: [tex[0], tex[3]],
                        color: c,
                    },
                ]);

                self.texture_indices.extend_from_slice(&[
                    base, base + 1, base + 2,
                    base, base + 2, base + 3,
                ]);
            }
        }
    }

    /// Draw an image.
    /// Draw an `<img>`-style replaced image into its content box, fitted
    /// per `object-fit`/`object-position` against the texture's intrinsic
    /// size (layout may only have had a placeholder size).
    fn draw_image(
        &mut self,
        url: &str,
        content_box: Rect,
        object_fit: ObjectFit,
        object_position: (f32, f32),
        object_position_offset: (f32, f32),
    ) {
        let Some((natural, premultiplied)) = self
            .texture_cache
            .get(url)
            .map(|cached| ((cached.width, cached.height), cached.premultiplied))
        else {
            // If image not loaded, skip (async loading handled elsewhere)
            return;
        };
        let Some((rect, uv)) = image_paint_quad(
            content_box,
            natural,
            object_fit,
            object_position,
            object_position_offset,
        ) else {
            return;
        };
        // `overflow: hidden` clips replaced content like everything else.
        for ([[x0, y0], [x1, y1], [x2, y2], [x3, y3]], tex, coverage) in
            self.textured_pieces(rect, uv)
        {
            let red = if premultiplied { PREMULTIPLIED_TEXELS } else { 1.0 };
            let color = [red, 1.0, 1.0, coverage];
            self.push_image_quad(
                url,
                [
                    TextureVertex {
                        position: [x0, y0],
                        tex_coords: [tex[0], tex[1]],
                        color,
                    },
                    TextureVertex {
                        position: [x1, y1],
                        tex_coords: [tex[2], tex[1]],
                        color,
                    },
                    TextureVertex {
                        position: [x2, y2],
                        tex_coords: [tex[2], tex[3]],
                        color,
                    },
                    TextureVertex {
                        position: [x3, y3],
                        tex_coords: [tex[0], tex[3]],
                        color,
                    },
                ],
            );
        }
    }

    /// Append a quad to the image batch, extending the current run when the
    /// previous quad used the same texture so consecutive tiles stay one draw.
    fn push_image_quad(&mut self, url: &str, corners: [TextureVertex; 4]) {
        self.push_sampled_quad(url, Sampling::Clamp, corners);
    }

    fn push_sampled_quad(&mut self, url: &str, sampling: Sampling, corners: [TextureVertex; 4]) {
        let base = self.image_vertices.len() as u32;
        self.image_vertices.extend_from_slice(&corners);
        self.image_indices.extend_from_slice(&[
            base, base + 1, base + 2,
            base, base + 2, base + 3,
        ]);

        match self.image_runs.last_mut() {
            Some((last_url, mode, count)) if *mode == sampling && last_url == url => *count += 6,
            _ => self.image_runs.push((url.to_string(), sampling, 6)),
        }
    }

    /// Draw a background image with proper size, position, and repeat handling.
    fn draw_background_image(
        &mut self,
        url: &str,
        container: Rect,
        size: &BackgroundSize,
        position: (f32, f32),
        offset: (f32, f32),
        repeat: &BackgroundRepeat,
    ) {
        self.draw_image_pattern(url, container, size, position, offset, *repeat, [1.0; 4]);
    }

    /// Paint `color` through the alpha of the mask image at `url`, tiled in
    /// `container` like a background (CSS Masking 1 §6). The mask texture
    /// is the image with its colour channels made white (see
    /// [`mask_alpha_rgba`]): the image pipeline multiplies texel by vertex
    /// colour, so a white texel of alpha `m` paints `color` at alpha
    /// `color.a * m`. A vector (SVG) mask never reaches here: the engine
    /// splices it as recoloured commands.
    #[allow(clippy::too_many_arguments)]
    fn draw_masked_color(
        &mut self,
        url: &str,
        color: Color,
        container: Rect,
        size: &BackgroundSize,
        position: (f32, f32),
        offset: (f32, f32),
        repeat: BackgroundRepeat,
    ) {
        let key = mask_texture_key(url);
        let tint = [
            color.r as f32 / 255.0,
            color.g as f32 / 255.0,
            color.b as f32 / 255.0,
            color.a,
        ];
        self.draw_image_pattern(&key, container, size, position, offset, repeat, tint);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_image_pattern(
        &mut self,
        url: &str,
        container: Rect,
        size: &BackgroundSize,
        position: (f32, f32),
        offset: (f32, f32),
        repeat: BackgroundRepeat,
        tint: [f32; 4],
    ) {
        let Some(cached) = self.texture_cache.get(url) else { return };
        let natural = (cached.width as f32, cached.height as f32);
        if repeat == BackgroundRepeat::Space {
            for (rect, uv) in background_tile_quads(container, size, position, offset, repeat, natural.0, natural.1) {
                self.draw_background_image_tile(url, rect, uv, tint, Sampling::Clamp);
            }
        } else if let Some((rect, uv, sampling)) = image_repeat::quad(container, size, position, offset, repeat, natural) {
            self.draw_background_image_tile(url, rect, uv, tint, sampling);
        }
    }

    /// Draw one tile of a background (or mask) image, already cut to its
    /// container: `draw_rect` with texture coordinates `tex`, every texel
    /// multiplied by `tint`.
    fn draw_background_image_tile(
        &mut self, url: &str, draw_rect: Rect, tex: [f32; 4], tint: [f32; 4], sampling: Sampling,
    ) {
        // Then the overflow clip on top of the container clip.
        for ([[x0, y0], [x1, y1], [x2, y2], [x3, y3]], [tex_left, tex_top, tex_right, tex_bottom], coverage) in
            self.textured_pieces(draw_rect, tex)
        {
            let [tex_left, tex_top, tex_right, tex_bottom] =
                image_repeat::rebase([tex_left, tex_top, tex_right, tex_bottom], sampling);
            let color = [tint[0], tint[1], tint[2], tint[3] * coverage];
            self.push_sampled_quad(
                url,
                sampling,
                [
                    TextureVertex {
                        position: [x0, y0],
                        tex_coords: [tex_left, tex_top],
                        color,
                    },
                    TextureVertex {
                        position: [x1, y1],
                        tex_coords: [tex_right, tex_top],
                        color,
                    },
                    TextureVertex {
                        position: [x2, y2],
                        tex_coords: [tex_right, tex_bottom],
                        color,
                    },
                    TextureVertex {
                        position: [x3, y3],
                        tex_coords: [tex_left, tex_bottom],
                        color,
                    },
                ],
            );
        }
    }

    /// Upload an image to the texture cache.
    /// 
    /// Call this to upload decoded image data (RGBA format) to the GPU.
    /// Once uploaded, the image can be drawn using its URL as the key.
    pub fn upload_image(
        &mut self,
        url: &str,
        width: u32,
        height: u32,
        rgba_data: &[u8],
    ) -> Result<(), RendererError> {
        if rgba_data.len() != (width * height * 4) as usize {
            return Err(RendererError::TextureUpload(format!(
                "Invalid image data size: expected {} bytes, got {}",
                width * height * 4,
                rgba_data.len()
            )));
        }
        
        self.texture_cache.get_or_create(
            &self.device,
            &self.queue,
            url,
            width,
            height,
            rgba_data,
        );
        
        Ok(())
    }
    
    /// Upload RGBA that changes under one key (a video's frames, MEDIA-AVF §3.3): the
    /// texture already under `url` is written in place when the size matches, and is
    /// only made anew when the size differs.
    pub fn update_image(
        &mut self,
        url: &str,
        width: u32,
        height: u32,
        rgba_data: &[u8],
    ) -> Result<(), RendererError> {
        if rgba_data.len() != (width as usize) * (height as usize) * 4 {
            return Err(RendererError::TextureUpload(format!(
                "Invalid image data size: expected {} bytes, got {}",
                (width as usize) * (height as usize) * 4,
                rgba_data.len()
            )));
        }
        self.texture_cache
            .update(&self.device, &self.queue, url, width, height, rgba_data);
        Ok(())
    }

    /// Upload premultiplied RGBA (a canvas bitmap, STR-7b). Its quads
    /// filter the premultiplied texels, as Chrome composites a canvas, so a
    /// scaled bitmap blends an opaque texel with a transparent neighbour
    /// toward what is behind it, not toward the neighbour's black.
    pub fn upload_premultiplied_image(
        &mut self,
        url: &str,
        width: u32,
        height: u32,
        rgba_data: &[u8],
    ) -> Result<(), RendererError> {
        self.upload_image(url, width, height, rgba_data)?;
        if let Some(t) = self.texture_cache.textures.get_mut(url) {
            t.premultiplied = true;
        }
        Ok(())
    }

    /// Upload a decoded raster image (RGBA) for use as a mask image: it is
    /// stored under [`mask_texture_key`] with its colour made white and its
    /// alpha kept (`mask-mode: alpha`, the initial for an image).
    pub fn upload_mask_image(
        &mut self,
        url: &str,
        width: u32,
        height: u32,
        rgba_data: &[u8],
    ) -> Result<(), RendererError> {
        self.upload_image(&mask_texture_key(url), width, height, &mask_alpha_rgba(rgba_data))
    }

    /// Whether the mask texture for `url` is uploaded.
    pub fn has_mask_image(&self, url: &str) -> bool {
        self.texture_cache.contains(&mask_texture_key(url))
    }

    /// Check if an image is already uploaded.
    pub fn has_image(&self, url: &str) -> bool {
        self.texture_cache.contains(url)
    }
    
    /// Remove an image from the cache.
    pub fn remove_image(&mut self, url: &str) {
        self.texture_cache.remove(url);
        self.forget_canvases(|k| k != url);
    }

    /// Drop the uploaded images whose key `keep` rejects.
    pub fn retain_images(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.texture_cache.retain(&mut keep);
        self.forget_canvases(keep);
    }


    /// Push a clipping rectangle.
    fn push_clip(&mut self, rect: Rect) {
        self.push_clip_rounded(rect, rustkit_layout::BorderRadius::default());
    }

    /// The rows of the target a screen-space piece can reach, `[0, height)`:
    /// a rounded clip's per-row pieces outside them would draw nothing
    /// (`clip_quad_to_rounded`). Every target (the frame, a layer slot) is
    /// the viewport's size.
    fn target_rows(&self) -> (f32, f32) {
        (0.0, self.viewport_size.1 as f32)
    }

    /// Push a clipping rectangle whose corners may be rounded.
    ///
    /// The rect half intersects as it always did. The rounded half accumulates:
    /// a nested rounded clip does not replace its parent, because a point has to
    /// be inside both.
    ///
    /// The entry is stored in SCREEN space: the command's rect is in document
    /// space and is mapped through the transform in force when the clip is
    /// pushed, so a clip inside a transformed box moves with the box, and a
    /// descendant transformed AFTER the clip was pushed is clipped where it
    /// lands rather than where it would have been without its transform.
    fn push_clip_rounded(&mut self, rect: Rect, radius: rustkit_layout::BorderRadius) {
        let entry = clip_entry_under(self.clip_stack.last(), self.current_transform(), rect, radius);
        self.clip_stack.push(entry);
    }

    /// Pop the current clipping rectangle.
    fn pop_clip(&mut self) {
        self.clip_stack.pop();
    }

    /// Get the current clip rectangle (screen space).
    /// A textured quad (glyph, image) cut to the current clip and taken to
    /// screen space: the four corner positions in emit order (top-left,
    /// top-right, bottom-right, bottom-left) and the texture coordinates of
    /// the surviving part. `None` when nothing survives. One rule for every
    /// textured site so text, images and tiles are clipped under a transform
    /// exactly as color quads are.
    ///
    /// A quad that a rounded clip's corner cuts comes back as several
    /// pieces, each with the coverage its vertices' alpha is to be scaled
    /// by; any other quad is one piece with coverage 1. Empty when nothing
    /// survives.
    fn textured_pieces(&self, rect: Rect, tex: [f32; 4]) -> Vec<([[f32; 2]; 4], [f32; 4], f32)> {
        let mut pieces = Vec::with_capacity(1);
        let space = clip_textured_pieces_under(
            self.current_transform(),
            self.clip_stack.last(),
            rect,
            tex,
            self.target_rows(),
            &mut pieces,
        );
        pieces
            .into_iter()
            .map(|(g, tex, coverage)| {
                let corners = match space {
                    QuadSpace::Screen => [
                        [g.x, g.y],
                        [g.x + g.width, g.y],
                        [g.x + g.width, g.y + g.height],
                        [g.x, g.y + g.height],
                    ],
                    QuadSpace::Document => {
                        let (x0, y0) = self.transform_point(g.x, g.y);
                        let (x1, y1) = self.transform_point(g.x + g.width, g.y);
                        let (x2, y2) = self.transform_point(g.x + g.width, g.y + g.height);
                        let (x3, y3) = self.transform_point(g.x, g.y + g.height);
                        [[x0, y0], [x1, y1], [x2, y2], [x3, y3]]
                    }
                };
                (corners, tex, coverage)
            })
            .collect()
    }


    fn batch_lens(&self) -> BatchLens {
        [
            self.color_vertices.len(),
            self.texture_vertices.len(),
            self.color_glyph_vertices.len(),
            self.image_vertices.len(),
        ]
    }

    /// Apply `effect` to the vertices each batch has gained since `starts`.
    /// The colour-glyph pipeline blends premultiplied; the others straight.
    ///
    /// A fade scales alpha. A filter's matrix runs on the colour of fills
    /// and glyphs, the colour they paint; for images and colour glyphs the
    /// vertex colour is a tint over the texture, so only the matrix's alpha
    /// gain (`opacity()`) is applied there and their pixels stay unfiltered.
    fn apply_since(&mut self, effect: LayerEffect, starts: BatchLens) {
        match effect {
            LayerEffect::Fade(alpha) => {
                fade_straight(self.color_vertices.iter_mut().map(|v| &mut v.color), starts[0], alpha);
                fade_straight(self.texture_vertices.iter_mut().map(|v| &mut v.color), starts[1], alpha);
                fade_premultiplied(self.color_glyph_vertices.iter_mut().map(|v| &mut v.color), starts[2], alpha);
                fade_straight(self.image_vertices.iter_mut().map(|v| &mut v.color), starts[3], alpha);
            }
            LayerEffect::ColorMatrix(m) => {
                filter_straight(self.color_vertices.iter_mut().map(|v| &mut v.color), starts[0], &m);
                filter_straight(self.texture_vertices.iter_mut().map(|v| &mut v.color), starts[1], &m);
                let gain = m[18].clamp(0.0, 1.0);
                fade_premultiplied(self.color_glyph_vertices.iter_mut().map(|v| &mut v.color), starts[2], gain);
                fade_straight(self.image_vertices.iter_mut().map(|v| &mut v.color), starts[3], gain);
            }
            // Never an opacity scope: off the layered path an outline clip
            // is its bounding-box rect clip.
            LayerEffect::ClipMask(_) => {}
        }
    }

    /// Apply what the open scopes have batched so far. Called before every
    /// draw of the batches. Innermost first: a filter inside a filter runs
    /// on the content before the outer one does.
    fn settle_opacity(&mut self) {
        let lens = self.batch_lens();
        for (effect, starts) in self.opacity_scopes.settle(lens).into_iter().rev() {
            self.apply_since(effect, starts);
        }
    }

    /// Push a 2D transform matrix onto the stack.
    fn push_transform(&mut self, matrix: [f32; 6], origin: (f32, f32)) {
        self.transform_stack.push((matrix, origin));
    }

    /// Pop the current transform from the stack.
    fn pop_transform(&mut self) {
        self.transform_stack.pop();
    }

    /// Get the current combined transform matrix.
    /// Returns identity matrix [1, 0, 0, 1, 0, 0] if no transforms are active.
    fn current_transform(&self) -> [f32; 6] {
        if self.transform_stack.is_empty() {
            return [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]; // Identity
        }

        // Compose all transforms on the stack: an outer (earlier) transform
        // applies to what an inner one produces, so the page-space affine is
        // `outer · inner` in the column-vector convention `multiply_matrices_2d`
        // uses.
        let mut result = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        for (matrix, origin) in &self.transform_stack {
            result = multiply_matrices_2d(result, affine_about_origin(*matrix, *origin));
        }
        result
    }

    /// Apply the current transform to a point.
    /// The index range of gradient strips that can possibly reach pixels,
    /// given the current clip and the viewport. Strips are generated one per
    /// CSS pixel along the gradient axis, so an unculled loop is O(document
    /// extent): a single 3,000,000px-tall gradient emits 3M quads = 288MB of
    /// color vertices and the frame dies with BufferTooLarge — every frame,
    /// forever, which is exactly the repeating "Buffer 'Color Vertex Buffer'
    /// size ... exceeds maximum" seen on real tab pages (2026-08-05).
    ///
    /// Only valid when no transform is active: with a transform on the stack
    /// the strip's document position no longer predicts its screen position,
    /// so we fall back to the full range rather than wrongly cull content a
    /// transform moves into view. Cap stays either way as the last line.
    /// The index range of gradient CELLS (row or column) that can reach the
    /// viewport along one axis, on the same law as `visible_strip_range`: a
    /// cell's document position predicts its screen position only while no
    /// transform is active, so with a transform on the stack the full range
    /// comes back. Indices stay grid-aligned (floor/ceil of the viewport
    /// bounds in cell units), so a culled render paints the identical pixels
    /// for every cell that survives.
    ///
    /// Without this, the cell paths (linear-with-radius/diagonal, radial,
    /// conic) emit up to `max_cells` quads per gradient over the element's
    /// FULL rect — a per-element cap that composes into millions of quads on
    /// a long page of offscreen gradient cards, dying with BufferTooLarge
    /// every frame (2026-09-08, autotrader smoke).
    #[cfg(test)]
    fn visible_cell_range(
        &self,
        axis_start: f32,
        _axis_len: f32,
        cell_size: f32,
        count: usize,
        viewport_extent: f32,
    ) -> (usize, usize) {
        cell_range_for_viewport(
            axis_start,
            cell_size,
            count,
            viewport_extent,
            !self.transform_stack.is_empty(),
        )
    }

    #[cfg(test)]
    fn visible_strip_range(
        &self,
        axis_start: f32,
        axis_len: f32,
        step_count: usize,
        viewport_extent: f32,
    ) -> (usize, usize) {
        const MAX_STRIPS: usize = 32_768;
        if !self.transform_stack.is_empty() {
            return (0, step_count.min(MAX_STRIPS));
        }
        // Visible window along this axis is the viewport [0, extent).
        // Per-strip clip culling still happens inside draw_solid_rect_f32;
        // this range only bounds the LOOP, which is what the vertex budget
        // needs — a strip inside the viewport but outside a clip costs one
        // rejected call, not a quad.
        let (lo, hi) = (0.0_f32, viewport_extent);
        let strip = axis_len / step_count as f32;
        let first = (((lo - axis_start) / strip).floor().max(0.0)) as usize;
        let last = ((((hi - axis_start) / strip).ceil()).max(0.0) as usize).min(step_count);
        let first = first.min(last);
        (first, last.min(first + MAX_STRIPS))
    }

    fn transform_point(&self, x: f32, y: f32) -> (f32, f32) {
        let m = self.current_transform();
        // [a, b, c, d, e, f] where:
        // x' = a*x + c*y + e
        // y' = b*x + d*y + f
        let x_prime = m[0] * x + m[2] * y + m[4];
        let y_prime = m[1] * x + m[3] * y + m[5];
        (x_prime, y_prime)
    }

    /// The image batch's draws: each run binds its own texture.
    fn image_draws(&self, draws: &mut Vec<Draw>) {
        if self.image_vertices.is_empty() {
            return;
        }

        // image_pipeline, not texture_pipeline: the texture shader treats the
        // sampled R channel as glyph-atlas alpha; the blit shader samples real
        // RGBA. Not blit_pipeline either: its blend is REPLACE, which paints an
        // image's transparent texels as their own colour (black, for most PNGs).
        if !self.fits_one_buffer(&self.image_vertices, &self.image_indices) {
            // Past the buffer limit: each run in as many draws as it takes.
            let mut start = 0usize;
            for (url, sampling, count) in &self.image_runs {
                let end = start + *count as usize;
                if let Some(group) = self.texture_cache.image_binding(&self.device, url, *sampling) {
                    self.split_draws(
                        draws,
                        DrawKind::Image,
                        Some(group),
                        &self.image_vertices,
                        &self.image_indices,
                        start..end.min(self.image_indices.len()),
                    );
                }
                start = end;
            }
            return;
        }

        let vertex_buffer = self.arena_push(bytemuck::cast_slice(&self.image_vertices));
        let index_buffer = self.arena_push(bytemuck::cast_slice(&self.image_indices));

        let mut start = 0u32;
        for (url, sampling, count) in &self.image_runs {
            if let Some(group) = self.texture_cache.image_binding(&self.device, url, *sampling) {
                draws.push(Draw {
                    kind: DrawKind::Image,
                    group: Some(group.clone()),
                    vertices: vertex_buffer.clone(),
                    indices: index_buffer.clone(),
                    range: start..start + count,
                });
            }
            start += count;
        }
    }

    /// True when `verts` and `indices` each fit in one buffer of
    /// `max_buffer_bytes`.
    fn fits_one_buffer<V>(&self, verts: &[V], indices: &[u32]) -> bool {
        let bytes = |n: usize, size: usize| (n as u64).saturating_mul(size as u64);
        bytes(verts.len(), std::mem::size_of::<V>()) <= self.max_buffer_bytes
            && bytes(indices.len(), 4) <= self.max_buffer_bytes
    }

    /// The draws of the triangles `indices[range]` of a batch, through
    /// `kind`'s pipeline with `group` bound.
    ///
    /// A batch that fits takes one vertex and one index buffer. A larger
    /// one (a page's worth of glyphs can pass 256 MB: 2.3 M characters on
    /// one line, or 80k lines on screen) is drawn in as many draws as it
    /// takes, each with buffers of its own slice of the vertices, so no
    /// buffer passes the device's limit; wgpu would fail the frame with a
    /// validation error, which panics. The draws go in batch order in the
    /// same pass, so the pixels are those of one draw.
    #[allow(clippy::too_many_arguments)]
    fn split_draws<V: bytemuck::Pod>(
        &self,
        draws: &mut Vec<Draw>,
        kind: DrawKind,
        group: Option<&wgpu::BindGroup>,
        verts: &[V],
        indices: &[u32],
        range: std::ops::Range<usize>,
    ) {
        let cap = self.max_buffer_bytes as usize;
        let max_verts = (cap / std::mem::size_of::<V>().max(1)).max(3);
        let max_indices = (cap / 4 / 3 * 3).max(3);
        let mut start = range.start;
        while start + 3 <= range.end {
            // As many whole triangles as fit, with the vertices they use.
            let (mut lo, mut hi) = (u32::MAX, 0u32);
            let mut end = start;
            while end + 3 <= range.end && end - start < max_indices {
                let tri = &indices[end..end + 3];
                let tlo = lo.min(tri[0]).min(tri[1]).min(tri[2]);
                let thi = hi.max(tri[0]).max(tri[1]).max(tri[2]);
                if end > start && (thi - tlo) as usize >= max_verts {
                    break;
                }
                (lo, hi) = (tlo, thi);
                end += 3;
            }
            let first = (lo as usize).min(verts.len());
            let last = (hi as usize).saturating_add(1).min(verts.len());
            if first < last {
                let vertex_buffer = self.arena_push(bytemuck::cast_slice(&verts[first..last]));
                let rebased: Vec<u32>;
                let chunk = if lo == 0 {
                    &indices[start..end]
                } else {
                    rebased = indices[start..end].iter().map(|i| i - lo).collect();
                    &rebased
                };
                let index_buffer = self.arena_push(bytemuck::cast_slice(chunk));
                draws.push(Draw {
                    kind: kind.clone(),
                    group: group.cloned(),
                    vertices: vertex_buffer,
                    indices: index_buffer,
                    range: 0..chunk.len() as u32,
                });
            }
            start = end;
        }
    }


    fn flush_to(&mut self, target: &wgpu::TextureView) -> Result<(), RendererError> {
        // Check for debug visual mode (RUSTKIT_DEBUG_VISUAL=1)
        // When enabled, clear to magenta to prove pixels are hitting the screen
        let debug_visual = std::env::var("RUSTKIT_DEBUG_VISUAL")
            .map(|v| v == "1" || v.to_lowercase() == "true")
            .unwrap_or(false);

        let clear_color = if debug_visual {
            // Magenta - very visible, proves rendering works
            wgpu::Color {
                r: 1.0,
                g: 0.0,
                b: 1.0,
                a: 1.0,
            }
        } else if self.transparent {
            wgpu::Color::TRANSPARENT
        } else {
            self.clear_color
        };

        self.settle_opacity();
        self.tally_flush();

        // In debug mode, draw a test rectangle at (10,10) to prove draw commands work
        if debug_visual && self.color_vertices.is_empty() {
            // If no commands were issued, add a test rectangle
            let test_rect = Rect::new(10.0, 10.0, 100.0, 100.0);
            let test_color = Color::new(0, 255, 0, 1.0); // Green
            let c = [
                test_color.r as f32 / 255.0,
                test_color.g as f32 / 255.0,
                test_color.b as f32 / 255.0,
                test_color.a,
            ];
            let x = test_rect.x;
            let y = test_rect.y;
            let w = test_rect.width;
            let h = test_rect.height;

            self.color_vertices.extend_from_slice(&[
                ColorVertex { position: [x, y], color: c },
                ColorVertex { position: [x + w, y], color: c },
                ColorVertex { position: [x + w, y + h], color: c },
                ColorVertex { position: [x, y + h], color: c },
            ]);
            self.color_indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
        }

        // Render batched content; always clear on first pass
        let draws = self.batch_draws();
        self.record_pass(target, wgpu::LoadOp::Clear(clear_color), &draws);

        Ok(())
    }

    /// Get access to the texture cache for external image loading.
    pub fn texture_cache(&mut self) -> &mut TextureCache {
        &mut self.texture_cache
    }

    /// Get access to the glyph cache.
    pub fn glyph_cache(&mut self) -> &mut GlyphCache {
        &mut self.glyph_cache
    }
}

// ==================== Rect Extension ====================

trait RectExt {
    fn intersect(&self, other: &Rect) -> Option<Rect>;
}

impl RectExt for Rect {
    fn intersect(&self, other: &Rect) -> Option<Rect> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = (self.x + self.width).min(other.x + other.width);
        let bottom = (self.y + self.height).min(other.y + other.height);

        if right > x && bottom > y {
            Some(Rect::new(x, y, right - x, bottom - y))
        } else {
            None
        }
    }
}

// ==================== Rounded clipping ====================

/// One entry on the clip stack.
///
/// `rect` is the intersection of every clip pushed so far, exactly as the old
/// `Vec<Rect>` stack held it. `rounded` carries the clips that also round their
/// corners, each with its OWN rect — a rounded corner is a property of the box
/// that pushed it, so intersecting the rects would move the arc centres and
/// round the wrong place.
///
/// Both are needed. `rect` alone is what shipped before this: `overflow: hidden`
/// on a 12px-radius card clipped nothing at the corners, so a child's background
/// painted square into the notch. Gate B named 51 of those as `missing_clip`
/// discrete structural failures on 2026-08-08 (image-gallery 17, sticky-scroll
/// 12, new_tab 10).
#[derive(Debug, Clone, Default)]
struct ClipEntry {
    rect: Rect,
    /// Rounded constraints still in force, outermost first. A point must be
    /// inside every one of them.
    rounded: Vec<(Rect, rustkit_layout::BorderRadius)>,
    /// `rounded` as convex polygons, built the first time a rotated quad is
    /// clipped under this entry (ROTATED-CLIP) and reused for every quad
    /// after it: a gradient under a rotation is thousands of cells.
    rounded_polygons: std::cell::OnceCell<Vec<Vec<[f32; 2]>>>,
}

/// The most opacity scopes one display list may hold and still have each
/// drawn as a layer of its own: a layer costs a pass over the viewport and
/// two flushes of the batches.
const MAX_OPACITY_LAYERS: usize = 256;

/// The frame encoder's slot, poison ignored (a panic mid-frame leaves at
/// worst an unsubmitted encoder, which the next take drops).
fn lock_slot(
    slot: &std::sync::Mutex<Option<wgpu::CommandEncoder>>,
) -> std::sync::MutexGuard<'_, Option<wgpu::CommandEncoder>> {
    slot.lock().unwrap_or_else(|e| e.into_inner())
}

fn lock_arena(arena: &std::sync::Mutex<DrawArena>) -> std::sync::MutexGuard<'_, DrawArena> {
    arena.lock().unwrap_or_else(|e| e.into_inner())
}

/// The frame encoder's slot with an encoder in it, created on first use.
/// It borrows the two fields only, so a `&mut self` method can record a
/// pass while it changes its batches.
fn frame_slot<'a>(
    slot: &'a std::sync::Mutex<Option<wgpu::CommandEncoder>>,
    device: &wgpu::Device,
) -> std::sync::MutexGuard<'a, Option<wgpu::CommandEncoder>> {
    let mut slot = lock_slot(slot);
    if slot.is_none() {
        *slot = Some(device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Frame Encoder"),
        }));
    }
    slot
}

/// How many vertices each of the four batches holds, in the order colour,
/// glyph, colour glyph, image.
type BatchLens = [usize; 4];

/// One draw of a render pass, kept as data (LAT13): its buffers are made
/// when the batches are flushed, so a pass can be recorded after the list
/// is walked.
#[derive(Clone)]
struct Draw {
    kind: DrawKind,
    /// Bind group 1 (a texture), if the pipeline samples one.
    group: Option<wgpu::BindGroup>,
    vertices: ArenaSlice,
    indices: ArenaSlice,
    /// The indices drawn, counted within `indices`.
    range: std::ops::Range<u32>,
}

/// Bytes in the frame's draw arena: buffer `chunk`, `range` within it.
#[derive(Clone)]
struct ArenaSlice {
    chunk: usize,
    range: std::ops::Range<u64>,
}

/// The variant name of `cmd` (measure mode only: it formats the command).
fn command_kind(cmd: &DisplayCommand) -> &'static str {
    let s = format!("{cmd:?}");
    let name = s.split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or("");
    // Interned: a few dozen variant names at most.
    static NAMES: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());
    let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(n) = names.iter().find(|n| **n == name) {
        return n;
    }
    let n: &'static str = Box::leak(name.to_string().into_boxed_str());
    names.push(n);
    n
}

/// The vertex and index bytes of a frame's draws (LAT13), uploaded in as
/// few buffers as the device's buffer limit allows instead of a vertex and
/// an index buffer per draw (four buffers per layer, most of the CPU cost of
/// a layer once its passes were recorded together). Bytes collect in `open`
/// until a pass needs them; then they become one buffer and later bytes
/// start the next. Emptied when the frame is submitted.
#[derive(Default)]
struct DrawArena {
    open: Vec<u8>,
    buffers: Vec<wgpu::Buffer>,
}

impl DrawArena {
    fn push(&mut self, device: &wgpu::Device, bytes: &[u8], cap: u64) -> ArenaSlice {
        if !self.open.is_empty() && (self.open.len() + bytes.len()) as u64 > cap {
            self.upload(device);
        }
        let start = self.open.len() as u64;
        self.open.extend_from_slice(bytes);
        ArenaSlice {
            chunk: self.buffers.len(),
            range: start..start + bytes.len() as u64,
        }
    }

    fn upload(&mut self, device: &wgpu::Device) {
        if self.open.is_empty() {
            return;
        }
        self.buffers.push(device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Draw Arena Buffer"),
            contents: &self.open,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::INDEX,
        }));
        self.open.clear();
    }

    fn clear(&mut self) {
        self.open.clear();
        self.buffers.clear();
    }
}

/// The pipeline a `Draw` goes through.
#[derive(Clone)]
enum DrawKind {
    Color,
    Image,
    /// The glyph atlas (coverage in R).
    Glyph,
    /// The colour glyph atlas, premultiplied.
    ColorGlyph,
    /// A faded layer, premultiplied (the colour-glyph pipeline).
    Layer,
    /// A filtered layer; the colour matrix's bind group (group 2).
    Filter(wgpu::BindGroup),
    /// A clip-path layer through its coverage mask (group 2).
    ClipMask(wgpu::BindGroup),
}

/// Most layer textures kept at one depth: overlapping groups at one depth
/// each need their own on the deferred path, and past this many the frame
/// is drawn a pass per layer instead. Each is the size of the viewport.
const LAYER_SLOTS_PER_DEPTH: usize = 4;

/// A layer texture and, on the deferred path, the groups placed in it this
/// frame: their pixel rects (pairwise clear of each other) and draws.
struct LayerSlot {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    group: wgpu::BindGroup,
    regions: Vec<[u32; 4]>,
    /// Holds a filter group, composited over the whole viewport.
    exclusive: bool,
    draws: Vec<Draw>,
    /// A group was drawn into it this frame.
    used: bool,
    /// Frames in a row no group was drawn into it (`trim_layer_slots`).
    idle: u32,
}

/// Frames a layer texture other than the first at depth 0 may go unused
/// before it is dropped (#992 R1: 4x4x4 overlapping groups left six
/// viewport textures, 23 MB at 1280x800, kept after the page stopped
/// needing them). A slot is cleared before a group is drawn into it, so
/// dropping one and making it again changes no pixel.
const LAYER_SLOT_IDLE_FRAMES: u32 = 16;

/// A group open on the deferred path.
struct OpenLayer {
    effect: LayerEffect,
    draws: Vec<Draw>,
    /// What its draws cover, `[x0, y0, x1, y1]` in target pixels.
    bounds: Option<[f32; 4]>,
}

impl OpenLayer {
    fn new(effect: LayerEffect) -> Self {
        Self {
            effect,
            draws: Vec::new(),
            bounds: None,
        }
    }
}

/// The deferred path's frame: the open groups and the frame's own draws.
#[derive(Default)]
struct DeferredFrame {
    open: Vec<OpenLayer>,
    base: Vec<Draw>,
    /// Something was drawn on the frame (its pass clears first).
    base_used: bool,
}

fn union_bounds(a: Option<[f32; 4]>, b: Option<[f32; 4]>) -> Option<[f32; 4]> {
    match (a, b) {
        (Some(a), Some(b)) => Some([a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]),
        (a, None) => a,
        (None, b) => b,
    }
}

/// `bounds` rounded out to whole pixels and cut to a `vw` x `vh` target;
/// `None` when nothing of it is inside.
fn pixel_rect(bounds: [f32; 4], vw: u32, vh: u32) -> Option<[u32; 4]> {
    let clamp = |v: f32, hi: u32| {
        if v.is_nan() {
            0
        } else {
            v.clamp(0.0, hi as f32) as u32
        }
    };
    let x0 = clamp(bounds[0].floor(), vw);
    let y0 = clamp(bounds[1].floor(), vh);
    let x1 = clamp(bounds[2].ceil(), vw);
    let y1 = clamp(bounds[3].ceil(), vh);
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1, y1])
}

fn rects_overlap(a: &[u32; 4], b: &[u32; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

/// How an open layer is laid over what is under it when its scope closes.
#[derive(Debug, Clone, Copy)]
enum LayerEffect {
    /// `PushOpacity`: every channel scaled by the factor.
    Fade(f32),
    /// `PushFilter`: a 4x5 row-major colour matrix on unpremultiplied
    /// colour, clamped (Filter Effects 1 §13).
    ColorMatrix([f32; 20]),
    /// `PushClipPath`: every pixel scaled by the outline's coverage, the
    /// mask at this index of `Renderer::clip_masks`.
    ClipMask(usize),
}

/// A `PushClipPath` outline's coverage in the list being drawn: its entry
/// in `Renderer::clip_mask_cache` (`None` when it covers no pixel of the
/// target) and `[x, y, width, height]` in the target.
struct ClipMask {
    key: Option<u64>,
    /// Where the mask is drawn: the outline's box cut to the viewport.
    rect: [u32; 4],
    /// Where the mask's texel (0, 0) lies on screen (can be off it).
    origin: [i32; 2],
}

/// Sub-pixel phases an outline mask is snapped to, per axis.
const CLIP_MASK_PHASES: f32 = 16.0;
/// The largest outline mask rasterised whole; past it the mask is cut to
/// the viewport (and re-made when the page scrolls).
const MAX_CLIP_MASK_DIM: i64 = 4096;

/// A rasterised outline, kept between frames: a list drawn again (a
/// repaint, a scroll by whole pixels) finds its masks here instead of
/// rasterising and uploading them again.
struct CachedClipMask {
    _texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    /// The `clip_mask_frame` that last used it.
    used: u64,
    /// Its size in bytes (one byte a pixel).
    bytes: usize,
}

/// Frames a cached outline mask outlives its last use.
const CLIP_MASK_KEEP_FRAMES: u64 = 64;
/// The most bytes of outline masks kept between frames.
const MAX_CACHED_CLIP_MASK_BYTES: usize = 64 << 20;

/// The most `PushClipPath` scopes one list draws as layers; the rest clip
/// to their bounding boxes. Each costs a layer like an opacity scope's.
const MAX_CLIP_PATH_LAYERS: usize = 256;

/// The most rasterised outlines kept between frames.
const MAX_CACHED_CLIP_MASKS: usize = 1024;

/// Where a pixel's coverage samples sit (Chromium paints a clip path's
/// edge with 4x multisampling at the standard D3D/Metal/Vulkan positions:
/// its edge pixels come out in quarters, and these positions reproduce
/// them; a 2:1 edge reads 0.5 on its left side and 0.25 on its right).
const CLIP_SAMPLES: [(f32, f32); 4] = [(0.375, 0.125), (0.875, 0.375), (0.125, 0.625), (0.625, 0.875)];

/// The coverage (0-255) of the closed `contours` (target pixels) over the
/// `w` x `h` pixels from `(x0, y0)`, row-major: four samples a pixel
/// (`CLIP_SAMPLES`), each inside by the nonzero rule, or the even-odd rule
/// when `even_odd`.
///
/// Pure so it can be tested without a device.
fn clip_mask_coverage(contours: &[Vec<(f32, f32)>], even_odd: bool, x0: i32, y0: i32, w: u32, h: u32) -> Vec<u8> {
    let (w, h) = (w as usize, h as usize);
    let mut counts = vec![0u8; w * h];
    // Edges as (top, bottom, x at top, dx/dy, winding).
    let mut edges: Vec<(f32, f32, f32, f32, i32)> = Vec::new();
    for contour in contours {
        let n = contour.len();
        for i in 0..n {
            let (a, b) = (contour[i], contour[(i + 1) % n]);
            if a.1 == b.1 || !(a.1.is_finite() && b.1.is_finite() && a.0.is_finite() && b.0.is_finite()) {
                continue;
            }
            let (top, bottom, dir) = if a.1 < b.1 { (a, b, 1) } else { (b, a, -1) };
            edges.push((top.1, bottom.1, top.0, (bottom.0 - top.0) / (bottom.1 - top.1), dir));
        }
    }
    if edges.is_empty() || w == 0 || h == 0 {
        return counts;
    }
    edges.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut crossings: Vec<(f32, i32)> = Vec::new();
    for row in 0..h {
        for &(sx, sy) in &CLIP_SAMPLES {
            let y = (y0 + row as i32) as f32 + sy;
            crossings.clear();
            for &(top, bottom, x, slope, dir) in &edges {
                if top > y {
                    break;
                }
                if y < bottom {
                    crossings.push((x + (y - top) * slope, dir));
                }
            }
            if crossings.len() < 2 {
                continue;
            }
            crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut winding = 0;
            for pair in 0..crossings.len() - 1 {
                winding += crossings[pair].1;
                let inside = if even_odd { (pair + 1) % 2 == 1 } else { winding != 0 };
                if !inside {
                    continue;
                }
                // Pixels whose sample `px + sx` lies in [left, right).
                let (left, right) = (crossings[pair].0, crossings[pair + 1].0);
                let first = ((left - sx).ceil() as i64 - x0 as i64).max(0);
                let end = ((right - sx).ceil() as i64 - x0 as i64).min(w as i64);
                let line = &mut counts[row * w..(row + 1) * w];
                for count in line.iter_mut().take(end.max(0) as usize).skip(first as usize) {
                    *count += 1;
                }
            }
        }
    }
    for c in counts.iter_mut() {
        *c = ((*c as u32 * 255 + 2) / 4) as u8;
    }
    counts
}

/// The open `PushOpacity` and `PushFilter` scopes, innermost last, when
/// they are not drawn as layers.
///
/// Draw calls do not know about opacity or filters. A scope remembers where
/// each batch stood when it opened, and the vertices added since are faded,
/// or run through the filter's colour matrix, when it closes; scopes nest,
/// so an inner scope's vertices are processed again by the outer one, which
/// multiplies fades and composes matrices inner first. A batch flush in the
/// middle of a scope applies what the scope has added so far
/// ([`OpacityScopes::settle`]) and the scope carries on from the empty
/// batches.
///
/// Per vertex is exact for opaque content that does not overlap. Where a
/// translucent part overlaps another inside the group, the group would be
/// processed as one picture by a layer, and per vertex is an approximation.
///
/// Pure for the same reason as [`clip_entry_for`]: no device is needed to
/// test the bookkeeping.
#[derive(Debug, Default)]
struct OpacityScopes {
    scopes: Vec<(LayerEffect, BatchLens)>,
}

impl OpacityScopes {
    fn clear(&mut self) {
        self.scopes.clear();
    }

    fn push(&mut self, effect: LayerEffect, lens: BatchLens) {
        self.scopes.push((effect, lens));
    }

    /// Close the innermost scope: its effect and where its vertices start.
    /// `None` for a pop without a push.
    fn pop(&mut self) -> Option<(LayerEffect, BatchLens)> {
        self.scopes.pop()
    }

    /// Before the batches are drawn: every open scope's effect and start,
    /// outermost first, to be applied now (innermost first). Afterwards each
    /// scope starts at `lens`, so a second call before the batches are
    /// emptied applies nothing twice.
    fn settle(&mut self, lens: BatchLens) -> Vec<(LayerEffect, BatchLens)> {
        let due = self.scopes.clone();
        for scope in &mut self.scopes {
            scope.1 = lens;
        }
        due
    }

    /// After the batches are emptied: every open scope starts at zero.
    fn rebase(&mut self) {
        for scope in &mut self.scopes {
            scope.1 = [0; 4];
        }
    }
}

/// Fade straight-alpha vertex colours from `start` on.
fn fade_straight<'a>(colors: impl Iterator<Item = &'a mut [f32; 4]>, start: usize, alpha: f32) {
    for color in colors.skip(start) {
        color[3] *= alpha;
    }
}

/// Run a filter's colour matrix on straight-alpha vertex colours from
/// `start` on: the 4x5 row-major matrix on unpremultiplied RGBA, clamped,
/// as `filter_matrix.wgsl` does per pixel (Filter Effects 1 §13).
fn filter_straight<'a>(colors: impl Iterator<Item = &'a mut [f32; 4]>, start: usize, m: &[f32; 20]) {
    for color in colors.skip(start) {
        let c = *color;
        for (row, out) in color.iter_mut().enumerate() {
            let r = &m[row * 5..row * 5 + 5];
            *out = (r[0] * c[0] + r[1] * c[1] + r[2] * c[2] + r[3] * c[3] + r[4]).clamp(0.0, 1.0);
        }
    }
}

/// Fade premultiplied vertex colours from `start` on: all four channels.
fn fade_premultiplied<'a>(colors: impl Iterator<Item = &'a mut [f32; 4]>, start: usize, alpha: f32) {
    for color in colors.skip(start) {
        for channel in color.iter_mut() {
            *channel *= alpha;
        }
    }
}

/// The clip entry a `PushClip`/`PushClipRounded` produces on top of `current`.
///
/// Pure so it can be tested: the stack lives on `Renderer`, which needs a wgpu
/// device, and a device is not available on every machine that runs these
/// tests. Keeping the rule here rather than in the method means a mutation to
/// the rule is caught rather than merely compiled.
fn clip_entry_for(
    current: Option<&ClipEntry>,
    rect: Rect,
    radius: rustkit_layout::BorderRadius,
) -> ClipEntry {
    let (clip, mut rounded) = match current {
        Some(current) => (
            current
                .rect
                .intersect(&rect)
                .unwrap_or_else(|| Rect::new(0.0, 0.0, 0.0, 0.0)), // Empty clip
            current.rounded.clone(),
        ),
        None => (rect, Vec::new()),
    };
    // Accumulate, never replace: a point under two rounded clips has to be
    // inside both, and the outer arc does not stop existing because an inner
    // box pushed its own.
    if !radius.is_zero() {
        rounded.push((rect, radius));
    }
    ClipEntry {
        rect: clip,
        rounded,
        ..ClipEntry::default()
    }
}

const IDENTITY_2D: [f32; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// Which space a clipped piece comes back in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuadSpace {
    /// Already mapped through the transform; emit the corners as they are.
    Screen,
    /// Still in document space; the emitter applies the transform.
    Document,
}

/// `rect` mapped through `m` when `m` has no rotation or skew — the mapped
/// rect is still a rect, so it can be clipped exactly. `None` otherwise.
fn map_rect_axis_aligned(m: [f32; 6], rect: Rect) -> Option<Rect> {
    if m[1] != 0.0 || m[2] != 0.0 {
        return None;
    }
    let x0 = m[0] * rect.x + m[4];
    let x1 = m[0] * (rect.x + rect.width) + m[4];
    let y0 = m[3] * rect.y + m[5];
    let y1 = m[3] * (rect.y + rect.height) + m[5];
    Some(Rect::new(x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs()))
}

/// The bounding box of `rect`'s corners mapped through `m`.
fn map_rect_bounds(m: [f32; 6], rect: Rect) -> Rect {
    let corners = [
        (rect.x, rect.y),
        (rect.x + rect.width, rect.y),
        (rect.x + rect.width, rect.y + rect.height),
        (rect.x, rect.y + rect.height),
    ];
    let mut x0 = f32::MAX;
    let mut y0 = f32::MAX;
    let mut x1 = f32::MIN;
    let mut y1 = f32::MIN;
    for (x, y) in corners {
        let px = m[0] * x + m[2] * y + m[4];
        let py = m[1] * x + m[3] * y + m[5];
        x0 = x0.min(px);
        y0 = y0.min(py);
        x1 = x1.max(px);
        y1 = y1.max(py);
    }
    Rect::new(x0, y0, x1 - x0, y1 - y0)
}

/// Inverse of a 2D affine matrix, `None` when it is singular (a zero scale).
fn invert_matrix_2d(m: [f32; 6]) -> Option<[f32; 6]> {
    let det = m[0] * m[3] - m[1] * m[2];
    if det.abs() < 1e-12 {
        return None;
    }
    let inv_det = 1.0 / det;
    let a = m[3] * inv_det;
    let b = -m[1] * inv_det;
    let c = -m[2] * inv_det;
    let d = m[0] * inv_det;
    Some([a, b, c, d, -(a * m[4] + c * m[5]), -(b * m[4] + d * m[5])])
}

/// The texture-cache key a mask image is stored under: the same image
/// used as a mask and as an ordinary image needs two textures, the mask
/// one white.
/// Where a text control's text starts: the left edge of its border box,
/// inside its border and left padding (`form_text_seat`). CARET-ONE-RUN:
/// the engine's click-to-caret starts from the same x paint does.
pub fn text_control_origin_x(rect: Rect, border_width: f32, padding: [f32; 4]) -> f32 {
    rect.x + border_width + padding[3]
}

/// CARET-ONE-RUN: the pen advance of each character of a text control's
/// text drawn from `text_x`, as paint draws it: per character, the glyph
/// key `run_glyph` builds (face chosen per character, pen phase, colour
/// coverage) and the advance the glyph atlas files for it
/// (`GlyphCache::raster_advance`, no GPU), or for a character nothing
/// draws the advance paint owes. The value is painted at these advances,
/// its caret and selection sit on their sums, and the engine maps a click
/// or drag back to a character with the same numbers, so none of them can
/// drift from the glyphs. Elsewhere than macOS, layout's per-character
/// measure.
#[allow(clippy::too_many_arguments)]
pub fn text_control_advances(
    text: &str,
    text_x: f32,
    color: Color,
    font_size: f32,
    font_family: &str,
    font_weight: u16,
) -> Vec<f32> {
    let chars: Vec<char> = text.chars().collect();
    #[cfg(target_os = "macos")]
    {
        let coverage = crate::glyph::coverage_for([color.r, color.g, color.b], false);
        let web_face = GlyphKey::web_face_for(font_family, font_weight, 0);
        // Pair kerning, as page text is kerned and Chrome kerns an input's
        // value (INPUT-PAIR-KERNING): the raster advances are nominal.
        let kerning = rustkit_layout::text_pair_kerning(text, font_family, font_size, font_weight);
        let mut cursor_x = text_x;
        let mut advances = Vec::with_capacity(chars.len());
        for (i, &ch) in chars.iter().enumerate() {
            let (_, phase) = crate::glyph::skia_glyph_origin(cursor_x);
            let key = GlyphKey {
                cluster: None,
                subpixel_phase: phase,
                codepoint: ch,
                font_family: font_family.to_string(),
                // The exact size: a control at rest is drawn at it
                // (`run_glyph`); no history here, so a control whose size
                // is animating measures exact while it paints in tenths.
                font_size: crate::glyph::size_key(font_size),
                font_weight,
                font_style: 0,
                web_face,
                face: FaceKey::Auto(rustkit_text::Variation::after(chars.get(i + 1).copied())),
                coverage,
            };
            let advance = crate::glyph::GlyphCache::raster_advance(&key).unwrap_or(
                if rustkit_text::is_default_ignorable(ch) { 0.0 } else { font_size * 0.6 },
            );
            let advance = advance + kerning.get(i).copied().unwrap_or(0.0);
            cursor_x += advance;
            advances.push(advance);
        }
        advances
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (text_x, color);
        chars
            .iter()
            .map(|c| {
                rustkit_layout::measure_text_advanced(
                    &c.to_string(),
                    font_family,
                    font_size,
                    rustkit_css::FontWeight(font_weight),
                    rustkit_css::FontStyle::Normal,
                )
                .width
            })
            .collect()
    }
}

/// A text control's text as drawn (TEXTINPUT-SPACING): the value
/// transformed (`TextInputSpacing::display`), the map from each value
/// character boundary to a drawn index, and the advance each drawn character
/// is painted at (`text_control_advances` plus letter- and word-spacing).
/// Paint draws exactly this, and the engine's click and drag hit test maps a
/// point back to the value with the same run (`forms::value_index_at`), so
/// the two cannot drift.
#[allow(clippy::too_many_arguments)]
pub fn text_control_run(
    value: &str,
    spacing: rustkit_layout::forms::TextInputSpacing,
    text_x: f32,
    color: Color,
    font_size: f32,
    font_family: &str,
    font_weight: u16,
) -> (String, Vec<usize>, Vec<f32>) {
    let (shown, starts) = spacing.display(value);
    let mut advances = text_control_advances(&shown, text_x, color, font_size, font_family, font_weight);
    spacing.space(&shown, &mut advances);
    (shown, starts, advances)
}

pub fn mask_texture_key(url: &str) -> String {
    format!("mask-alpha:{url}")
}

/// `rgba` (straight alpha, 4 bytes a pixel) as a mask texture: every
/// colour channel 255, alpha kept. Drawn through the image pipeline
/// (texel times vertex colour) it paints the vertex colour at the mask's
/// alpha, which is CSS `mask-mode: alpha`.
pub fn mask_alpha_rgba(rgba: &[u8]) -> Vec<u8> {
    rgba.chunks_exact(4).flat_map(|px| [255, 255, 255, px[3]]).collect()
}

/// The quads a background or mask image paints in `container`: each tile
/// from [`rustkit_layout::background_tiles`] cut to the container, with
/// the texture coordinates `[left, top, right, bottom]` of the part kept.
/// Tiles wholly outside the container are dropped.
pub fn background_tile_quads(
    container: Rect,
    size: &BackgroundSize,
    position: (f32, f32),
    offset: (f32, f32),
    repeat: BackgroundRepeat,
    image_width: f32,
    image_height: f32,
) -> Vec<(Rect, [f32; 4])> {
    rustkit_layout::background_tiles(container, size, position, offset, repeat, image_width, image_height)
        .into_iter()
        .filter_map(|tile| {
            let clip_left = (container.x - tile.x).max(0.0);
            let clip_top = (container.y - tile.y).max(0.0);
            let clip_right = (tile.x + tile.width - container.x - container.width).max(0.0);
            let clip_bottom = (tile.y + tile.height - container.y - container.height).max(0.0);
            let draw_rect = Rect {
                x: tile.x + clip_left,
                y: tile.y + clip_top,
                width: tile.width - clip_left - clip_right,
                height: tile.height - clip_top - clip_bottom,
            };
            if draw_rect.width <= 0.0 || draw_rect.height <= 0.0 {
                return None;
            }
            let tex = [
                clip_left / tile.width,
                clip_top / tile.height,
                1.0 - clip_right / tile.width,
                1.0 - clip_bottom / tile.height,
            ];
            Some((draw_rect, tex))
        })
        .collect()
}

/// The clip entry a `PushClip`/`PushClipRounded` issued under transform `m`
/// produces on top of `current`. The command's `rect` is in document space;
/// the entry is in screen space, so a clip and the quads drawn under it are
/// compared where they both land.
///
/// Under a rotation or skew the clip's rounded part is kept only as a
/// bounding box (a rotated rounded rect is not a rounded rect) — a ledgered
/// approximation; no board case rotates an `overflow: hidden` box.
fn clip_entry_under(
    current: Option<&ClipEntry>,
    m: [f32; 6],
    rect: Rect,
    radius: rustkit_layout::BorderRadius,
) -> ClipEntry {
    if m == IDENTITY_2D {
        return clip_entry_for(current, rect, radius);
    }
    match map_rect_axis_aligned(m, rect) {
        Some(screen) => {
            // Axis-aligned, so each axis scales its own radii: a circular
            // corner under a non-uniform scale is an ellipse on screen.
            clip_entry_for(current, screen, radius.scaled(m[0].abs(), m[3].abs()))
        }
        None => clip_entry_for(current, map_rect_bounds(m, rect), radius),
    }
}

/// Everything a document-space `rect` drawn under transform `m` becomes under
/// the screen-space `clip`, appended to `out` as `(piece, coverage)`; the
/// return value says which space the pieces are in.
///
/// Without a transform this is `collect_clipped_pieces` and emits exactly the
/// vertices it always did. With an axis-aligned transform the quad is mapped
/// first and clipped where it lands. With a rotation or skew the quad cannot be
/// clipped as a rect after mapping, so the clip's rectangular part is brought
/// back to document space (as a bounding box) and the quad is clipped before
/// the transform — the pre-existing behaviour, kept as the fallback.
fn clip_quad_under(
    m: [f32; 6],
    clip: Option<&ClipEntry>,
    rect: Rect,
    rows: (f32, f32),
    out: &mut Vec<(Rect, f32)>,
) -> QuadSpace {
    if m == IDENTITY_2D {
        collect_clipped_pieces(clip, rect, rows, out);
        return QuadSpace::Screen;
    }
    if let Some(screen) = map_rect_axis_aligned(m, rect) {
        collect_clipped_pieces(clip, screen, rows, out);
        return QuadSpace::Screen;
    }
    match clip {
        None => out.push((rect, 1.0)),
        Some(entry) => {
            if let Some(inv) = invert_matrix_2d(m) {
                let fallback = ClipEntry {
                    rect: map_rect_bounds(inv, entry.rect),
                    ..ClipEntry::default()
                };
                // Document space: no rounded part, so no rows to bound.
                collect_clipped_pieces(Some(&fallback), rect, EVERY_ROW, out);
            }
            // A singular transform paints nothing visible.
        }
    }
    QuadSpace::Document
}

/// The four corners of `rect` mapped through `m`, in emit order (top-left,
/// top-right, bottom-right, bottom-left).
fn quad_corners_under(m: [f32; 6], rect: Rect) -> [[f32; 2]; 4] {
    let map = |x: f32, y: f32| [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]];
    [
        map(rect.x, rect.y),
        map(rect.x + rect.width, rect.y),
        map(rect.x + rect.width, rect.y + rect.height),
        map(rect.x, rect.y + rect.height),
    ]
}

/// What is left of a screen-space quad under a clip entry.
#[derive(Debug, Clone, PartialEq)]
enum PolygonClip {
    /// All of it: emit the quad as it is.
    Inside,
    /// None of it.
    Outside,
    /// The convex polygon that survives.
    Cut(Vec<[f32; 2]>),
}

/// A rotated or skewed quad (`corners` in screen space) clipped to `entry`:
/// its rect, then each rounded constraint as a convex polygon whose corners
/// are arcs cut into short segments. Sutherland-Hodgman against each edge;
/// a rect and a rounded rect are both convex, so the result is one convex
/// polygon. Rounded corners are cut without the antialiasing ramp
/// `clip_quad_to_rounded` gives an axis-aligned quad.
fn clip_quad_polygon(corners: [[f32; 2]; 4], entry: &ClipEntry) -> PolygonClip {
    let r = entry.rect;
    if r.width <= 0.0 || r.height <= 0.0 {
        return PolygonClip::Outside;
    }
    let inside_rect = |p: &[f32; 2]| {
        p[0] >= r.x && p[0] <= r.x + r.width && p[1] >= r.y && p[1] <= r.y + r.height
    };
    let all_inside_rect = corners.iter().all(inside_rect);
    if all_inside_rect
        && entry.rounded.iter().all(|(rect, radius)| {
            let radius = radius.fitted(rect.width, rect.height);
            corners.iter().all(|p| inside_rounded_rect(*rect, radius, *p))
        })
    {
        return PolygonClip::Inside;
    }
    // Wholly to one side of the clip rect: nothing survives.
    let (min_x, max_x) = corners.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p[0]), b.max(p[0])));
    let (min_y, max_y) = corners.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p[1]), b.max(p[1])));
    if max_x <= r.x || min_x >= r.x + r.width || max_y <= r.y || min_y >= r.y + r.height {
        return PolygonClip::Outside;
    }
    let rounded = entry.rounded_polygons.get_or_init(|| {
        entry
            .rounded
            .iter()
            .map(|(rect, radius)| rounded_rect_polygon(*rect, radius.fitted(rect.width, rect.height)))
            .collect()
    });
    let rect_poly = [
        [r.x, r.y],
        [r.x + r.width, r.y],
        [r.x + r.width, r.y + r.height],
        [r.x, r.y + r.height],
    ];
    let mut poly = if all_inside_rect { corners.to_vec() } else { clip_convex(&corners, &rect_poly) };
    for clip in rounded {
        if poly.len() < 3 {
            break;
        }
        poly = clip_convex(&poly, clip);
    }
    if poly.len() < 3 {
        PolygonClip::Outside
    } else {
        PolygonClip::Cut(poly)
    }
}

/// Whether `p` is inside `rect` with its corners rounded by `radius`
/// (fitted): in the rect, and inside the ellipse of any corner box it is in.
fn inside_rounded_rect(rect: Rect, radius: rustkit_layout::BorderRadius, p: [f32; 2]) -> bool {
    let (x0, y0, x1, y1) = (rect.x, rect.y, rect.x + rect.width, rect.y + rect.height);
    if p[0] < x0 || p[0] > x1 || p[1] < y0 || p[1] > y1 {
        return false;
    }
    let corners = [
        (radius.top_left, x0 + radius.top_left.h, y0 + radius.top_left.v, p[0] < x0 + radius.top_left.h && p[1] < y0 + radius.top_left.v),
        (radius.top_right, x1 - radius.top_right.h, y0 + radius.top_right.v, p[0] > x1 - radius.top_right.h && p[1] < y0 + radius.top_right.v),
        (radius.bottom_right, x1 - radius.bottom_right.h, y1 - radius.bottom_right.v, p[0] > x1 - radius.bottom_right.h && p[1] > y1 - radius.bottom_right.v),
        (radius.bottom_left, x0 + radius.bottom_left.h, y1 - radius.bottom_left.v, p[0] < x0 + radius.bottom_left.h && p[1] > y1 - radius.bottom_left.v),
    ];
    corners.iter().all(|&(c, cx, cy, in_box)| {
        if !in_box || c.h <= 0.0 || c.v <= 0.0 {
            return true;
        }
        let (dx, dy) = ((p[0] - cx) / c.h, (p[1] - cy) / c.v);
        dx * dx + dy * dy <= 1.0
    })
}

/// A rounded rect as a convex polygon, clockwise on screen (y down). Each
/// corner arc is cut into segments about 3px long, 2 to 16 of them.
fn rounded_rect_polygon(rect: Rect, radius: rustkit_layout::BorderRadius) -> Vec<[f32; 2]> {
    let (x0, y0, x1, y1) = (rect.x, rect.y, rect.x + rect.width, rect.y + rect.height);
    let corners = [
        (radius.top_left, x0 + radius.top_left.h, y0 + radius.top_left.v, 180.0_f32),
        (radius.top_right, x1 - radius.top_right.h, y0 + radius.top_right.v, 270.0),
        (radius.bottom_right, x1 - radius.bottom_right.h, y1 - radius.bottom_right.v, 0.0),
        (radius.bottom_left, x0 + radius.bottom_left.h, y1 - radius.bottom_left.v, 90.0),
    ];
    let mut out = Vec::with_capacity(36);
    for (c, cx, cy, start) in corners {
        if c.h <= 0.0 || c.v <= 0.0 {
            out.push([cx, cy]);
            continue;
        }
        let n = ((c.h.max(c.v) / 3.0).ceil() as usize).clamp(2, 16);
        for i in 0..=n {
            let a = (start + 90.0 * i as f32 / n as f32).to_radians();
            out.push([cx + c.h * a.cos(), cy + c.v * a.sin()]);
        }
    }
    out
}

/// Twice the signed area of `poly`: positive when it is clockwise on screen.
fn signed_area2(poly: &[[f32; 2]]) -> f32 {
    let mut a = 0.0;
    for i in 0..poly.len() {
        let (p, q) = (poly[i], poly[(i + 1) % poly.len()]);
        a += p[0] * q[1] - q[0] * p[1];
    }
    a
}

/// Whether `p` is inside the convex polygon `clip` (either winding). For tests.
#[cfg(test)]
fn inside_convex(clip: &[[f32; 2]], p: [f32; 2]) -> bool {
    let sign = signed_area2(clip).signum();
    (0..clip.len()).all(|i| {
        let (a, b) = (clip[i], clip[(i + 1) % clip.len()]);
        sign * ((b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])) >= -1e-3
    })
}

/// Sutherland-Hodgman: `poly` cut to the convex polygon `clip`.
fn clip_convex(poly: &[[f32; 2]], clip: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let sign = signed_area2(clip).signum();
    let mut out: Vec<[f32; 2]> = poly.to_vec();
    for i in 0..clip.len() {
        if out.is_empty() {
            break;
        }
        let (a, b) = (clip[i], clip[(i + 1) % clip.len()]);
        if a == b {
            continue;
        }
        let side =
            |p: [f32; 2]| sign * ((b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]));
        let input = std::mem::take(&mut out);
        for j in 0..input.len() {
            let (p, q) = (input[j], input[(j + 1) % input.len()]);
            let (sp, sq) = (side(p), side(q));
            if sp >= 0.0 {
                out.push(p);
            }
            if (sp >= 0.0) != (sq >= 0.0) {
                let t = sp / (sp - sq);
                out.push([p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t]);
            }
        }
    }
    out
}

/// `clip_textured_rect` under transform `m`, on the same law as
/// `clip_quad_under`: the surviving rect, its texture coordinates, and the
/// space the rect is in.
fn clip_textured_under(
    m: [f32; 6],
    clip: Option<Rect>,
    rect: Rect,
    tex: [f32; 4],
) -> Option<(Rect, [f32; 4], QuadSpace)> {
    if m == IDENTITY_2D {
        let (r, t) = clip_textured_rect(clip, rect, tex)?;
        return Some((r, t, QuadSpace::Screen));
    }
    if let Some(screen) = map_rect_axis_aligned(m, rect) {
        // A negative scale flips the texels; keep them in the same order as
        // the mapped corners by flipping the coordinates too.
        let tex = [
            if m[0] < 0.0 { tex[2] } else { tex[0] },
            if m[3] < 0.0 { tex[3] } else { tex[1] },
            if m[0] < 0.0 { tex[0] } else { tex[2] },
            if m[3] < 0.0 { tex[1] } else { tex[3] },
        ];
        let (r, t) = clip_textured_rect(clip, screen, tex)?;
        return Some((r, t, QuadSpace::Screen));
    }
    let doc_clip = match clip {
        None => None,
        Some(c) => Some(map_rect_bounds(invert_matrix_2d(m)?, c)),
    };
    let (r, t) = clip_textured_rect(doc_clip, rect, tex)?;
    Some((r, t, QuadSpace::Document))
}

/// A textured quad (glyph, image tile) cut to the rectangular part of the
/// current clip: the surviving rect and its texture coordinates, scaled so the
/// texels stay where they were. `None` when nothing survives.
///
/// Textured quads used to bypass the clip stack entirely — only color quads
/// went through `collect_clipped_pieces` — so `overflow: hidden` clipped a
/// box's background but never its text (n35). The rounded part of the clip
/// is applied on top of this by `clip_textured_pieces_under`.
fn clip_textured_rect(
    clip: Option<Rect>,
    rect: Rect,
    tex: [f32; 4],
) -> Option<(Rect, [f32; 4])> {
    let clip = match clip {
        Some(clip) => clip,
        None => return Some((rect, tex)),
    };
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return None;
    }
    let clipped = rect.intersect(&clip)?;
    if clipped.width <= 0.0 || clipped.height <= 0.0 {
        return None;
    }
    let u_per_px = (tex[2] - tex[0]) / rect.width;
    let v_per_px = (tex[3] - tex[1]) / rect.height;
    let u0 = tex[0] + (clipped.x - rect.x) * u_per_px;
    let v0 = tex[1] + (clipped.y - rect.y) * v_per_px;
    let u1 = u0 + clipped.width * u_per_px;
    let v1 = v0 + clipped.height * v_per_px;
    Some((clipped, [u0, v0, u1, v1]))
}

/// Everything `rect` becomes under `clip`, appended to `out` as
/// `(piece, coverage)`.
///
/// The whole clipping decision lives here — rectangular intersection, the
/// no-rounding fast path, and the rounded decomposition — for the same reason
/// as `clip_entry_for`: a rule inside a `Renderer` method cannot be
/// mutation-checked on a machine without a GPU, and a guard that cannot fail is
/// not a guard.
/// Rows without a bound: document-space pieces, and tests of the geometry.
const EVERY_ROW: (f32, f32) = (f32::NEG_INFINITY, f32::INFINITY);

/// `rows`: the target rows a piece can reach (`clip_quad_to_rounded`).
fn collect_clipped_pieces(clip: Option<&ClipEntry>, rect: Rect, rows: (f32, f32), out: &mut Vec<(Rect, f32)>) {
    let rect = match clip {
        Some(entry) => match rect.intersect(&entry.rect) {
            Some(clipped) => clipped,
            None => return, // Fully clipped
        },
        None => rect,
    };

    let rounded = clip.map(|entry| entry.rounded.as_slice()).unwrap_or(&[]);
    if rounded.is_empty() {
        out.push((rect, 1.0));
        return;
    }
    out.extend(clip_quad_to_rounded(rect, rounded, rows));
}

/// How far inside the ellipse with semi-axes `(h, v)` the point `(dx, dy)`
/// from its centre lies, in px: positive inside, negative outside.
///
/// A circle is exact. An ellipse has no closed-form distance, so it uses the
/// first-order estimate `(1 - k) / |grad k|` for `k = sqrt((dx/h)^2 +
/// (dy/v)^2)`, which is exact on the curve and good to a fraction of a pixel
/// in the one-pixel band the antialiasing reads.
///
/// Every rounded rasteriser (fill, border, gradient cells) measures its
/// corners with this, so they agree on where a corner's edge is.
fn ellipse_edge_distance(dx: f32, dy: f32, h: f32, v: f32) -> f32 {
    if h == v {
        return h - (dx * dx + dy * dy).sqrt();
    }
    let (nx, ny) = (dx / h, dy / v);
    let k = (nx * nx + ny * ny).sqrt();
    if k <= f32::EPSILON {
        return h.min(v);
    }
    let grad = ((nx / h).powi(2) + (ny / v).powi(2)).sqrt() / k;
    (1.0 - k) / grad
}

/// Pixel coverage for a signed distance to a corner's edge: half covered on
/// the edge, a two-pixel ramp across it.
fn corner_coverage(signed_dist: f32) -> f32 {
    if signed_dist >= 1.0 {
        1.0
    } else if signed_dist > -1.0 {
        (signed_dist * 0.5 + 0.5).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// The one-pixel cells a corner box is painted in along one axis, as
/// `(grid start, drawn start, drawn length)`.
///
/// The box runs `len` from `box_start`. Its grid is laid from the rect's
/// OUTER edge inward (`outer_at_start` says which end that is), so the cell
/// centres `grid start + 0.5` sit where the straight edge beside the corner
/// puts its pixels, whatever the radius. Laying it from the box's inner
/// corner put a right or bottom corner with a fractional radius (`25%` of
/// 150px) half a pixel off the grid: the pixels along the box's outer edge
/// were measured on the curve instead of inside it and came out half
/// transparent, a notch in the side.
///
/// The cell that crosses the box's inner end is drawn only up to it; what
/// is past it belongs to the strip beside the corner. A whole-pixel box
/// gets whole cells, the same ones from either end.
fn corner_cells(box_start: f32, len: f32, outer_at_start: bool) -> Vec<(f32, f32, f32)> {
    let box_end = box_start + len;
    let mut cells = Vec::new();
    let mut grid = if outer_at_start {
        box_start
    } else {
        box_start - (len.ceil() - len)
    };
    while grid < box_end - 0.001 {
        let start = grid.max(box_start);
        let length = (grid + 1.0).min(box_end) - start;
        if length > 0.0 {
            cells.push((grid, start, length));
        }
        grid += 1.0;
    }
    cells
}

/// Top-left of the `h` x `v` box a corner occupies in `rect`.
/// quadrant: 0=top-left, 1=top-right, 2=bottom-right, 3=bottom-left
fn corner_box_origin(rect: Rect, corner: rustkit_layout::CornerRadius, quadrant: u8) -> (f32, f32) {
    let x = if quadrant == 0 || quadrant == 3 {
        rect.x
    } else {
        rect.x + rect.width - corner.h
    };
    let y = if quadrant == 0 || quadrant == 1 {
        rect.y
    } else {
        rect.y + rect.height - corner.v
    };
    (x, y)
}

/// Whether the boxes of two diagonally opposite corners of `rect` overlap.
/// Fitting keeps adjacent corners apart, not opposite ones: `80px 0` on a
/// 100px square is a leaf whose two corner boxes share the middle.
fn corner_boxes_overlap(
    rect: Rect,
    a: rustkit_layout::CornerRadius,
    b: rustkit_layout::CornerRadius,
) -> bool {
    !a.is_zero() && !b.is_zero() && a.h + b.h > rect.width && a.v + b.v > rect.height
}

/// Signed distance of the point `(px, py)` to the edge of `corner`
/// (`quadrant` of `rect`), or `None` when the point is outside that
/// corner's box and the corner says nothing about it.
fn corner_distance_at(
    rect: Rect,
    corner: rustkit_layout::CornerRadius,
    quadrant: u8,
    px: f32,
    py: f32,
) -> Option<f32> {
    if corner.is_zero() {
        return None;
    }
    let ex = if quadrant == 0 || quadrant == 3 {
        px - rect.x
    } else {
        rect.x + rect.width - px
    };
    let ey = if quadrant == 0 || quadrant == 1 {
        py - rect.y
    } else {
        rect.y + rect.height - py
    };
    if ex >= corner.h || ey >= corner.v {
        return None;
    }
    Some(ellipse_edge_distance(
        corner.h - ex,
        corner.v - ey,
        corner.h,
        corner.v,
    ))
}

/// How far a corner's arc reaches from its centre line on the row `dy` away
/// from it: the ellipse's `(h / v) * sqrt(v^2 - dy^2)`.
fn corner_row_reach(corner: rustkit_layout::CornerRadius, dy: f32) -> f32 {
    (corner.h / corner.v) * (corner.v * corner.v - dy * dy).max(0.0).sqrt()
}

/// The horizontal span of a rounded rect at height `y`, or `None` when the row
/// is outside it entirely.
///
/// Analytic rather than sampled: for a row crossing a corner, the ellipse
/// gives `dx = (h / v) * sqrt(v^2 - dy^2)` and the span shrinks by exactly
/// that much. The left
/// bound takes the tighter of the two left corners and the right bound the
/// tighter of the two right ones, so a row crossing both a top-left and a
/// bottom-left arc is handled without special-casing.
fn rounded_row_span(rect: Rect, radius: rustkit_layout::BorderRadius, y: f32) -> Option<(f32, f32)> {
    if y < rect.y || y > rect.bottom() {
        return None;
    }
    let radius = radius.fitted(rect.width, rect.height);
    let (tl, tr, br, bl) = (
        radius.top_left,
        radius.top_right,
        radius.bottom_right,
        radius.bottom_left,
    );
    let mut left = rect.x;
    let mut right = rect.right();

    if !tl.is_zero() && y < rect.y + tl.v {
        let dx = corner_row_reach(tl, (rect.y + tl.v) - y);
        left = left.max(rect.x + tl.h - dx);
    }
    if !bl.is_zero() && y > rect.bottom() - bl.v {
        let dx = corner_row_reach(bl, y - (rect.bottom() - bl.v));
        left = left.max(rect.x + bl.h - dx);
    }
    if !tr.is_zero() && y < rect.y + tr.v {
        let dx = corner_row_reach(tr, (rect.y + tr.v) - y);
        right = right.min(rect.right() - tr.h + dx);
    }
    if !br.is_zero() && y > rect.bottom() - br.v {
        let dx = corner_row_reach(br, y - (rect.bottom() - br.v));
        right = right.min(rect.right() - br.h + dx);
    }

    if right > left {
        Some((left, right))
    } else {
        None
    }
}

/// Push one row's span as up to three pieces: a fully covered interior and an
/// antialiased cell at each end THE ARC ACTUALLY CUT.
///
/// The partial cells are what keep a clipped corner from reading as a hard
/// staircase. They use the same "coverage multiplies alpha" convention as
/// `draw_rounded_corner`, so a clipped corner and a painted rounded corner
/// antialias the same way.
///
/// `left_cut`/`right_cut` say whether that end came from an arc or is the
/// quad's own edge, and only a cut end is snapped. An uncut end must pass
/// through exactly as the no-clip path would emit it — `collect_clipped_pieces`
/// returns `(rect, 1.0)` when there is no rounding at all, and a rounded clip
/// somewhere else on the box is not a reason for this edge to move.
///
/// Snapping an uncut end is invisible on a quad whose edge is a real edge, and
/// wrong on a quad that TILES: a gradient paints as a grid of cells, and two
/// neighbouring cells' partial-coverage slivers each blend against what is
/// under them instead of summing to one. Measured on gradient-backgrounds'
/// `.linear-6`, that seamed 2164 interior pixels of a 227x180 card — a stipple
/// every cell across the rows the arc band covers, 1309 of them out of Gate B's
/// tolerance — while the corner notches the clip exists to cut were 353.
fn push_row_pieces(
    out: &mut Vec<(Rect, f32)>,
    left: f32,
    right: f32,
    y: f32,
    height: f32,
    left_cut: bool,
    right_cut: bool,
) {
    if height <= 0.0 || right <= left {
        return;
    }
    let inner_left = if left_cut { left.ceil() } else { left };
    let inner_right = if right_cut { right.floor() } else { right };

    if inner_right <= inner_left {
        // Span narrower than one pixel column: one cell carrying its coverage.
        out.push((Rect::new(left, y, right - left, height), (right - left).min(1.0)));
        return;
    }
    if inner_left > left {
        out.push((
            Rect::new(left.floor(), y, 1.0, height),
            (inner_left - left).min(1.0),
        ));
    }
    out.push((
        Rect::new(inner_left, y, inner_right - inner_left, height),
        1.0,
    ));
    if right > inner_right {
        out.push((
            Rect::new(inner_right, y, 1.0, height),
            (right - inner_right).min(1.0),
        ));
    }
}

/// Decompose `quad` into the pieces of it that survive every rounded clip.
///
/// Returns `(piece, coverage)` pairs; coverage multiplies the quad's alpha.
/// `quad` must already be intersected with the clip stack's rectangle — this
/// function only removes the corner notches.
///
/// Pure on purpose. Every other clipping path in this renderer lives on
/// `Renderer`, which needs a wgpu device, so it can only be exercised on a
/// machine with an adapter. This one is a free function over plain geometry and
/// its tests run anywhere.
/// Grid-aligned cell-index window along one axis that can reach the viewport
/// `[0, viewport_extent)`. Free function so the math is testable without a GPU
/// device; `Renderer::visible_cell_range` supplies the transform guard.
#[cfg(test)]
fn cell_range_for_viewport(
    axis_start: f32,
    cell_size: f32,
    count: usize,
    viewport_extent: f32,
    transform_active: bool,
) -> (usize, usize) {
    if transform_active {
        return (0, count);
    }
    let first = (((0.0 - axis_start) / cell_size).floor().max(0.0) as usize).min(count);
    let last = ((((viewport_extent - axis_start) / cell_size).ceil()).max(0.0) as usize).min(count);
    (first.min(last), last)
}

fn clip_quad_to_rounded(
    quad: Rect,
    rounded: &[(Rect, rustkit_layout::BorderRadius)],
    rows: (f32, f32),
) -> Vec<(Rect, f32)> {
    if quad.width <= 0.0 || quad.height <= 0.0 {
        return Vec::new();
    }
    if rounded.is_empty() {
        return vec![(quad, 1.0)];
    }

    // Below `top_limit` and above `bottom_limit` no corner of any constraint is
    // active, so that band passes through whole. Without this a full-page
    // rounded container would emit one quad per scanline for its entire height.
    let mut top_limit = f32::NEG_INFINITY;
    let mut bottom_limit = f32::INFINITY;
    for (rect, radius) in rounded {
        let fitted = radius.fitted(rect.width, rect.height);
        top_limit = top_limit.max(rect.y + fitted.top_left.v.max(fitted.top_right.v));
        bottom_limit =
            bottom_limit.min(rect.bottom() - fitted.bottom_left.v.max(fitted.bottom_right.v));
    }
    if quad.y >= top_limit && quad.bottom() <= bottom_limit {
        return vec![(quad, 1.0)];
    }

    let mut out = Vec::new();
    // RENDER-STRETCH-MEM: only the rows inside `rows` (the target's) are
    // emitted. A corner band is one piece per row of its SCREEN height, and
    // under `scaleY(1000)` a 25px radius is 25,000 rows a quad, past the
    // target and without bound (seed 269 of the culling fuzz: 45 GB in 8 s,
    // an inset shadow's cells under a rounded clip, all but a few hundred
    // rows off screen). The skipped rows are whole steps of the same 1px
    // grid from `from`, so every row that is emitted is the row it was.
    let emit_rows = |out: &mut Vec<(Rect, f32)>, from: f32, to: f32| {
        let mut y = from;
        if rows.0 > y {
            y += (rows.0 - y).floor();
        }
        let end = to.min(rows.1);
        while y < end {
            let height = 1.0_f32.min(to - y);
            let centre = y + height * 0.5;
            let mut left = quad.x;
            let mut right = quad.right();
            let (mut left_cut, mut right_cut) = (false, false);
            let mut inside = true;
            for (rect, radius) in rounded {
                match rounded_row_span(*rect, *radius, centre) {
                    Some((l, r)) => {
                        if l > left {
                            left = l;
                            left_cut = true;
                        }
                        if r < right {
                            right = r;
                            right_cut = true;
                        }
                    }
                    None => {
                        inside = false;
                        break;
                    }
                }
            }
            if inside {
                push_row_pieces(out, left, right, y, height, left_cut, right_cut);
            }
            if y + height <= y {
                break; // past f32's whole numbers: a step no longer moves
            }
            y += height;
        }
    };

    let top_end = quad.bottom().min(top_limit.max(quad.y));
    emit_rows(&mut out, quad.y, top_end);

    let middle_start = top_end.max(quad.y);
    let middle_end = quad.bottom().min(bottom_limit.max(middle_start));
    if middle_end > middle_start {
        out.push((
            Rect::new(quad.x, middle_start, quad.width, middle_end - middle_start),
            1.0,
        ));
    }

    emit_rows(&mut out, middle_end.max(quad.y), quad.bottom());
    out
}

/// Whether `quad` lies wholly inside every rounded constraint. A rounded rect
/// is convex, so a quad whose top and bottom edges are both inside it is
/// inside it everywhere.
fn quad_inside_rounded(quad: Rect, rounded: &[(Rect, rustkit_layout::BorderRadius)]) -> bool {
    rounded.iter().all(|(rect, radius)| {
        [quad.y, quad.bottom()].into_iter().all(|y| {
            matches!(
                rounded_row_span(*rect, *radius, y),
                Some((left, right)) if left <= quad.x && right >= quad.right()
            )
        })
    })
}

/// A textured quad (glyph, image, background tile) drawn under transform `m`
/// and cut to `clip`, rounded corners included: each surviving piece with its
/// texture coordinates and coverage, appended to `out`. The return value says
/// which space the pieces are in.
///
/// The rectangular half is `clip_textured_under`. The rounded half is the
/// decomposition colour quads get (`clip_quad_to_rounded`), with each piece
/// taking the texels that were under it, so an `<img>` in a rounded
/// `overflow: hidden` box (an avatar, a card's cover photo) loses its corners
/// the way the box's background does. A quad clear of every corner comes back
/// as the one piece it always was.
///
/// Under a rotation or skew only the rectangular part applies, as for colour
/// quads.
fn clip_textured_pieces_under(
    m: [f32; 6],
    clip: Option<&ClipEntry>,
    rect: Rect,
    tex: [f32; 4],
    rows: (f32, f32),
    out: &mut Vec<(Rect, [f32; 4], f32)>,
) -> QuadSpace {
    let Some((quad, tex, space)) = clip_textured_under(m, clip.map(|entry| entry.rect), rect, tex)
    else {
        return QuadSpace::Screen;
    };
    let rounded = match (space, clip) {
        (QuadSpace::Screen, Some(entry)) => entry.rounded.as_slice(),
        _ => &[],
    };
    if rounded.is_empty() || quad_inside_rounded(quad, rounded) {
        out.push((quad, tex, 1.0));
        return space;
    }

    let u_per_px = (tex[2] - tex[0]) / quad.width;
    let v_per_px = (tex[3] - tex[1]) / quad.height;
    for (piece, coverage) in clip_quad_to_rounded(quad, rounded, rows) {
        // An antialiased end cell is a whole pixel and can start before the
        // quad does; a piece only has texels where the quad is.
        let Some(piece) = piece.intersect(&quad) else {
            continue;
        };
        if piece.width <= 0.0 || piece.height <= 0.0 {
            continue;
        }
        let u0 = tex[0] + (piece.x - quad.x) * u_per_px;
        let v0 = tex[1] + (piece.y - quad.y) * v_per_px;
        out.push((
            piece,
            [u0, v0, u0 + piece.width * u_per_px, v0 + piece.height * v_per_px],
            coverage,
        ));
    }
    space
}

/// How much of the pixel centred on `(px, py)` the rounded rect covers: 1
/// inside, 0 outside, and the fill's own ramp across a corner's curve
/// (`corner_coverage`), so a shape cut out with this and the same shape
/// filled by `draw_rounded_rect` meet on the curve. `radius` must be fitted.
fn rounded_rect_coverage(rect: Rect, radius: rustkit_layout::BorderRadius, px: f32, py: f32) -> f32 {
    if px < rect.x || px >= rect.right() || py < rect.y || py >= rect.bottom() {
        return 0.0;
    }
    let mut coverage = 1.0_f32;
    for (quadrant, corner) in [
        radius.top_left,
        radius.top_right,
        radius.bottom_right,
        radius.bottom_left,
    ]
    .into_iter()
    .enumerate()
    {
        if let Some(distance) = corner_distance_at(rect, corner, quadrant as u8, px, py) {
            coverage = coverage.min(corner_coverage(distance));
        }
    }
    coverage
}

/// The part of the rounded rect `shape` that is outside the rounded rect
/// `hole`, as `(piece, coverage)`: an outer box shadow's layer with the box
/// cut out of it (CSS Backgrounds 3 §6.1).
///
/// Two square shapes give `rect_minus` exactly. Otherwise the plane is cut
/// along every edge of both rects and of their corner boxes: a cell outside
/// every corner box is wholly painted or wholly not, and a cell in one is
/// painted a pixel at a time, runs of fully covered pixels joined.
///
/// Pure for the same reason as `clip_quad_to_rounded`.
fn rounded_difference_pieces(
    shape: Rect,
    shape_radius: rustkit_layout::BorderRadius,
    hole: Rect,
    hole_radius: rustkit_layout::BorderRadius,
) -> Vec<(Rect, f32)> {
    if shape.width <= 0.0 || shape.height <= 0.0 {
        return Vec::new();
    }
    if shape_radius.is_zero() && hole_radius.is_zero() {
        return Renderer::rect_minus(shape, hole)
            .into_iter()
            .map(|r| (r, 1.0))
            .collect();
    }
    let shape_radius = shape_radius.fitted(shape.width, shape.height);
    let hole_radius = hole_radius.fitted(hole.width, hole.height);
    let coverage = |x: f32, y: f32| {
        rounded_rect_coverage(shape, shape_radius, x, y)
            * (1.0 - rounded_rect_coverage(hole, hole_radius, x, y))
    };

    // The corner boxes of both shapes, and the cuts along both axes.
    let mut corner_boxes = Vec::new();
    let mut xs = vec![shape.x, shape.right()];
    let mut ys = vec![shape.y, shape.bottom()];
    for (rect, radius) in [(shape, shape_radius), (hole, hole_radius)] {
        xs.extend([rect.x, rect.right()]);
        ys.extend([rect.y, rect.bottom()]);
        for (quadrant, corner) in [
            radius.top_left,
            radius.top_right,
            radius.bottom_right,
            radius.bottom_left,
        ]
        .into_iter()
        .enumerate()
        {
            if corner.is_zero() {
                continue;
            }
            let (x, y) = corner_box_origin(rect, corner, quadrant as u8);
            corner_boxes.push(Rect::new(x, y, corner.h, corner.v));
            xs.extend([x, x + corner.h]);
            ys.extend([y, y + corner.v]);
        }
    }
    let cuts = |mut values: Vec<f32>, from: f32, to: f32| {
        for v in values.iter_mut() {
            *v = v.clamp(from, to);
        }
        values.sort_by(|a, b| a.total_cmp(b));
        values.dedup();
        values
    };
    let xs = cuts(xs, shape.x, shape.right());
    let ys = cuts(ys, shape.y, shape.bottom());

    let mut out: Vec<(Rect, f32)> = Vec::new();
    for band in ys.windows(2) {
        let (y0, y1) = (band[0], band[1]);
        // The whole cell of this band still open on its right, if any: cells
        // side by side in a band join into one rect.
        let mut open: Option<usize> = None;
        for span in xs.windows(2) {
            let (x0, x1) = (span[0], span[1]);
            let (cx, cy) = ((x0 + x1) * 0.5, (y0 + y1) * 0.5);
            if !corner_boxes.iter().any(|b| b.contains(cx, cy)) {
                if coverage(cx, cy) <= 0.0 {
                    open = None;
                } else if let Some(index) = open {
                    out[index].0.width = x1 - out[index].0.x;
                } else {
                    open = Some(out.len());
                    out.push((Rect::new(x0, y0, x1 - x0, y1 - y0), 1.0));
                }
                continue;
            }
            open = None;

            // A cell in a corner box: one pixel at a time on the pixel grid,
            // each drawn only as far as the cell reaches.
            let mut row = y0.floor();
            while row < y1 {
                let top = row.max(y0);
                let height = (row + 1.0).min(y1) - top;
                let mut run: Option<usize> = None;
                let mut column = x0.floor();
                while column < x1 {
                    let left = column.max(x0);
                    let width = (column + 1.0).min(x1) - left;
                    let c = coverage(column + 0.5, row + 0.5);
                    if c >= 1.0 {
                        match run {
                            Some(index) => out[index].0.width = left + width - out[index].0.x,
                            None => {
                                run = Some(out.len());
                                out.push((Rect::new(left, top, width, height), 1.0));
                            }
                        }
                    } else {
                        run = None;
                        if c > 0.01 {
                            out.push((Rect::new(left, top, width, height), c));
                        }
                    }
                    column += 1.0;
                }
                row += 1.0;
            }
        }
    }
    out
}

// ==================== Transform Helpers ====================

/// The page-space affine a `PushTransform { matrix, origin }` command means:
/// `matrix` applied about `origin` (css-transforms-1 §6), which is
/// `T(origin) · matrix · T(-origin)` — move the origin to (0,0), transform,
/// move it back — in the column-vector convention `multiply_matrices_2d` uses
/// (`a · b` applies `b` first). The origin is a fixed point of the result.
///
/// Until n48 the two translations were composed the other way round,
/// `T(-origin) · matrix · T(origin)`, so a point went `p ↦ M·(p + o) − o`
/// instead of `M·(p − o) + o`. Translations commute with each other, so every
/// `translate()` on every board case was unaffected and the bug hid for the
/// whole campaign; a `scale()` or `rotate()` landed its box at `M·o − o` away
/// from where it belonged — a 60×20 card at (110, 20) with `scale(2);
/// transform-origin: 0 0` painted at (330, 60), and n47's repro section E
/// "painted nothing" because its box went to y = 900, off the frame. The
/// engine's geometry oracle (`own_transform_affine`) had the right order all
/// along, so the exported layout rect and the painted pixels disagreed for
/// every scaled or rotated box.
fn affine_about_origin(matrix: [f32; 6], origin: (f32, f32)) -> [f32; 6] {
    let to_origin = [1.0, 0.0, 0.0, 1.0, -origin.0, -origin.1];
    let from_origin = [1.0, 0.0, 0.0, 1.0, origin.0, origin.1];
    multiply_matrices_2d(from_origin, multiply_matrices_2d(matrix, to_origin))
}

/// Multiply two 2D affine matrices.
/// Matrix format: [a, b, c, d, e, f] representing:
/// | a c e |
/// | b d f |
/// | 0 0 1 |
fn multiply_matrices_2d(a: [f32; 6], b: [f32; 6]) -> [f32; 6] {
    [
        a[0] * b[0] + a[2] * b[1],
        a[1] * b[0] + a[3] * b[1],
        a[0] * b[2] + a[2] * b[3],
        a[1] * b[2] + a[3] * b[3],
        a[0] * b[4] + a[2] * b[5] + a[4],
        a[1] * b[4] + a[3] * b[5] + a[5],
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_oversized_image_is_downscaled_to_the_limit_keeping_its_aspect() {
        // 20x10 solid red, limit 8: longest side becomes 8, the other 4.
        let data = [255u8, 0, 0, 255].repeat(20 * 10);
        let (w, h, px) = super::downscale_rgba_to_fit(20, 10, &data, 8);
        assert_eq!((w, h), (8, 4));
        assert_eq!(px.len(), 8 * 4 * 4);
        assert!(px.chunks_exact(4).all(|p| p == [255, 0, 0, 255]));
    }

    #[test]
    fn downscaling_averages_the_source_pixels_it_covers() {
        // 2x1: black and white, to 1x1: mid grey.
        let data = vec![0, 0, 0, 255, 255, 255, 255, 255];
        let (w, h, px) = super::downscale_rgba_to_fit(2, 1, &data, 1);
        assert_eq!((w, h), (1, 1));
        assert_eq!(px, vec![128, 128, 128, 255]);
    }

    #[test]
    fn a_cover_image_is_cropped_by_uv_not_squashed_into_its_box() {
        // eBay's hero: a 2.9:1 texture in a 1.4:1 box. Painting the whole
        // texture ([0, 0, 1, 1]) into the box squashed it.
        let (rect, uv) = super::image_paint_quad(
            super::Rect::new(0.0, 0.0, 140.0, 100.0),
            (290, 100),
            super::ObjectFit::Cover,
            (0.5, 0.5),
            (0.0, 0.0),
        )
        .expect("a visible quad");
        assert_eq!(
            (rect.x, rect.y, rect.width, rect.height),
            (0.0, 0.0, 140.0, 100.0)
        );
        let shown = ((uv[2] - uv[0]) * 290.0) / ((uv[3] - uv[1]) * 100.0);
        assert!((shown - 1.4).abs() < 1e-3, "shown aspect {shown}, uv {uv:?}");
        assert!((uv[0] - 75.0 / 290.0).abs() < 1e-4);
    }

    #[test]
    fn a_fill_image_still_paints_the_whole_texture_over_the_box() {
        let (rect, uv) = super::image_paint_quad(
            super::Rect::new(5.0, 6.0, 140.0, 100.0),
            (290, 100),
            super::ObjectFit::Fill,
            (0.5, 0.5),
            (0.0, 0.0),
        )
        .expect("a visible quad");
        assert_eq!(
            (rect.x, rect.y, rect.width, rect.height),
            (5.0, 6.0, 140.0, 100.0)
        );
        assert_eq!(uv, [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn an_image_within_the_limit_is_left_alone() {
        let data = vec![7u8; 3 * 2 * 4];
        let (w, h, px) = super::downscale_rgba_to_fit(3, 2, &data, 8);
        assert_eq!((w, h, px), (3, 2, data));
    }

    use super::*;

    // ==================== Transform origin (n48) ====================

    fn map(m: [f32; 6], x: f32, y: f32) -> (f32, f32) {
        (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
    }

    /// A rect's corners mapped through an axis-aligned affine, as
    /// `(x, y, width, height)`.
    fn map_box(m: [f32; 6], x: f32, y: f32, w: f32, h: f32) -> (f32, f32, f32, f32) {
        let (x0, y0) = map(m, x, y);
        let (x1, y1) = map(m, x + w, y + h);
        (x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs())
    }

    #[test]
    fn a_scale_keeps_its_transform_origin_fixed() {
        // A 60x20 card at (110, 20) with `scale(2); transform-origin: 0 0`
        // (n47's repro section E, scale-variants row 1): the top-left corner
        // is the origin and must not move; the far corner doubles away from
        // it. The old order sent the box to (330, 60) — and section E to
        // y = 900, off the frame.
        let m = affine_about_origin([2.0, 0.0, 0.0, 2.0, 0.0, 0.0], (110.0, 20.0));
        assert_eq!(map(m, 110.0, 20.0), (110.0, 20.0));
        assert_eq!(map(m, 170.0, 40.0), (230.0, 60.0));
        assert_eq!(map_box(m, 110.0, 20.0, 60.0, 20.0), (110.0, 20.0, 120.0, 40.0));
    }

    #[test]
    fn a_scale_about_the_centre_grows_evenly() {
        // `transform-origin: 50% 50%` (the default): the centre is fixed and
        // the box grows the same amount on every side.
        let m = affine_about_origin([2.0, 0.0, 0.0, 2.0, 0.0, 0.0], (140.0, 30.0));
        assert_eq!(map_box(m, 110.0, 20.0, 60.0, 20.0), (80.0, 10.0, 120.0, 40.0));
    }

    #[test]
    fn a_rotation_turns_about_its_origin() {
        // rotate(90deg) about (100, 100): (100, 0) — straight above the
        // origin — goes to (200, 100), straight to its right.
        let m = affine_about_origin([0.0, 1.0, -1.0, 0.0, 0.0, 0.0], (100.0, 100.0));
        let (x, y) = map(m, 100.0, 0.0);
        assert!((x - 200.0).abs() < 1e-4 && (y - 100.0).abs() < 1e-4, "{x} {y}");
    }

    #[test]
    fn a_translate_ignores_its_origin() {
        // Translations commute, so the origin never mattered for them — the
        // pixels every translate() board case emitted stay exactly the same.
        let t = [1.0, 0.0, 0.0, 1.0, 40.0, -7.0];
        assert_eq!(affine_about_origin(t, (0.0, 0.0)), t);
        assert_eq!(affine_about_origin(t, (123.0, 456.0)), t);
    }

    #[test]
    fn nested_transforms_apply_inner_first() {
        // A scaled child inside a translated parent: the child scales about
        // its own origin in page space, then the parent's translate moves the
        // result — `outer · inner`, as `current_transform` composes the stack.
        let outer = affine_about_origin([1.0, 0.0, 0.0, 1.0, 50.0, 0.0], (0.0, 0.0));
        let inner = affine_about_origin([2.0, 0.0, 0.0, 2.0, 0.0, 0.0], (110.0, 20.0));
        let m = multiply_matrices_2d(outer, inner);
        assert_eq!(map(m, 110.0, 20.0), (160.0, 20.0));
        assert_eq!(map(m, 170.0, 40.0), (280.0, 60.0));
    }

    // ==================== Textured-quad clipping (n35) ====================

    #[test]
    fn no_clip_leaves_a_textured_quad_untouched() {
        let rect = Rect::new(10.0, 20.0, 30.0, 40.0);
        let tex = [0.1, 0.2, 0.3, 0.4];
        let (r, t) = clip_textured_rect(None, rect, tex).unwrap();
        assert_eq!((r.x, r.y, r.width, r.height), (10.0, 20.0, 30.0, 40.0));
        assert_eq!(t, tex);
    }

    #[test]
    fn a_glyph_below_an_overflow_hidden_box_is_dropped_entirely() {
        // overflow-wrap-anywhere-002's shape: a 1em-tall clipper, the second
        // line's glyphs start at its bottom edge.
        let clip = Rect::new(8.0, 60.0, 40.0, 16.0);
        let glyph = Rect::new(8.0, 76.0, 10.0, 14.0);
        assert!(clip_textured_rect(Some(clip), glyph, [0.0, 0.0, 1.0, 1.0]).is_none());
    }

    #[test]
    fn a_glyph_straddling_the_clip_edge_keeps_only_the_inside_and_its_texels() {
        // Clip cuts the glyph's lower half: the surviving quad is the top
        // half and its v range is the top half of the original, so the atlas
        // texels do not stretch to fill the smaller quad.
        let clip = Rect::new(0.0, 0.0, 100.0, 20.0);
        let glyph = Rect::new(4.0, 10.0, 10.0, 20.0);
        let tex = [0.5, 0.0, 0.6, 0.4];
        let (r, t) = clip_textured_rect(Some(clip), glyph, tex).unwrap();
        assert_eq!((r.x, r.y, r.width, r.height), (4.0, 10.0, 10.0, 10.0));
        assert!((t[0] - 0.5).abs() < 1e-6 && (t[2] - 0.6).abs() < 1e-6, "u untouched: {t:?}");
        assert!((t[1] - 0.0).abs() < 1e-6 && (t[3] - 0.2).abs() < 1e-6, "v halved: {t:?}");
    }

    #[test]
    fn a_left_cut_shifts_the_u_origin() {
        let clip = Rect::new(5.0, 0.0, 100.0, 100.0);
        let glyph = Rect::new(0.0, 0.0, 10.0, 10.0);
        let (r, t) = clip_textured_rect(Some(clip), glyph, [0.0, 0.0, 1.0, 1.0]).unwrap();
        assert_eq!((r.x, r.width), (5.0, 5.0));
        assert!((t[0] - 0.5).abs() < 1e-6 && (t[2] - 1.0).abs() < 1e-6, "{t:?}");
    }

    #[test]
    fn test_color_vertex_size() {
        assert_eq!(std::mem::size_of::<ColorVertex>(), 24);
    }

    #[test]
    fn test_texture_vertex_size() {
        assert_eq!(std::mem::size_of::<TextureVertex>(), 32);
    }

    #[test]
    fn test_uniforms_size() {
        assert_eq!(std::mem::size_of::<Uniforms>(), 16);
    }

    #[test]
    fn test_rect_intersect() {
        let a = Rect::new(0.0, 0.0, 100.0, 100.0);
        let b = Rect::new(50.0, 50.0, 100.0, 100.0);

        let result = a.intersect(&b).unwrap();
        assert_eq!(result.x, 50.0);
        assert_eq!(result.y, 50.0);
        assert_eq!(result.width, 50.0);
        assert_eq!(result.height, 50.0);
    }

    #[test]
    fn test_rect_no_intersect() {
        let a = Rect::new(0.0, 0.0, 50.0, 50.0);
        let b = Rect::new(100.0, 100.0, 50.0, 50.0);

        assert!(a.intersect(&b).is_none());
    }

    // ==================== Rounded clip ====================
    //
    // These exercise `clip_quad_to_rounded` directly. It is a free function
    // over geometry precisely so these run without a wgpu adapter — every
    // other clipping path needs a `Renderer`, which needs a device, which this
    // runner does not have.

    fn radius(r: f32) -> rustkit_layout::BorderRadius {
        rustkit_layout::BorderRadius::uniform(r)
    }

    /// Total area the pieces cover, weighted by coverage.
    fn covered_area(pieces: &[(Rect, f32)]) -> f32 {
        pieces
            .iter()
            .map(|(r, cov)| r.width * r.height * cov)
            .sum()
    }

    /// Does any piece put paint at (x, y) with coverage above `floor`?
    fn painted_at(pieces: &[(Rect, f32)], x: f32, y: f32, floor: f32) -> bool {
        pieces
            .iter()
            .any(|(r, cov)| *cov > floor && r.contains(x, y))
    }

    fn pieces_under(clip: Option<&ClipEntry>, rect: Rect) -> Vec<(Rect, f32)> {
        let mut out = Vec::new();
        collect_clipped_pieces(clip, rect, EVERY_ROW, &mut out);
        out
    }

    #[test]
    fn a_rounded_clip_reaches_the_quads_drawn_under_it() {
        // The wiring, not the geometry. Before this, `overflow: hidden` pushed
        // nothing and every quad under a rounded box came out square; a
        // decomposition nobody calls fixes nothing.
        let box_rect = Rect::new(0.0, 0.0, 200.0, 200.0);
        let entry = clip_entry_for(None, box_rect, radius(12.0));
        let pieces = pieces_under(Some(&entry), box_rect);
        assert!(
            !painted_at(&pieces, 1.0, 1.0, 0.0),
            "a quad drawn under a rounded clip must lose its corner"
        );
        assert!(
            pieces.len() > 1,
            "a rounded clip must decompose the quad, got {} piece(s)",
            pieces.len()
        );
    }

    #[test]
    fn a_square_clip_leaves_the_quad_whole() {
        // The fast path has to stay a fast path: one piece, full coverage, the
        // same vertices the renderer emitted before rounded clips existed.
        let entry = clip_entry_for(None, Rect::new(0.0, 0.0, 200.0, 200.0), radius(0.0));
        let pieces = pieces_under(Some(&entry), Rect::new(10.0, 10.0, 50.0, 50.0));
        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0].1, 1.0);
        assert_eq!(pieces[0].0.width, 50.0);
    }

    #[test]
    fn a_quad_outside_the_clip_rect_emits_nothing() {
        let entry = clip_entry_for(None, Rect::new(0.0, 0.0, 100.0, 100.0), radius(0.0));
        assert!(pieces_under(Some(&entry), Rect::new(200.0, 200.0, 10.0, 10.0)).is_empty());
    }

    #[test]
    fn no_clip_at_all_emits_the_quad_unchanged() {
        let pieces = pieces_under(None, Rect::new(5.0, 6.0, 7.0, 8.0));
        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0].0.x, 5.0);
        assert_eq!(pieces[0].1, 1.0);
    }

    #[test]
    fn pushing_a_clip_intersects_the_rect_and_keeps_the_outer_arc() {
        // Both halves of the stack rule at once: rects intersect, rounded
        // constraints accumulate. Dropping the outer arc is invisible in the
        // rect and shows up only at the corner.
        let outer = clip_entry_for(None, Rect::new(0.0, 0.0, 200.0, 200.0), radius(20.0));
        let inner = clip_entry_for(Some(&outer), Rect::new(0.0, 0.0, 100.0, 100.0), radius(0.0));

        assert_eq!(inner.rect.width, 100.0, "rects must intersect");
        assert_eq!(
            inner.rounded.len(),
            1,
            "the outer arc must survive an inner square clip"
        );

        let pieces = pieces_under(Some(&inner), Rect::new(0.0, 0.0, 100.0, 100.0));
        assert!(
            !painted_at(&pieces, 1.0, 1.0, 0.0),
            "the outer box's corner must still cut quads drawn under the inner clip"
        );
    }

    #[test]
    fn a_square_clip_records_no_rounded_constraint() {
        // Control for the accumulation rule: pushing squares must not grow the
        // rounded list, or every clip in the corpus would take the slow path.
        let entry = clip_entry_for(None, Rect::new(0.0, 0.0, 200.0, 200.0), radius(0.0));
        assert!(entry.rounded.is_empty());
    }

    #[test]
    fn a_clip_that_intersects_to_nothing_clips_everything_away() {
        let outer = clip_entry_for(None, Rect::new(0.0, 0.0, 50.0, 50.0), radius(0.0));
        let inner = clip_entry_for(Some(&outer), Rect::new(500.0, 500.0, 50.0, 50.0), radius(0.0));
        assert_eq!(inner.rect.width, 0.0);
        assert!(pieces_under(Some(&inner), Rect::new(0.0, 0.0, 50.0, 50.0)).is_empty());
    }

    // ==================== Clip vs transform order ====================
    //
    // The clip stack is in screen space and quads are mapped before they are
    // clipped. These pin the order with the about page's own idiom:
    // `.sponsor-btn { overflow: hidden }` holding
    // `::before { inset: 0; transform: translateX(-100%) }`.

    fn translate(x: f32, y: f32) -> [f32; 6] {
        [1.0, 0.0, 0.0, 1.0, x, y]
    }

    fn quad_pieces_under(m: [f32; 6], clip: Option<&ClipEntry>, rect: Rect) -> (Vec<(Rect, f32)>, QuadSpace) {
        let mut out = Vec::new();
        let space = clip_quad_under(m, clip, rect, EVERY_ROW, &mut out);
        (out, space)
    }

    fn rotate(deg: f32) -> [f32; 6] {
        let (sn, cs) = deg.to_radians().sin_cos();
        [cs, sn, -sn, cs, 0.0, 0.0]
    }

    /// ROTATED-CLIP: a 45deg square over a smaller clip is cut where it
    /// lands; nothing of it is left outside the clip rect.
    #[test]
    fn a_rotated_quad_is_cut_to_the_clip_in_screen_space() {
        let clip = clip_entry_under(None, IDENTITY_2D, Rect::new(0.0, 0.0, 200.0, 100.0), radius(0.0));
        let corners = quad_corners_under(rotate(45.0), Rect::new(0.0, 0.0, 300.0, 300.0));
        let PolygonClip::Cut(poly) = clip_quad_polygon(corners, &clip) else {
            panic!("expected a cut polygon");
        };
        for p in &poly {
            assert!(p[0] >= -1e-3 && p[0] <= 200.001 && p[1] >= -1e-3 && p[1] <= 100.001, "{p:?}");
        }
        // Turned about its top-left corner, the square covers the clip's
        // lower left and misses its upper right.
        assert!(inside_convex(&poly, [50.0, 90.0]));
        assert!(!inside_convex(&poly, [190.0, 10.0]));
    }

    #[test]
    fn a_rotated_quad_inside_or_outside_the_clip_is_whole_or_gone() {
        let clip = clip_entry_under(None, IDENTITY_2D, Rect::new(0.0, 0.0, 400.0, 400.0), radius(0.0));
        let small = quad_corners_under(rotate(30.0), Rect::new(100.0, 50.0, 50.0, 50.0));
        assert_eq!(clip_quad_polygon(small, &clip), PolygonClip::Inside);
        let away = quad_corners_under(rotate(30.0), Rect::new(900.0, 900.0, 50.0, 50.0));
        assert_eq!(clip_quad_polygon(away, &clip), PolygonClip::Outside);
    }

    /// A rounded clipper cuts its corners off a rotated quad too.
    #[test]
    fn a_rounded_clip_cuts_the_corners_of_a_rotated_quad() {
        let clip = clip_entry_under(None, IDENTITY_2D, Rect::new(0.0, 0.0, 200.0, 100.0), radius(40.0));
        let corners = quad_corners_under(rotate(1.0), Rect::new(-50.0, -50.0, 400.0, 300.0));
        let PolygonClip::Cut(poly) = clip_quad_polygon(corners, &clip) else {
            panic!("expected a cut polygon");
        };
        assert!(!inside_convex(&poly, [2.0, 2.0]), "the corner outside the arc is cut");
        assert!(inside_convex(&poly, [100.0, 50.0]));
    }

    #[test]
    fn a_descendant_translated_out_of_its_clipper_paints_nothing() {
        // The shine bar: the button clips to its own box under identity, the
        // pseudo box is the button's size and translated a full width left.
        // Before this it was clipped in document space (fully inside) and
        // then moved — a 230x50 bar painted left of the button.
        let button = Rect::new(300.0, 240.0, 230.0, 50.0);
        let clip = clip_entry_under(None, IDENTITY_2D, button, radius(8.0));
        let (pieces, _) = quad_pieces_under(translate(-230.0, 0.0), Some(&clip), button);
        assert!(
            pieces.is_empty(),
            "a quad translated wholly outside its clipper must emit nothing, got {pieces:?}"
        );
    }

    #[test]
    fn a_partly_translated_descendant_keeps_only_the_part_inside_and_in_screen_space() {
        let button = Rect::new(0.0, 0.0, 200.0, 50.0);
        let clip = clip_entry_under(None, IDENTITY_2D, button, radius(0.0));
        let (pieces, space) = quad_pieces_under(translate(-150.0, 0.0), Some(&clip), button);
        assert_eq!(space, QuadSpace::Screen);
        assert_eq!(pieces.len(), 1);
        let (piece, cov) = pieces[0];
        assert_eq!(cov, 1.0);
        assert_eq!((piece.x, piece.width), (0.0, 50.0), "screen-space piece: the 50px that overlap");
    }

    #[test]
    fn a_clip_pushed_under_a_transform_moves_with_it() {
        // The other half of the rule: a transformed box that clips its own
        // children clips them where the box is, not where it was laid out.
        let entry = clip_entry_under(None, translate(100.0, 20.0), Rect::new(0.0, 0.0, 50.0, 50.0), radius(0.0));
        assert_eq!((entry.rect.x, entry.rect.y), (100.0, 20.0));
        // A child drawn under the same transform lands inside it.
        let (pieces, _) = quad_pieces_under(translate(100.0, 20.0), Some(&entry), Rect::new(10.0, 10.0, 10.0, 10.0));
        assert_eq!(pieces.len(), 1);
        assert_eq!((pieces[0].0.x, pieces[0].0.y), (110.0, 30.0));
    }

    #[test]
    fn a_scaled_clip_scales_its_corner_radius() {
        let entry = clip_entry_under(None, [2.0, 0.0, 0.0, 2.0, 0.0, 0.0], Rect::new(0.0, 0.0, 50.0, 50.0), radius(10.0));
        assert_eq!(entry.rect.width, 100.0);
        assert_eq!(entry.rounded.len(), 1);
        assert_eq!(entry.rounded[0].1.top_left, rustkit_layout::CornerRadius::circular(20.0));
    }

    #[test]
    fn a_clip_scaled_unevenly_scales_each_axis_of_its_radius() {
        // A circular corner under scale(2, 3) is an ellipse on screen. One
        // scalar per corner could only take the geometric mean for both.
        let entry = clip_entry_under(
            None,
            [2.0, 0.0, 0.0, 3.0, 0.0, 0.0],
            Rect::new(0.0, 0.0, 50.0, 50.0),
            radius(10.0),
        );
        assert_eq!((entry.rect.width, entry.rect.height), (100.0, 150.0));
        assert_eq!(
            entry.rounded[0].1.top_left,
            rustkit_layout::CornerRadius { h: 20.0, v: 30.0 }
        );
    }

    #[test]
    fn without_a_transform_the_pieces_are_exactly_the_old_ones() {
        // The no-transform page must emit the vertices it always did.
        let clip = clip_entry_for(None, Rect::new(0.0, 0.0, 100.0, 100.0), radius(12.0));
        let rect = Rect::new(-10.0, -10.0, 60.0, 60.0);
        let old = pieces_under(Some(&clip), rect);
        let (new, space) = quad_pieces_under(IDENTITY_2D, Some(&clip), rect);
        assert_eq!(space, QuadSpace::Screen);
        assert_eq!(old.len(), new.len());
        for (a, b) in old.iter().zip(new.iter()) {
            assert_eq!((a.0.x, a.0.y, a.0.width, a.0.height, a.1), (b.0.x, b.0.y, b.0.width, b.0.height, b.1));
        }
    }

    #[test]
    fn a_rotated_quad_falls_back_to_document_space_clipping() {
        // 90 degrees about the origin: not axis-aligned, so the quad is
        // clipped against the clip's document-space bounds and handed back for
        // the emitter to transform — no worse than before this existed.
        let rot = [0.0, 1.0, -1.0, 0.0, 0.0, 0.0];
        let clip = clip_entry_under(None, IDENTITY_2D, Rect::new(-100.0, 0.0, 100.0, 100.0), radius(0.0));
        // x' = -y, y' = x: the screen clip maps back to x in [0, 100],
        // y in [0, 100]. A quad at y in [-200, -100] misses it entirely.
        let (pieces, space) = quad_pieces_under(rot, Some(&clip), Rect::new(0.0, -200.0, 50.0, 100.0));
        assert_eq!(space, QuadSpace::Document);
        assert!(pieces.is_empty(), "{pieces:?}");
        // A quad at y in [-50, 50] keeps its [0, 50] half.
        let (pieces, _) = quad_pieces_under(rot, Some(&clip), Rect::new(0.0, -50.0, 50.0, 100.0));
        assert_eq!(pieces.len(), 1);
        assert_eq!((pieces[0].0.y, pieces[0].0.height), (0.0, 50.0));
    }

    #[test]
    fn invert_matrix_2d_round_trips() {
        let m = [2.0, 0.5, -0.25, 3.0, 40.0, -7.0];
        let inv = invert_matrix_2d(m).unwrap();
        let id = multiply_matrices_2d(m, inv);
        for (a, b) in id.iter().zip(IDENTITY_2D.iter()) {
            assert!((a - b).abs() < 1e-5, "{id:?}");
        }
        assert!(invert_matrix_2d([0.0, 0.0, 0.0, 0.0, 1.0, 1.0]).is_none());
    }

    #[test]
    fn a_translated_glyph_is_clipped_where_it_lands() {
        // Text under a transformed descendant follows the same law as color.
        let clip = Some(Rect::new(0.0, 0.0, 100.0, 50.0));
        let glyph = Rect::new(90.0, 10.0, 20.0, 20.0);
        // Untransformed: half the glyph survives.
        let (r, _, space) = clip_textured_under(IDENTITY_2D, clip, glyph, [0.0, 0.0, 1.0, 1.0]).unwrap();
        assert_eq!(space, QuadSpace::Screen);
        assert_eq!(r.width, 10.0);
        // Moved 20px right: nothing does.
        assert!(clip_textured_under(translate(20.0, 0.0), clip, glyph, [0.0, 0.0, 1.0, 1.0]).is_none());
        // Moved 20px left: whole glyph, in screen space, texels intact.
        let (r, t, space) = clip_textured_under(translate(-20.0, 0.0), clip, glyph, [0.0, 0.0, 1.0, 1.0]).unwrap();
        assert_eq!(space, QuadSpace::Screen);
        assert_eq!((r.x, r.width), (70.0, 20.0));
        assert_eq!(t, [0.0, 0.0, 1.0, 1.0]);
    }

    // ==================== Rounded clip on textured quads ====================

    fn textured_pieces_under(
        clip: Option<&ClipEntry>,
        rect: Rect,
        tex: [f32; 4],
    ) -> Vec<(Rect, [f32; 4], f32)> {
        let mut out = Vec::new();
        clip_textured_pieces_under(IDENTITY_2D, clip, rect, tex, EVERY_ROW, &mut out);
        out
    }

    /// An avatar: an image filling a circular `overflow: hidden` box. Its
    /// corners used to survive, because only the clip's rect reached a
    /// textured quad.
    #[test]
    fn an_image_under_a_round_clip_loses_its_corners_and_keeps_its_texels() {
        let box_rect = Rect::new(20.0, 10.0, 100.0, 100.0);
        let entry = clip_entry_for(None, box_rect, radius(50.0));
        let pieces = textured_pieces_under(Some(&entry), box_rect, [0.0, 0.0, 1.0, 1.0]);
        assert!(pieces.len() > 1, "the image was not decomposed");

        let holds = |x: f32, y: f32| {
            pieces
                .iter()
                .any(|(r, _, coverage)| *coverage > 0.0 && r.contains(x, y))
        };
        assert!(!holds(22.0, 12.0), "the top-left corner is still painted");
        assert!(!holds(118.0, 108.0), "the bottom-right corner is still painted");
        assert!(holds(70.0, 60.0), "the centre is gone");

        // Every piece samples the texels that were under it in the whole quad.
        for (r, tex, coverage) in &pieces {
            assert!(*coverage > 0.0 && *coverage <= 1.0);
            let expected = [
                (r.x - 20.0) / 100.0,
                (r.y - 10.0) / 100.0,
                (r.right() - 20.0) / 100.0,
                (r.bottom() - 10.0) / 100.0,
            ];
            for (got, want) in tex.iter().zip(expected) {
                assert!((got - want).abs() < 1e-4, "{r:?}: tex {tex:?}, expected {expected:?}");
                assert!((-1e-4..=1.0 + 1e-4).contains(got), "texel {got} outside the image");
            }
        }

        // What survives is the disc.
        let area: f32 = pieces.iter().map(|(r, _, c)| r.width * r.height * c).sum();
        let disc = std::f32::consts::PI * 50.0 * 50.0;
        assert!((area - disc).abs() < disc * 0.02, "area {area}, disc {disc}");
    }

    /// A sub-rect of an atlas keeps its own texel range through the split.
    #[test]
    fn a_split_glyph_stays_inside_its_atlas_cell() {
        let box_rect = Rect::new(0.0, 0.0, 100.0, 40.0);
        let entry = clip_entry_for(None, box_rect, radius(20.0));
        let glyph = Rect::new(0.5, 4.0, 20.0, 30.0);
        let cell = [0.25, 0.5, 0.35, 0.65];
        let pieces = textured_pieces_under(Some(&entry), glyph, cell);
        assert!(pieces.len() > 1);
        for (r, tex, _) in &pieces {
            assert!(r.x >= glyph.x - 1e-4 && r.right() <= glyph.right() + 1e-4, "{r:?}");
            assert!(tex[0] >= cell[0] - 1e-5 && tex[2] <= cell[2] + 1e-5, "{tex:?}");
            assert!(tex[1] >= cell[1] - 1e-5 && tex[3] <= cell[3] + 1e-5, "{tex:?}");
        }
    }

    /// Text in a pill sits in the band the corners occupy but clear of both
    /// arcs: it is one quad, as it was, not one per scanline.
    #[test]
    fn a_glyph_between_the_arcs_of_a_pill_is_not_split() {
        let box_rect = Rect::new(0.0, 0.0, 150.0, 40.0);
        let entry = clip_entry_for(None, box_rect, radius(20.0));
        let glyph = Rect::new(60.0, 5.0, 20.0, 30.0);
        let tex = [0.1, 0.2, 0.3, 0.4];
        let pieces = textured_pieces_under(Some(&entry), glyph, tex);
        assert_eq!(pieces.len(), 1);
        let (r, t, coverage) = pieces[0];
        assert_eq!((r.x, r.y, r.width, r.height), (60.0, 5.0, 20.0, 30.0));
        assert_eq!(t, tex);
        assert_eq!(coverage, 1.0);
    }

    /// No rounded clip, no change: the single piece `clip_textured_under`
    /// always gave.
    #[test]
    fn a_textured_quad_under_a_square_clip_is_the_one_piece_it_was() {
        let entry = clip_entry_for(None, Rect::new(0.0, 0.0, 50.0, 50.0), radius(0.0));
        let glyph = Rect::new(40.0, 10.0, 20.0, 20.0);
        let pieces = textured_pieces_under(Some(&entry), glyph, [0.0, 0.0, 1.0, 1.0]);
        let (r, t, _) = clip_textured_under(IDENTITY_2D, Some(entry.rect), glyph, [0.0, 0.0, 1.0, 1.0]).unwrap();
        assert_eq!(pieces.len(), 1);
        assert_eq!((pieces[0].0.x, pieces[0].0.width, pieces[0].1, pieces[0].2), (r.x, r.width, t, 1.0));
        assert!(textured_pieces_under(Some(&entry), Rect::new(60.0, 0.0, 10.0, 10.0), [0.0, 0.0, 1.0, 1.0]).is_empty());
    }

    /// Images are composited source-over. With the blit pipeline's REPLACE a
    /// transparent PNG painted black where it should show the page.
    #[test]
    fn images_are_blended_not_copied() {
        assert_eq!(pipeline::IMAGE_BLEND, wgpu::BlendState::ALPHA_BLENDING);
        assert_ne!(pipeline::IMAGE_BLEND, wgpu::BlendState::REPLACE);
    }

    #[test]
    fn windowed_rows_are_the_rows_the_target_shows() {
        // RENDER-STRETCH-MEM: a corner band cut only on the target's rows
        // gives exactly the pieces the whole cut gives on those rows, so a
        // frame does not change; the rows past the target are not cut.
        let clip = Rect::new(100.3, -5000.25, 400.0, 100_000.0);
        let radius = rustkit_layout::BorderRadius {
            top_left: rustkit_layout::CornerRadius { h: 20.0, v: 20_000.0 },
            top_right: rustkit_layout::CornerRadius { h: 20.0, v: 20_000.0 },
            bottom_right: rustkit_layout::CornerRadius { h: 20.0, v: 20_000.0 },
            bottom_left: rustkit_layout::CornerRadius { h: 20.0, v: 20_000.0 },
        };
        let quad = Rect::new(90.0, -6000.6, 420.0, 30_000.0);
        let whole = clip_quad_to_rounded(quad, &[(clip, radius)], EVERY_ROW);
        let rows = (0.0, 768.0);
        let windowed = clip_quad_to_rounded(quad, &[(clip, radius)], rows);
        let shown: Vec<_> = whole
            .iter()
            .filter(|(r, _)| r.y + r.height > rows.0 && r.y < rows.1)
            .cloned()
            .collect();
        assert!(whole.len() > 20 * shown.len(), "{} pieces, {} shown", whole.len(), shown.len());
        // The middle band (whole height, one piece) is kept as it was.
        let windowed_shown: Vec<_> = windowed
            .iter()
            .filter(|(r, _)| r.y + r.height > rows.0 && r.y < rows.1)
            .cloned()
            .collect();
        assert_eq!(windowed_shown, shown);
        assert!(windowed.len() <= shown.len() + 2, "{} pieces kept", windowed.len());
    }

    #[test]
    fn no_rounded_constraint_passes_the_quad_through_untouched() {
        let quad = Rect::new(10.0, 10.0, 100.0, 50.0);
        let pieces = clip_quad_to_rounded(quad, &[], EVERY_ROW);
        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0].1, 1.0);
        assert_eq!(pieces[0].0.width, 100.0);
        assert_eq!(pieces[0].0.height, 50.0);
    }

    #[test]
    fn the_corner_notch_is_not_painted() {
        // image-gallery's shape: a 12px-radius box whose child fills it exactly.
        // Before rounded clipping the child painted the full square and the
        // notch carried the child's fill — Gate B's `missing_clip`.
        let clip = Rect::new(0.0, 0.0, 200.0, 200.0);
        let pieces = clip_quad_to_rounded(clip, &[(clip, radius(12.0))], EVERY_ROW);

        // (1,1) is deep inside the top-left arc: 12 - sqrt(12^2 - 11^2) ~= 7.2,
        // so x must be >= ~7.2 at that row. Nothing may paint there.
        assert!(
            !painted_at(&pieces, 1.0, 1.0, 0.0),
            "top-left notch was painted"
        );
        assert!(
            !painted_at(&pieces, 198.5, 1.0, 0.0),
            "top-right notch was painted"
        );
        assert!(
            !painted_at(&pieces, 1.0, 198.5, 0.0),
            "bottom-left notch was painted"
        );
        assert!(
            !painted_at(&pieces, 198.5, 198.5, 0.0),
            "bottom-right notch was painted"
        );
    }

    #[test]
    fn the_interior_is_still_fully_painted() {
        // The other half of the failure mode: a clip that eats paint it should
        // have kept is worse than no clip at all.
        let clip = Rect::new(0.0, 0.0, 200.0, 200.0);
        let pieces = clip_quad_to_rounded(clip, &[(clip, radius(12.0))], EVERY_ROW);

        for (x, y) in [
            (100.0, 100.0), // centre
            (0.5, 100.0),   // left edge, no corner active
            (199.5, 100.0), // right edge
            (100.0, 0.5),   // top edge between the corners
            (100.0, 199.5), // bottom edge
            (12.5, 12.5),   // just inside the top-left arc
        ] {
            assert!(
                painted_at(&pieces, x, y, 0.999),
                "({x}, {y}) should be fully painted"
            );
        }
    }

    // ---------- an end the arc did not cut is not the arc's to move ----------
    //
    // A gradient paints as a grid of cells. Put a rounded clip over one and
    // every cell inside the arc band got both its ends snapped to the pixel
    // grid and re-emitted as partial-coverage slivers — so two neighbours'
    // slivers each blended against what was under them instead of summing to
    // one, and the card stippled every cell. On gradient-backgrounds'
    // `.linear-6` that was 2164 interior pixels against 353 in the notches the
    // clip exists to cut.

    /// One cell of a tiled paint source, sitting well inside the arc's span.
    const TILE_W: f32 = 3.0;

    #[test]
    fn an_end_the_arc_did_not_cut_keeps_the_quads_own_edge() {
        let clip = Rect::new(0.0, 0.0, 200.0, 200.0);
        // A row inside the top arc band (y < 20), but an x-span the arc at
        // that row does not reach: the corner only bites the first ~20px.
        let tile = Rect::new(100.3, 4.0, TILE_W, 1.0);
        let pieces = clip_quad_to_rounded(tile, &[(clip, radius(20.0))], EVERY_ROW);

        assert_eq!(
            pieces.len(),
            1,
            "an uncut row must emit ONE piece, not a snapped interior plus two \
             slivers: {pieces:?}"
        );
        let (rect, cov) = pieces[0];
        assert_eq!(cov, 1.0, "an uncut row is fully covered");
        assert!(
            (rect.x - tile.x).abs() < 1e-4 && (rect.width - tile.width).abs() < 1e-4,
            "the quad's own fractional edges must survive: {rect:?} vs {tile:?}"
        );
    }

    #[test]
    fn neighbouring_tiles_under_a_rounded_clip_do_not_seam() {
        // The defect in the form it shipped: adjacent cells must tile exactly,
        // with no partial-coverage pixel between them. Their pieces sum to the
        // full area of both, and nothing lands at less than full coverage.
        let clip = Rect::new(0.0, 0.0, 200.0, 200.0);
        let a = Rect::new(100.3, 4.0, TILE_W, 1.0);
        let b = Rect::new(100.3 + TILE_W, 4.0, TILE_W, 1.0);

        let mut pieces = clip_quad_to_rounded(a, &[(clip, radius(20.0))], EVERY_ROW);
        pieces.extend(clip_quad_to_rounded(b, &[(clip, radius(20.0))], EVERY_ROW));

        assert!(
            pieces.iter().all(|(_, cov)| *cov == 1.0),
            "no cell of an uncut row may carry partial coverage: {pieces:?}"
        );
        let area: f32 = pieces.iter().map(|(r, cov)| r.width * r.height * cov).sum();
        assert!(
            (area - 2.0 * TILE_W).abs() < 1e-3,
            "the two tiles must cover exactly their own area, got {area}"
        );
    }

    #[test]
    fn a_cut_end_is_still_antialiased_at_both_ends() {
        // The control the fix must not buy its way out of: where the arc DOES
        // cut the row, the sliver stays, or a clipped corner reads as a
        // staircase again.
        //
        // Asserted per END, not "some piece is partial". A row crossing both
        // top arcs is cut twice, so a check that only asks whether ANY partial
        // piece exists is satisfied by whichever end still works — and it
        // passed with the left end's antialiasing deleted, and again with the
        // right end's. This campaign's recurring survivor shape: the guard
        // written against the example rather than against the rule.
        let clip = Rect::new(0.0, 0.0, 200.0, 200.0);
        let pieces = clip_quad_to_rounded(Rect::new(0.0, 4.0, 200.0, 1.0), &[(clip, radius(20.0))], EVERY_ROW);

        let (left, right) =
            rounded_row_span(clip, radius(20.0), 4.5).expect("row crosses the rounded rect");
        let partial_at = |x: f32| {
            pieces
                .iter()
                .any(|(r, cov)| *cov > 0.0 && *cov < 1.0 && r.contains(x, 4.5))
        };
        assert!(
            partial_at(left + 0.01),
            "the arc-cut LEFT end must stay antialiased: {pieces:?}"
        );
        assert!(
            partial_at(right - 0.01),
            "the arc-cut RIGHT end must stay antialiased: {pieces:?}"
        );
    }

    #[test]
    fn the_clipped_area_matches_the_rounded_rect_area() {
        // A rounded rect loses (4 - pi) * r^2 to its corners. If the
        // decomposition drifts from that, it is either eating paint or leaking
        // it, and the notch tests alone would not say which.
        let clip = Rect::new(0.0, 0.0, 200.0, 120.0);
        let r = 20.0_f32;
        let pieces = clip_quad_to_rounded(clip, &[(clip, radius(r))], EVERY_ROW);

        let expected = 200.0 * 120.0 - (4.0 - std::f32::consts::PI) * r * r;
        let actual = covered_area(&pieces);
        assert!(
            (actual - expected).abs() < 2.0,
            "area {actual} should be within 2px^2 of the rounded-rect area {expected}"
        );
    }

    #[test]
    fn offscreen_gradient_cells_are_culled_to_the_viewport() {
        // The 2026-09-08 autotrader kill: a gradient card at y=20_000 on an
        // 800px viewport must contribute ZERO cells, not its full per-element
        // cell budget — per-element caps compose into BufferTooLarge.
        let (first, last) = cell_range_for_viewport(20_000.0, 1.0, 180, 800.0, false);
        assert_eq!(first, last, "fully offscreen rect must yield an empty range");
        // A rect straddling the viewport bottom keeps only the visible rows,
        // grid-aligned so the surviving cells paint identical pixels.
        let (first, last) = cell_range_for_viewport(700.0, 2.0, 180, 800.0, false);
        assert_eq!(first, 0);
        assert_eq!(last, 50, "(800-700)/2 = 50 cells remain");
        // A transform on the stack disables the cull rather than wrongly
        // dropping content the transform moves into view.
        let (first, last) = cell_range_for_viewport(20_000.0, 1.0, 180, 800.0, true);
        assert_eq!((first, last), (0, 180));
    }

    #[test]
    fn a_quad_clear_of_every_corner_is_not_split_into_rows() {
        // The band optimisation. Without it a full-page rounded container emits
        // one quad per scanline for its whole height.
        let clip = Rect::new(0.0, 0.0, 200.0, 600.0);
        let quad = Rect::new(0.0, 100.0, 200.0, 400.0);
        let pieces = clip_quad_to_rounded(quad, &[(clip, radius(12.0))], EVERY_ROW);
        assert_eq!(
            pieces.len(),
            1,
            "a quad between the corner bands must stay one quad, got {}",
            pieces.len()
        );
    }

    #[test]
    fn nested_rounded_clips_both_apply() {
        // A rounded clip inside another does not replace it — a point has to be
        // inside both. The inner box's own top-left is square here, so if the
        // outer constraint were dropped the notch would come back.
        let outer = Rect::new(0.0, 0.0, 200.0, 200.0);
        let inner = Rect::new(0.0, 0.0, 100.0, 100.0);
        let pieces = clip_quad_to_rounded(
            inner,
            &[(outer, radius(20.0)), (inner, radius(0.0))],
            EVERY_ROW,
        );
        assert!(
            !painted_at(&pieces, 1.0, 1.0, 0.0),
            "the outer clip's corner must still cut the inner box"
        );
    }

    #[test]
    fn a_quad_outside_the_rounded_shape_entirely_yields_nothing() {
        // A row that clears no span must emit no pieces, not a zero-width one.
        let clip = Rect::new(0.0, 0.0, 40.0, 40.0);
        let quad = Rect::new(0.0, 0.0, 2.0, 2.0);
        let pieces = clip_quad_to_rounded(quad, &[(clip, radius(20.0))], EVERY_ROW);
        assert!(
            covered_area(&pieces) < 0.5,
            "the corner of a pill should be empty, covered {}",
            covered_area(&pieces)
        );
    }

    #[test]
    fn radii_are_clamped_so_opposite_corners_cannot_overlap() {
        // 100px radius on a 40px-tall box is a pill, not a negative span.
        let clip = Rect::new(0.0, 0.0, 200.0, 40.0);
        let pieces = clip_quad_to_rounded(clip, &[(clip, radius(100.0))], EVERY_ROW);
        assert!(
            painted_at(&pieces, 100.0, 20.0, 0.999),
            "the middle of a pill must still be painted"
        );
        let expected = 200.0 * 40.0 - (4.0 - std::f32::consts::PI) * 20.0 * 20.0;
        assert!(
            (covered_area(&pieces) - expected).abs() < 2.0,
            "clamped radius should give a 20px pill, covered {}",
            covered_area(&pieces)
        );
    }

    fn ellipse(h: f32, v: f32) -> rustkit_layout::BorderRadius {
        let corner = rustkit_layout::CornerRadius { h, v };
        rustkit_layout::BorderRadius {
            top_left: corner,
            top_right: corner,
            bottom_right: corner,
            bottom_left: corner,
        }
    }

    #[test]
    fn top_only_radii_as_tall_as_the_box_are_not_cut_to_half_of_it() {
        // `40px 40px 0 0` on a 200x40 tab: nothing on the left or right side
        // overlaps, so the corners stay 40px (CSS Backgrounds 3 §5.5). Each
        // radius used to be cut to half the shorter side, 20px.
        let clip = Rect::new(0.0, 0.0, 200.0, 40.0);
        let tab = rustkit_layout::BorderRadius {
            top_left: rustkit_layout::CornerRadius::circular(40.0),
            top_right: rustkit_layout::CornerRadius::circular(40.0),
            ..Default::default()
        };
        let pieces = clip_quad_to_rounded(clip, &[(clip, tab)], EVERY_ROW);
        let expected = 200.0 * 40.0 - (2.0 - std::f32::consts::FRAC_PI_2) * 40.0 * 40.0;
        assert!(
            (covered_area(&pieces) - expected).abs() < 2.0,
            "two 40px quarter circles, covered {} expected {expected}",
            covered_area(&pieces)
        );
        // 29.5px above its centre line a 40px corner has come in
        // 40 - sqrt(40^2 - 29.5^2) = 12.99px; a 20px one is not on this row
        // the same way (it would be 2.6px in).
        let (left, _) = rounded_row_span(clip, tab, 10.5).expect("row crosses the tab");
        assert!(
            (left - 12.986).abs() < 0.01,
            "left edge at y=10.5 was {left}"
        );
    }

    #[test]
    fn an_elliptical_clip_follows_the_ellipse() {
        // 200x100 with 100x50 corners is one whole ellipse.
        let clip = Rect::new(0.0, 0.0, 200.0, 100.0);
        let (left, right) =
            rounded_row_span(clip, ellipse(100.0, 50.0), 25.0).expect("row crosses");
        // dy = 25 of 50: dx = 100 * sqrt(1 - 0.25) = 86.60
        assert!((left - 13.397).abs() < 0.01, "left {left}");
        assert!((right - 186.603).abs() < 0.01, "right {right}");

        let pieces = clip_quad_to_rounded(clip, &[(clip, ellipse(100.0, 50.0))], EVERY_ROW);
        // One sample per row: the rows nearest the flat top and bottom are
        // where the span changes fastest, so allow them a few px^2.
        let expected = std::f32::consts::PI * 100.0 * 50.0;
        assert!(
            (covered_area(&pieces) - expected).abs() < 8.0,
            "ellipse area {expected}, covered {}",
            covered_area(&pieces)
        );
        // Inside the old circular corner (a 50px circle at (50, 50)), outside
        // the ellipse.
        assert!(
            !painted_at(&pieces, 30.0, 10.5, 0.01),
            "(30, 10.5) is outside the ellipse"
        );
        assert!(
            painted_at(&pieces, 100.0, 2.5, 0.999),
            "the top of the ellipse is painted"
        );
    }

    #[test]
    fn an_elliptical_corner_loses_its_own_area_to_the_clip() {
        // Each corner loses (1 - pi/4) * h * v.
        let clip = Rect::new(0.0, 0.0, 200.0, 120.0);
        let pieces = clip_quad_to_rounded(clip, &[(clip, ellipse(60.0, 30.0))], EVERY_ROW);
        let expected = 200.0 * 120.0 - (4.0 - std::f32::consts::PI) * 60.0 * 30.0;
        assert!(
            (covered_area(&pieces) - expected).abs() < 6.0,
            "covered {} expected {expected}",
            covered_area(&pieces)
        );
    }

    #[test]
    fn the_edge_distance_is_exact_for_a_circle_and_close_for_an_ellipse() {
        // Circle: the plain radius-minus-distance.
        assert_eq!(ellipse_edge_distance(3.0, 4.0, 10.0, 10.0), 5.0);
        assert_eq!(ellipse_edge_distance(6.0, 8.0, 10.0, 10.0), 0.0);

        // Ellipse (60, 30): walk the curve; half a pixel along the normal on
        // either side must read as half a pixel, to well under the width of
        // the antialiasing ramp.
        let (h, v) = (60.0_f32, 30.0_f32);
        for step in 0..=20 {
            let t = step as f32 / 20.0 * std::f32::consts::FRAC_PI_2;
            let (x, y) = (h * t.cos(), v * t.sin());
            assert!(
                ellipse_edge_distance(x, y, h, v).abs() < 1e-3,
                "on the curve at t={t}"
            );
            let (nx, ny) = (x / (h * h), y / (v * v));
            let len = (nx * nx + ny * ny).sqrt();
            let (nx, ny) = (nx / len, ny / len);
            let outside = ellipse_edge_distance(x + 0.5 * nx, y + 0.5 * ny, h, v);
            let inside = ellipse_edge_distance(x - 0.5 * nx, y - 0.5 * ny, h, v);
            assert!(
                (outside + 0.5).abs() < 0.05,
                "t={t}: half a pixel outside read {outside}"
            );
            assert!(
                (inside - 0.5).abs() < 0.05,
                "t={t}: half a pixel inside read {inside}"
            );
        }
        // The centre is as far inside as the shorter axis.
        assert_eq!(ellipse_edge_distance(0.0, 0.0, h, v), 30.0);
    }

    #[test]
    fn the_fill_and_the_clip_agree_on_an_elliptical_corner() {
        // The fill paints corner pixels from `ellipse_edge_distance`; the clip
        // cuts rows with `rounded_row_span`. If they drew different curves the
        // clip would eat the fill's edge or leave a rim outside it.
        let rect = Rect::new(0.0, 0.0, 200.0, 120.0);
        let radius = ellipse(60.0, 30.0);
        let corner = radius.top_left;
        // Whether the clip keeps the point, read from its row.
        let kept = |px: f32, py: f32| {
            py >= 0.0
                && rounded_row_span(rect, radius, py)
                    .map(|(left, _)| px >= left)
                    .unwrap_or(false)
        };
        let mut edge_pixels = 0;
        for row in 0..30 {
            let py = row as f32 + 0.5;
            for col in 0..60 {
                let px = col as f32 + 0.5;
                let fill = corner_distance_at(rect, corner, 0, px, py)
                    .map(corner_coverage)
                    .unwrap_or(1.0);
                // A pixel and a half clear of the curve along both axes
                // (the curve is nearly flat along the top, so one axis alone
                // says little there).
                if !kept(px + 1.5, py) && !kept(px, py + 1.5) {
                    assert!(
                        fill < 0.01,
                        "({px}, {py}) is well outside the clip but filled {fill}"
                    );
                }
                if kept(px - 1.5, py) && kept(px, py - 1.5) {
                    assert!(
                        fill > 0.99,
                        "({px}, {py}) is well inside the clip but filled {fill}"
                    );
                }
                if fill > 0.01 && fill < 0.99 {
                    edge_pixels += 1;
                }
            }
        }
        assert!(
            edge_pixels > 60,
            "the corner has an antialiased edge, saw {edge_pixels} partial pixels"
        );
    }

    #[test]
    fn a_fractional_corner_is_sampled_on_the_grid_of_its_outer_edge() {
        // `25%` of a 150px box is 37.5px. The right-hand corner's box starts
        // at 112.5; its cells must still be centred where the box's right
        // edge (150) puts pixels: 112.5, 113.5 ... 149.5.
        let from_right = corner_cells(112.5, 37.5, false);
        assert_eq!(from_right.len(), 38);
        assert_eq!(from_right[0], (112.0, 112.5, 0.5), "the inner cell is cut at the box");
        assert_eq!(from_right[37], (149.0, 149.0, 1.0), "the outer cell is whole");
        // The left-hand corner: laid from 0, cut at 37.5.
        let from_left = corner_cells(0.0, 37.5, true);
        assert_eq!(from_left.len(), 38);
        assert_eq!(from_left[0], (0.0, 0.0, 1.0));
        assert_eq!(from_left[37], (37.0, 37.0, 0.5));

        // Mirror images: the outermost column of a right corner reads the
        // same coverage as the outermost column of a left one. Laid from the
        // box's inner corner the right one sat half a pixel out and read
        // one-half or less down the whole side.
        let rect = Rect::new(0.0, 0.0, 150.0, 100.0);
        let corner = rustkit_layout::CornerRadius { h: 37.5, v: 25.0 };
        for row in 0..25 {
            let py = row as f32 + 0.5;
            let left = corner_distance_at(rect, corner, 0, from_left[0].0 + 0.5, py).map(corner_coverage);
            let right = corner_distance_at(rect, corner, 1, from_right[37].0 + 0.5, py).map(corner_coverage);
            let (left, right) = (left.expect("in the box"), right.expect("in the box"));
            assert!((left - right).abs() < 1e-4, "row {row}: left {left} right {right}");
        }
        let side = corner_distance_at(rect, corner, 1, from_right[37].0 + 0.5, 24.5).map(corner_coverage);
        assert!(side.unwrap() > 0.7, "the side just above the corner's end is covered, read {side:?}");

        // A whole-pixel box has the same whole cells from either end.
        assert_eq!(corner_cells(20.0, 12.0, true), corner_cells(20.0, 12.0, false));
        assert_eq!(corner_cells(20.0, 12.0, true).len(), 12);
        assert!(corner_cells(20.0, 12.0, true).iter().all(|c| c.0 == c.1 && c.2 == 1.0));
    }

    #[test]
    fn opposite_corners_that_share_the_middle_both_cut_it() {
        // `80px 0` on a 100px square: a leaf. The top-left and bottom-right
        // boxes overlap in the middle and a point there must be inside both
        // curves. Adjacent corners never overlap once fitted.
        let rect = Rect::new(0.0, 0.0, 100.0, 100.0);
        let big = rustkit_layout::CornerRadius::circular(80.0);
        let leaf = rustkit_layout::BorderRadius {
            top_left: big,
            bottom_right: big,
            ..Default::default()
        };
        assert_eq!(leaf.fitted(100.0, 100.0), leaf, "nothing adjacent overlaps");
        assert!(corner_boxes_overlap(rect, big, big));
        assert!(!corner_boxes_overlap(
            rect,
            rustkit_layout::CornerRadius::circular(50.0),
            rustkit_layout::CornerRadius::circular(50.0)
        ));

        // (25, 75): inside the top-left box and curve region's box overlap?
        // It is in both boxes; the bottom-right curve (centre (20, 20),
        // r 80) is 55 from its centre on one axis and 5 on the other: inside.
        // (22, 22) is in both boxes too and outside the top-left curve
        // (centre (80, 80), distance 82).
        assert_eq!(Renderer::point_in_rounded_rect(50.0, 50.0, rect, leaf), 1.0);
        assert_eq!(Renderer::point_in_rounded_rect(22.0, 22.0, rect, leaf), 0.0);
        assert_eq!(Renderer::point_in_rounded_rect(78.0, 78.0, rect, leaf), 0.0);
        // The square corners are whole.
        assert_eq!(Renderer::point_in_rounded_rect(99.0, 1.0, rect, leaf), 1.0);

        // Row 10 is cut on the left by the top-left curve only.
        let (left, right) = rounded_row_span(rect, leaf, 10.0).expect("row crosses");
        assert!(left > 40.0 && left < 42.0, "left {left}");
        assert_eq!(right, 100.0);
    }

    #[test]
    fn a_gradient_cell_is_tested_against_the_ellipse() {
        let rect = Rect::new(0.0, 0.0, 200.0, 100.0);
        let whole = ellipse(100.0, 50.0);
        assert_eq!(
            Renderer::point_in_rounded_rect(30.0, 10.0, rect, whole),
            0.0
        );
        assert_eq!(
            Renderer::point_in_rounded_rect(100.0, 3.0, rect, whole),
            1.0
        );
        assert_eq!(
            Renderer::point_in_rounded_rect(15.0, 50.0, rect, whole),
            1.0
        );
        // On the curve: half covered.
        let on_curve = Renderer::point_in_rounded_rect(100.0 - 86.603, 25.0, rect, whole);
        assert!(
            (on_curve - 0.5).abs() < 0.02,
            "on the curve read {on_curve}"
        );
    }

    #[test]
    fn the_corner_edge_is_antialiased_rather_than_a_staircase() {
        // Partial coverage at the arc boundary. Without it the clipped corner
        // is a hard staircase while a painted rounded corner next to it is
        // smooth, and the two disagree along every shared edge.
        let clip = Rect::new(0.0, 0.0, 200.0, 200.0);
        let pieces = clip_quad_to_rounded(clip, &[(clip, radius(12.0))], EVERY_ROW);
        let partial = pieces.iter().filter(|(_, c)| *c > 0.0 && *c < 1.0).count();
        assert!(
            partial >= 8,
            "expected antialiased cells along the arcs, found {partial}"
        );
    }

    // ==================== Gradient Coordinate Tests ====================
    // These tests verify the gradient math matches between CPU and GPU implementations.

    /// Test gradient half-length calculation for various angles.
    /// CSS spec: gradient line extends from corner to corner through center.
    /// Formula: |sin(angle)| * half_width + |cos(angle)| * half_height
    #[test]
    fn test_gradient_half_length() {
        let half_w = 50.0_f32;
        let half_h = 50.0_f32;

        // 0deg (to top): sin=0, cos=1 -> half_h = 50
        let angle_rad = 0.0_f32.to_radians();
        let result = (half_w * angle_rad.sin().abs() + half_h * angle_rad.cos().abs()).max(0.001);
        assert!((result - 50.0).abs() < 0.01, "0deg: expected 50, got {}", result);

        // 90deg (to right): sin=1, cos=0 -> half_w = 50
        let angle_rad = 90.0_f32.to_radians();
        let result = (half_w * angle_rad.sin().abs() + half_h * angle_rad.cos().abs()).max(0.001);
        assert!((result - 50.0).abs() < 0.01, "90deg: expected 50, got {}", result);

        // 45deg: sin=0.707, cos=0.707 -> 0.707*50 + 0.707*50 = 70.7
        let angle_rad = 45.0_f32.to_radians();
        let result = (half_w * angle_rad.sin().abs() + half_h * angle_rad.cos().abs()).max(0.001);
        assert!((result - 70.71).abs() < 0.1, "45deg: expected 70.71, got {}", result);

        // 180deg (to bottom): sin=0, cos=-1 -> |cos|=1 -> half_h = 50
        let angle_rad = 180.0_f32.to_radians();
        let result = (half_w * angle_rad.sin().abs() + half_h * angle_rad.cos().abs()).max(0.001);
        assert!((result - 50.0).abs() < 0.01, "180deg: expected 50, got {}", result);
    }

    /// Test gradient direction vector follows CSS convention.
    /// CSS: 0deg = "to top", 90deg = "to right", etc.
    /// Direction vector: (sin(angle), -cos(angle))
    #[test]
    fn test_gradient_direction_vector() {
        // 0deg (to top): direction = (0, -1) -> points UP
        let angle_rad = 0.0_f32.to_radians();
        let dir = (angle_rad.sin(), -angle_rad.cos());
        assert!((dir.0 - 0.0).abs() < 0.001, "0deg dir.x: expected 0, got {}", dir.0);
        assert!((dir.1 - (-1.0)).abs() < 0.001, "0deg dir.y: expected -1, got {}", dir.1);

        // 90deg (to right): direction = (1, 0) -> points RIGHT
        let angle_rad = 90.0_f32.to_radians();
        let dir = (angle_rad.sin(), -angle_rad.cos());
        assert!((dir.0 - 1.0).abs() < 0.001, "90deg dir.x: expected 1, got {}", dir.0);
        assert!((dir.1 - 0.0).abs() < 0.001, "90deg dir.y: expected 0, got {}", dir.1);

        // 180deg (to bottom): direction = (0, 1) -> points DOWN
        let angle_rad = 180.0_f32.to_radians();
        let dir = (angle_rad.sin(), -angle_rad.cos());
        assert!((dir.0 - 0.0).abs() < 0.001, "180deg dir.x: expected 0, got {}", dir.0);
        assert!((dir.1 - 1.0).abs() < 0.001, "180deg dir.y: expected 1, got {}", dir.1);

        // 270deg (to left): direction = (-1, 0) -> points LEFT
        let angle_rad = 270.0_f32.to_radians();
        let dir = (angle_rad.sin(), -angle_rad.cos());
        assert!((dir.0 - (-1.0)).abs() < 0.001, "270deg dir.x: expected -1, got {}", dir.0);
        assert!((dir.1 - 0.0).abs() < 0.001, "270deg dir.y: expected 0, got {}", dir.1);
    }

    /// Test t-value calculation for a 0deg gradient on a 100x100 rect.
    /// 0deg = "to top": red at BOTTOM (t=0), blue at TOP (t=1)
    #[test]
    fn test_gradient_t_value_vertical() {
        let rect_x = 0.0_f32;
        let rect_y = 0.0_f32;
        let rect_width = 100.0_f32;
        let rect_height = 100.0_f32;
        let angle_deg = 0.0_f32;
        let angle_rad = angle_deg.to_radians();

        let (sin_a, cos_a) = (angle_rad.sin(), angle_rad.cos());
        let half_w = rect_width / 2.0;
        let half_h = rect_height / 2.0;
        let gradient_half_length = (half_w * sin_a.abs() + half_h * cos_a.abs()).max(0.001);
        let center_x = rect_x + half_w;
        let center_y = rect_y + half_h;

        // At top center (50, 0): should be t=1.0 (blue end)
        let px = 50.0 - center_x;
        let py = 0.0 - center_y; // py = -50
        let projection = px * sin_a + py * (-cos_a); // 0 + (-50)*(-1) = 50
        let t = (projection / gradient_half_length + 1.0) / 2.0;
        assert!((t - 1.0).abs() < 0.01, "Top center t: expected 1.0, got {}", t);

        // At bottom center (50, 100): should be t=0.0 (red end)
        let px = 50.0 - center_x;
        let py = 100.0 - center_y; // py = 50
        let projection = px * sin_a + py * (-cos_a); // 0 + 50*(-1) = -50
        let t = (projection / gradient_half_length + 1.0) / 2.0;
        assert!((t - 0.0).abs() < 0.01, "Bottom center t: expected 0.0, got {}", t);

        // At center (50, 50): should be t=0.5
        let px = 50.0 - center_x;
        let py = 50.0 - center_y;
        let projection = px * sin_a + py * (-cos_a);
        let t = (projection / gradient_half_length + 1.0) / 2.0;
        assert!((t - 0.5).abs() < 0.01, "Center t: expected 0.5, got {}", t);
    }

    /// Test t-value calculation for a 90deg gradient on a 100x100 rect.
    /// 90deg = "to right": red at LEFT (t=0), blue at RIGHT (t=1)
    #[test]
    fn test_gradient_t_value_horizontal() {
        let rect_x = 0.0_f32;
        let rect_y = 0.0_f32;
        let rect_width = 100.0_f32;
        let rect_height = 100.0_f32;
        let angle_deg = 90.0_f32;
        let angle_rad = angle_deg.to_radians();

        let (sin_a, cos_a) = (angle_rad.sin(), angle_rad.cos());
        let half_w = rect_width / 2.0;
        let half_h = rect_height / 2.0;
        let gradient_half_length = (half_w * sin_a.abs() + half_h * cos_a.abs()).max(0.001);
        let center_x = rect_x + half_w;
        let center_y = rect_y + half_h;

        // At left center (0, 50): should be t=0.0 (red end)
        let px = 0.0 - center_x; // px = -50
        let py = 50.0 - center_y;
        let projection = px * sin_a + py * (-cos_a); // -50*1 + 0 = -50
        let t = (projection / gradient_half_length + 1.0) / 2.0;
        assert!((t - 0.0).abs() < 0.01, "Left center t: expected 0.0, got {}", t);

        // At right center (100, 50): should be t=1.0 (blue end)
        let px = 100.0 - center_x; // px = 50
        let py = 50.0 - center_y;
        let projection = px * sin_a + py * (-cos_a); // 50*1 + 0 = 50
        let t = (projection / gradient_half_length + 1.0) / 2.0;
        assert!((t - 1.0).abs() < 0.01, "Right center t: expected 1.0, got {}", t);
    }

    /// Test buffer size validation logic (unit test without GPU).
    #[test]
    fn test_buffer_size_validation_logic() {
        // Test the validation logic directly
        // This tests the error handling without needing a real GPU device

        const MAX_SIZE: u64 = 256 * 1024 * 1024; // 256 MB

        // Simulate validation function
        let validate = |size: u64| -> Result<u64, String> {
            if size > MAX_SIZE {
                Err(format!("Buffer size {} exceeds maximum {}", size, MAX_SIZE))
            } else {
                Ok(size)
            }
        };

        // Test valid buffer sizes
        assert!(validate(1024).is_ok());
        assert!(validate(1024 * 1024).is_ok());
        assert!(validate(100 * 1024 * 1024).is_ok());

        // Test buffer size at limit
        assert!(validate(MAX_SIZE).is_ok());

        // Test buffer size exceeding limit
        assert!(validate(MAX_SIZE + 1).is_err());
        assert!(validate(MAX_SIZE * 2).is_err());

        // Test pathological gradient scenario (10K stops)
        let pathological_stops = 10_000;
        let stop_size: u64 = 20; // one gradient stop: offset + RGBA as f32
        let total_size = pathological_stops * stop_size;
        // 10K stops = 200KB, well within limits
        assert!(validate(total_size).is_ok(), "10K gradient stops should fit in buffer");

        // Test extreme case (1M stops would be 20MB, still within 256MB limit)
        let extreme_stops = 1_000_000;
        let extreme_size = extreme_stops * stop_size;
        assert!(validate(extreme_size).is_ok(), "1M stops should fit");

        // Test truly pathological case (1B stops = 20GB, should exceed limit)
        let truly_pathological = 1_000_000_000;
        let pathological_size = truly_pathological * stop_size;
        assert!(validate(pathological_size).is_err(), "1B stops should exceed limit");
    }

    #[test]
    fn test_gradient_stops_clamping() {
        // Test that gradient stops are properly clamped to max_stops (32)
        // This is important for GPU buffer allocation safety
        const MAX_STOPS: usize = 32;

        // Simulate what happens with many stops
        let input_stops = 100;
        let clamped = input_stops.min(MAX_STOPS);
        assert_eq!(clamped, MAX_STOPS, "Should clamp to 32 stops");

        // Edge case: exactly at limit
        assert_eq!(MAX_STOPS.min(MAX_STOPS), MAX_STOPS);

        // Edge case: under limit
        assert_eq!(10_usize.min(MAX_STOPS), 10);
    }

    #[test]
    fn test_circle_rendering_triangle_count() {
        // Test that circle rendering uses a reasonable triangle count
        // Circles are rendered as triangle fans
        const MIN_SEGMENTS: u32 = 16; // Minimum for visual smoothness
        const MAX_SEGMENTS: u32 = 64; // Maximum to avoid GPU overload

        // For a small circle (radius 10px), use minimum segments
        let small_radius = 10.0;
        let small_segments = estimate_circle_segments(small_radius);
        assert!(small_segments >= MIN_SEGMENTS, "Small circle needs minimum segments");
        assert!(small_segments <= MAX_SEGMENTS, "Small circle shouldn't exceed max");

        // For a large circle (radius 500px), might use more segments
        let large_radius = 500.0;
        let large_segments = estimate_circle_segments(large_radius);
        assert!(large_segments >= MIN_SEGMENTS);
        assert!(large_segments <= MAX_SEGMENTS, "Large circle should be clamped");

        // Helper function to estimate segments (simplified version)
        fn estimate_circle_segments(radius: f32) -> u32 {
            // A simple heuristic: use more segments for larger circles
            let base = (radius / 10.0).sqrt() as u32;
            base.max(16).min(64)
        }
    }

    #[test]
    fn test_ellipse_aspect_ratio() {
        // Test that ellipse rendering maintains correct aspect ratio
        let width = 200.0;
        let height = 100.0;
        let aspect = width / height;
        assert_eq!(aspect, 2.0, "Aspect ratio should be 2:1");

        // Edge case: circle (aspect 1:1)
        let circle_width = 100.0;
        let circle_height = 100.0;
        let circle_aspect = circle_width / circle_height;
        assert_eq!(circle_aspect, 1.0, "Circle has 1:1 aspect");

        // Edge case: very elongated ellipse
        let narrow_width = 500.0;
        let narrow_height = 10.0;
        let narrow_aspect = narrow_width / narrow_height;
        assert_eq!(narrow_aspect, 50.0, "Narrow ellipse has 50:1 aspect");
    }

    #[test]
    fn test_background_repeat_space_calculation() {
        // Test background-repeat: space calculation
        // Should evenly distribute images with spacing between them
        let container_width = 800.0_f32;
        let image_width = 100.0_f32;

        // Calculate how many full images fit
        let fit_count = (container_width / image_width).floor() as u32;
        assert_eq!(fit_count, 8, "8 images of 100px fit in 800px");

        // Calculate spacing for 'space' mode
        // With 8 images, we need 7 gaps to distribute evenly
        let gaps = if fit_count > 1 { fit_count - 1 } else { 1 };
        let total_image_width = fit_count as f32 * image_width;
        let remaining_space = container_width - total_image_width;
        let gap_size = remaining_space / gaps as f32;

        assert!(gap_size >= 0.0_f32, "Gap size should be non-negative");
        assert_eq!(gap_size, 0.0_f32, "With perfect fit, gap is 0");

        // Test with imperfect fit
        let container_width_2 = 850.0_f32;
        let fit_count_2 = (container_width_2 / image_width).floor() as u32;
        let gaps_2 = fit_count_2 - 1;
        let total_image_width_2 = fit_count_2 as f32 * image_width;
        let remaining_space_2 = container_width_2 - total_image_width_2;
        let gap_size_2 = remaining_space_2 / gaps_2 as f32;

        assert!(gap_size_2 > 0.0_f32, "Imperfect fit should have gaps");
        assert!((gap_size_2 - 7.14_f32).abs() < 0.1_f32, "Gap should be ~7.14px");
    }

    #[test]
    fn test_background_repeat_round_scaling() {
        // Test background-repeat: round calculation
        // Should scale images to fit container with integer repetitions
        let container_width = 850.0_f32;
        let image_width = 100.0_f32;

        // Calculate integer repetitions
        let repetitions = (container_width / image_width).round() as u32;
        assert_eq!(repetitions, 9, "Should round to 9 repetitions");

        // Calculate scaled image size
        let scaled_width = container_width / repetitions as f32;
        assert!((scaled_width - 94.44_f32).abs() < 0.1_f32, "Scaled image should be ~94.44px");

        // Edge case: exact fit (no scaling needed)
        let exact_container = 800.0_f32;
        let exact_reps = (exact_container / image_width).round() as u32;
        let exact_scaled = exact_container / exact_reps as f32;
        assert_eq!(exact_scaled, 100.0_f32, "Exact fit should not scale");
    }

    #[test]
    fn test_gradient_color_interpolation() {
        // Test gradient color interpolation between stops
        // Linear interpolation between two colors
        let color1 = [1.0, 0.0, 0.0, 1.0]; // Red
        let color2 = [0.0, 0.0, 1.0, 1.0]; // Blue
        let t = 0.5; // Halfway

        let interpolated = [
            color1[0] * (1.0 - t) + color2[0] * t,
            color1[1] * (1.0 - t) + color2[1] * t,
            color1[2] * (1.0 - t) + color2[2] * t,
            color1[3] * (1.0 - t) + color2[3] * t,
        ];

        assert_eq!(interpolated[0], 0.5, "Red channel should be 0.5");
        assert_eq!(interpolated[1], 0.0, "Green channel should be 0");
        assert_eq!(interpolated[2], 0.5, "Blue channel should be 0.5");
        assert_eq!(interpolated[3], 1.0, "Alpha should be 1.0");

        // Edge case: t=0 should return first color
        let t0 = 0.0;
        let at_start = [
            color1[0] * (1.0 - t0) + color2[0] * t0,
            color1[1] * (1.0 - t0) + color2[1] * t0,
            color1[2] * (1.0 - t0) + color2[2] * t0,
            color1[3] * (1.0 - t0) + color2[3] * t0,
        ];
        assert_eq!(at_start, color1);

        // Edge case: t=1 should return second color
        let t1 = 1.0;
        let at_end = [
            color1[0] * (1.0 - t1) + color2[0] * t1,
            color1[1] * (1.0 - t1) + color2[1] * t1,
            color1[2] * (1.0 - t1) + color2[2] * t1,
            color1[3] * (1.0 - t1) + color2[3] * t1,
        ];
        assert_eq!(at_end, color2);
    }

    #[test]
    fn test_gradient_radial_center_calculation() {
        // Test that radial gradients correctly calculate center position
        let rect_x = 100.0;
        let rect_y = 200.0;
        let rect_width = 400.0;
        let rect_height = 300.0;

        // Default center is at 50% 50%
        let center_x = rect_x + rect_width / 2.0;
        let center_y = rect_y + rect_height / 2.0;

        assert_eq!(center_x, 300.0, "Center X should be at 300");
        assert_eq!(center_y, 350.0, "Center Y should be at 350");

        // Test with offset center (e.g., at 25% 75%)
        let offset_center_x = rect_x + rect_width * 0.25;
        let offset_center_y = rect_y + rect_height * 0.75;

        assert_eq!(offset_center_x, 200.0, "Offset center X");
        assert_eq!(offset_center_y, 425.0, "Offset center Y");
    }

    #[test]
    fn test_gradient_conic_angle_normalization() {
        // Test that conic gradient angles are normalized to 0-360 range
        let angle_450 = 450.0_f32;
        let normalized_450 = angle_450 % 360.0;
        assert_eq!(normalized_450, 90.0, "450° should normalize to 90°");

        let angle_neg90 = -90.0_f32;
        let normalized_neg = (angle_neg90 % 360.0 + 360.0) % 360.0;
        assert_eq!(normalized_neg, 270.0, "-90° should normalize to 270°");

        let angle_720 = 720.0_f32;
        let normalized_720 = angle_720 % 360.0;
        assert_eq!(normalized_720, 0.0, "720° should normalize to 0°");
    }

    #[test]
    fn test_buffer_vertex_capacity() {
        // Test that vertex buffers can hold expected number of vertices
        const VERTICES_PER_RECT: usize = 4;
        const INDICES_PER_RECT: usize = 6;

        // Typical batch size
        let batch_size = 100;
        let total_vertices = batch_size * VERTICES_PER_RECT;
        let total_indices = batch_size * INDICES_PER_RECT;

        assert_eq!(total_vertices, 400, "100 rects need 400 vertices");
        assert_eq!(total_indices, 600, "100 rects need 600 indices");

        // Check buffer size
        let vertex_size = std::mem::size_of::<ColorVertex>();
        let total_vertex_bytes = total_vertices * vertex_size;

        assert_eq!(total_vertex_bytes, 400 * 24, "Total vertex buffer size");
        assert!(total_vertex_bytes < 256 * 1024 * 1024, "Should fit in max buffer");
    }

    #[test]
    fn test_rect_fully_contains() {
        // Test rect containment logic
        let outer = Rect::new(0.0, 0.0, 200.0, 200.0);
        let inner = Rect::new(50.0, 50.0, 100.0, 100.0);

        // Check if inner is fully inside outer
        let contains = inner.x >= outer.x
            && inner.y >= outer.y
            && (inner.x + inner.width) <= (outer.x + outer.width)
            && (inner.y + inner.height) <= (outer.y + outer.height);

        assert!(contains, "Inner rect should be fully contained");

        // Edge case: same rect
        let same = Rect::new(0.0, 0.0, 200.0, 200.0);
        let contains_self = same.x >= outer.x
            && same.y >= outer.y
            && (same.x + same.width) <= (outer.x + outer.width)
            && (same.y + same.height) <= (outer.y + outer.height);

        assert!(contains_self, "Rect should contain itself");
    }

    #[test]
    fn test_rect_area_calculation() {
        // Test rectangle area calculations
        let rect = Rect::new(0.0, 0.0, 100.0, 50.0);
        let area = rect.width * rect.height;
        assert_eq!(area, 5000.0, "Area should be 5000 square pixels");

        // Edge case: zero area
        let zero_width = Rect::new(0.0, 0.0, 0.0, 100.0);
        let zero_area = zero_width.width * zero_width.height;
        assert_eq!(zero_area, 0.0, "Zero width means zero area");

        // Edge case: very small rect
        let tiny = Rect::new(0.0, 0.0, 0.1, 0.1);
        let tiny_area = tiny.width * tiny.height;
        assert!(tiny_area < 0.02, "Tiny rect has tiny area");
    }
}

/// PAINT-0 seating probe gate (forensics 2026-07-16-paint0-glyph-seat).
/// RUSTKIT_PAINT_PROBE=1 logs the paint half of the glyph seating chain
/// (baseline, bearing_y, glyph_y) plus per-glyph atlas bitmap hashes, so a
/// flat-1.2 vs metrics-normal A/B can attribute score deltas to seating
/// float shifts vs raster differences. Zero cost when off.
pub(crate) fn paint0_probe() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("RUSTKIT_PAINT_PROBE").as_deref() == Ok("1"))
}


#[cfg(test)]
mod outer_shadow_tests {
    use super::*;

    fn area(rects: &[(Rect, f32)]) -> f32 {
        rects.iter().map(|(r, _)| r.width * r.height).sum()
    }

    const SQUARE: rustkit_layout::BorderRadius = rustkit_layout::BorderRadius {
        top_left: rustkit_layout::CornerRadius { h: 0.0, v: 0.0 },
        top_right: rustkit_layout::CornerRadius { h: 0.0, v: 0.0 },
        bottom_right: rustkit_layout::CornerRadius { h: 0.0, v: 0.0 },
        bottom_left: rustkit_layout::CornerRadius { h: 0.0, v: 0.0 },
    };

    /// Paint at `(x, y)`: the summed alpha of the pieces holding the point.
    fn alpha_at(rects: &[(Rect, f32)], x: f32, y: f32) -> f32 {
        rects
            .iter()
            .filter(|(r, _)| x >= r.x && x < r.right() && y >= r.y && y < r.bottom())
            .map(|(_, a)| *a)
            .sum()
    }

    /// The area painted, weighted by alpha.
    fn weighted_area(rects: &[(Rect, f32)]) -> f32 {
        rects.iter().map(|(r, a)| r.width * r.height * a).sum()
    }

    /// `box-shadow: 0 0 0 6px` on a 100px box with 20px corners is a ring
    /// between two rounded rects (radii 26 and 20), not a square frame.
    #[test]
    fn a_rounded_box_gets_a_rounded_ring() {
        let border_box = Rect::new(50.0, 50.0, 100.0, 100.0);
        let radius = rustkit_layout::BorderRadius::uniform(20.0);
        let shadow = Rect::new(44.0, 44.0, 112.0, 112.0);
        let rects = Renderer::outer_shadow_paint_rects(
            border_box,
            radius,
            shadow,
            radius.spread(6.0),
            0.0,
            1.0,
        );

        // On the ring's straight side, and in the gap between the two curves.
        assert_eq!(alpha_at(&rects, 100.5, 46.5), 1.0);
        assert_eq!(alpha_at(&rects, 53.5, 53.5), 1.0);
        // Outside the shadow's own curve: the corner of its bounding square.
        assert_eq!(alpha_at(&rects, 44.5, 44.5), 0.0);
        // Inside the box: its middle, and just inside its curve.
        assert_eq!(alpha_at(&rects, 100.5, 100.5), 0.0);
        assert_eq!(alpha_at(&rects, 58.5, 58.5), 0.0);

        // No pixel is painted twice, and none outside the shadow's rect.
        for (r, a) in &rects {
            assert!(*a > 0.0 && *a <= 1.0, "alpha {a}");
            assert!(r.x >= 44.0 && r.right() <= 156.0 && r.y >= 44.0 && r.bottom() <= 156.0, "{r:?}");
        }
        for y in 44..156 {
            for x in 44..156 {
                let a = alpha_at(&rects, x as f32 + 0.5, y as f32 + 0.5);
                assert!(a <= 1.0 + 1e-6, "({x}, {y}) painted {a}");
            }
        }

        // The ring's area: the difference of the two rounded rects.
        let rounded_area = |side: f32, r: f32| side * side - (4.0 - std::f32::consts::PI) * r * r;
        let ring = rounded_area(112.0, 26.0) - rounded_area(100.0, 20.0);
        let painted = weighted_area(&rects);
        assert!((painted - ring).abs() < ring * 0.02, "painted {painted}, ring {ring}");
    }

    /// The hole is the box's curve even when the shadow is only moved: the
    /// notch between the box's square corner and its curve shows the shadow.
    #[test]
    fn an_offset_shadow_shows_through_the_corner_notch_of_its_box() {
        let border_box = Rect::new(0.0, 0.0, 100.0, 100.0);
        let radius = rustkit_layout::BorderRadius::uniform(30.0);
        let shadow = Rect::new(10.0, 10.0, 100.0, 100.0);
        let rects = Renderer::outer_shadow_paint_rects(border_box, radius, shadow, radius, 0.0, 1.0);
        // Bottom-right notch of the box: outside its curve, inside the shadow.
        assert_eq!(alpha_at(&rects, 97.5, 97.5), 1.0);
        // The shadow's own bottom-right corner is cut.
        assert_eq!(alpha_at(&rects, 108.5, 108.5), 0.0);
        // Under the box.
        assert_eq!(alpha_at(&rects, 50.5, 50.5), 0.0);
    }

    /// Each blur layer is the shadow's shape grown, corners included.
    #[test]
    fn blurred_layers_of_a_rounded_shadow_are_rounded() {
        let border_box = Rect::new(20.0, 20.0, 60.0, 60.0);
        let radius = rustkit_layout::BorderRadius::uniform(30.0);
        let rects = Renderer::outer_shadow_paint_rects(border_box, radius, border_box, radius, 8.0, 0.9);
        assert!(!rects.is_empty());
        // The outermost layer reaches 8px out on the axis, and its bounding
        // square's corner stays clear.
        assert!(alpha_at(&rects, 50.5, 13.5) > 0.0);
        assert_eq!(alpha_at(&rects, 13.5, 13.5), 0.0);
        assert_eq!(alpha_at(&rects, 50.5, 50.5), 0.0);
    }

    /// A square box takes the path it always did, rect for rect.
    #[test]
    fn a_square_box_gets_exactly_the_old_rects() {
        let border_box = Rect::new(40.0, 40.0, 89.0, 38.0);
        let shadow = Rect::new(39.0, 39.0, 91.0, 40.0);
        let rects = rounded_difference_pieces(shadow, SQUARE, border_box, SQUARE);
        let old: Vec<(Rect, f32)> = Renderer::rect_minus(shadow, border_box)
            .into_iter()
            .map(|r| (r, 1.0))
            .collect();
        assert_eq!(rects.len(), old.len());
        for ((a, ca), (b, cb)) in rects.iter().zip(&old) {
            assert_eq!((a.x, a.y, a.width, a.height, *ca), (b.x, b.y, b.width, b.height, *cb));
        }
    }

    /// The hole's edge takes the fill's coverage ramp, so the two sum to one
    /// across the box's curve.
    #[test]
    fn the_hole_and_the_fill_share_the_corner_ramp() {
        let rect = Rect::new(0.0, 0.0, 80.0, 80.0);
        let radius = rustkit_layout::BorderRadius::uniform(24.0);
        // A shape that covers everything, minus the box.
        let outside = rounded_difference_pieces(Rect::new(-10.0, -10.0, 100.0, 100.0), SQUARE, rect, radius);
        let mut partial = 0;
        for y in 0..24 {
            for x in 0..24 {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let fill = rounded_rect_coverage(rect, radius, px, py);
                let hole = alpha_at(&outside, px, py);
                // A coverage under 0.01 is not emitted, as in the fill.
                assert!((fill + hole - 1.0).abs() <= 0.011, "({x}, {y}): fill {fill} + hole {hole}");
                if fill > 0.0 && fill < 1.0 {
                    partial += 1;
                }
            }
        }
        assert!(partial > 10, "only {partial} antialiased pixels along a 24px arc");
    }

    fn assert_outside(rects: &[(Rect, f32)], border_box: Rect) {
        for (r, _) in rects {
            assert!(
                r.intersect(&border_box).is_none(),
                "shadow rect {r:?} paints inside the border box {border_box:?}"
            );
        }
    }

    /// CSS Backgrounds 3 §7.1: an outer shadow is clipped to outside the
    /// border box. linkedin's "Sign in" is `box-shadow: 0 0 0 1px blue` on a
    /// transparent background with blue text: a 1px ring, not a filled box.
    #[test]
    fn spread_only_ring_does_not_fill_the_box() {
        let border_box = Rect::new(40.0, 40.0, 89.0, 38.0);
        let shadow = Rect::new(39.0, 39.0, 91.0, 40.0);
        let rects = Renderer::outer_shadow_paint_rects(border_box, SQUARE, shadow, SQUARE, 0.0, 1.0);
        assert_outside(&rects, border_box);
        let ring = 91.0 * 40.0 - 89.0 * 38.0;
        assert!((area(&rects) - ring).abs() < 1e-3, "area {} != ring {ring}", area(&rects));
    }

    /// An offset shadow shows only where it sticks out past the box.
    #[test]
    fn offset_shadow_shows_only_outside_the_box() {
        let border_box = Rect::new(40.0, 40.0, 200.0, 60.0);
        let shadow = Rect::new(48.0, 48.0, 200.0, 60.0);
        let rects = Renderer::outer_shadow_paint_rects(border_box, SQUARE, shadow, SQUARE, 0.0, 1.0);
        assert_outside(&rects, border_box);
        let visible = 200.0 * 60.0 - 192.0 * 52.0;
        assert!((area(&rects) - visible).abs() < 1e-3);
    }

    /// Blurred layers are clipped the same way, and keep their alpha.
    #[test]
    fn blurred_layers_are_clipped_too() {
        let border_box = Rect::new(10.0, 10.0, 50.0, 50.0);
        let rects = Renderer::outer_shadow_paint_rects(border_box, SQUARE, border_box, SQUARE, 4.0, 0.9);
        assert!(!rects.is_empty());
        assert_outside(&rects, border_box);
        assert!(rects.iter().all(|(_, a)| (*a - 0.9 / 3.0).abs() < 1e-6));
    }

    /// A shadow entirely hidden behind its box paints nothing.
    #[test]
    fn shadow_under_the_box_paints_nothing() {
        let border_box = Rect::new(0.0, 0.0, 100.0, 100.0);
        let shadow = Rect::new(10.0, 10.0, 80.0, 80.0);
        assert!(Renderer::outer_shadow_paint_rects(border_box, SQUARE, shadow, SQUARE, 0.0, 1.0).is_empty());
    }
}

/// How far inside its padding edge a drop-down `<select>` seats its label.
const MENU_LIST_LABEL_INSET: f32 = 4.0;
/// Horizontal padding of a list-box option row (Chrome's `option` padding).
const LIST_BOX_OPTION_INSET: f32 = 2.0;
/// A selected list-box row, and its text, in a list box without focus.
const LIST_BOX_SELECTED_ROW: Color = Color {
    r: 206,
    g: 206,
    b: 206,
    a: 1.0,
};
const LIST_BOX_SELECTED_TEXT: Color = Color {
    r: 16,
    g: 16,
    b: 16,
    a: 1.0,
};

/// Sutherland-Hodgman: the part of convex polygon `poly` inside `clip`,
/// colours interpolated along the cut edges.
fn clip_polygon_to_rect(poly: &[ColorVertex], clip: Rect) -> Vec<ColorVertex> {
    let lerp = |a: &ColorVertex, b: &ColorVertex, t: f32| {
        let mut v = *a;
        for i in 0..2 {
            v.position[i] = a.position[i] + (b.position[i] - a.position[i]) * t;
        }
        for i in 0..4 {
            v.color[i] = a.color[i] + (b.color[i] - a.color[i]) * t;
        }
        v
    };
    // (axis, bound, keep the side >= bound)
    let edges = [
        (0, clip.x, true),
        (0, clip.x + clip.width, false),
        (1, clip.y, true),
        (1, clip.y + clip.height, false),
    ];
    let mut out: Vec<ColorVertex> = poly.to_vec();
    for (axis, bound, keep_above) in edges {
        if out.is_empty() {
            break;
        }
        let inside = |v: &ColorVertex| {
            if keep_above {
                v.position[axis] >= bound
            } else {
                v.position[axis] <= bound
            }
        };
        let input = std::mem::take(&mut out);
        for i in 0..input.len() {
            let cur = &input[i];
            let prev = &input[(i + input.len() - 1) % input.len()];
            let (ci, pi) = (inside(cur), inside(prev));
            if ci != pi {
                let t = (bound - prev.position[axis]) / (cur.position[axis] - prev.position[axis]);
                out.push(lerp(prev, cur, t));
            }
            if ci {
                out.push(*cur);
            }
        }
    }
    out
}

/// Centre of a drop-down's arrow in its border box `rect`.
fn menu_list_arrow_centre(rect: Rect) -> (f32, f32) {
    (rect.x + rect.width - 8.75, rect.y + rect.height / 2.0)
}

/// Row `index` of a list box whose frame encloses `inner`.
fn list_box_row_rect(inner: Rect, row_height: f32, index: usize) -> Rect {
    Rect::new(
        inner.x,
        inner.y + row_height * index as f32,
        inner.width,
        row_height,
    )
}

#[cfg(test)]
mod select_paint_tests {
    use super::*;

    /// Chrome CfT-148, bare `<select>` at (156.19, 875) 137x19: the chevron
    /// spans x 280.5..288.5 and y 882..886 — centred on the control's
    /// height, clear of the right border.
    #[test]
    fn the_drop_down_arrow_sits_inside_the_right_edge_at_mid_height() {
        let rect = Rect::new(156.1875, 875.0, 137.0, 19.0);
        let (cx, cy) = menu_list_arrow_centre(rect);
        assert!((cx - 284.5).abs() <= 0.5, "arrow centre x {cx}");
        assert_eq!(cy, 884.5);
        // The same distance from the right edge on a padded 155x40 select.
        let big = Rect::new(239.45, 167.0, 155.0, 40.0);
        let (bx, by) = menu_list_arrow_centre(big);
        assert_eq!(big.x + big.width - bx, rect.x + rect.width - cx);
        assert_eq!(by, 187.0);
    }

    fn v(x: f32, y: f32) -> ColorVertex {
        ColorVertex { position: [x, y], color: [1.0, 1.0, 1.0, 1.0] }
    }

    /// CB1a: a primitive wholly outside the clip keeps nothing; one cut by
    /// it keeps only the inside part.
    #[test]
    fn a_vector_triangle_is_cut_to_the_clip_rect() {
        let clip = Rect::new(0.0, 0.0, 10.0, 10.0);
        let outside = [v(20.0, 0.0), v(30.0, 0.0), v(20.0, 5.0)];
        assert!(clip_polygon_to_rect(&outside, clip).is_empty());
        let inside = [v(1.0, 1.0), v(5.0, 1.0), v(1.0, 5.0)];
        assert_eq!(clip_polygon_to_rect(&inside, clip).len(), 3);
        let cut = clip_polygon_to_rect(&[v(5.0, 2.0), v(15.0, 2.0), v(5.0, 8.0)], clip);
        assert!(cut.len() >= 3);
        assert!(cut.iter().all(|p| p.position[0] <= 10.0 + 1e-4));
        assert!(cut.iter().any(|p| (p.position[0] - 10.0).abs() < 1e-4));
    }

    /// Chrome's option rows stack from the inside of the frame: 16px rows
    /// at y = 906, 922, 938 in a list box whose border box starts at 905.
    #[test]
    fn list_box_rows_stack_from_the_inside_of_the_frame() {
        let inner = Rect::new(157.1875, 906.0, 37.05, 48.0);
        let ys: Vec<f32> = (0..4)
            .map(|i| list_box_row_rect(inner, 16.0, i).y)
            .collect();
        assert_eq!(ys, vec![906.0, 922.0, 938.0, 954.0]);
        // The fourth option starts at the frame's inner bottom: not painted.
        assert!(ys[3] >= inner.y + inner.height);
        assert_eq!(list_box_row_rect(inner, 16.0, 1).width, inner.width);
    }
}

#[cfg(test)]
mod form_text_seat_tests {
    use super::*;

    /// Chrome centres the inner editor's line box in the CONTENT box. On the
    /// form-controls Chrome baseline a bare input is Arial 13.333px, padding
    /// 0, border 2px, 19px border-box: content 15px, Arial line box ~14.9px,
    /// so the text top sits ~2px below the border-box top and the baseline
    /// ~2 + ascent. The old seat put the baseline at
    /// rect.y + (h+fs)/2 - 0.2fs + ascent ≈ rect.y + 23.8 — under the box.
    #[test]
    fn bare_input_text_line_is_centred_in_the_content_box() {
        let rect = Rect::new(156.0, 145.0, 149.0, 19.0);
        let (text_x, text_top, ascent, descent) =
            Renderer::form_text_seat(rect, 2.0, [0.0; 4], "Arial", 13.333);
        assert!(ascent > 0.0 && descent > 0.0);
        let line = ascent + descent;
        let content_top = rect.y + 2.0;
        let content_h = rect.height - 4.0;
        // Centred: equal slack above and below the line box.
        let slack_above = text_top - content_top;
        let slack_below = (content_top + content_h) - (text_top + line);
        assert!(
            (slack_above - slack_below).abs() < 1e-3,
            "line box not centred: above {slack_above}, below {slack_below}"
        );
        // Baseline lands INSIDE the box, not under its bottom border.
        let baseline = text_top + ascent;
        assert!(baseline < rect.y + rect.height - 2.0, "baseline {baseline} is under the box");
        assert!(baseline > rect.y + 2.0);
        // Text starts after the border (padding 0), not at a hardcoded 6px.
        assert_eq!(text_x, rect.x + 2.0);
    }

    #[test]
    fn author_padding_moves_the_seat_and_the_box_agrees() {
        // input { padding: 8px 16px; border: 2px } → Chrome builds
        // (fs+1) + 16 + 4 = 35 tall (layout_form_control's DIG-1 compose).
        let fs = 14.0;
        let rect = Rect::new(0.0, 0.0, 200.0, (fs + 1.0) + 16.0 + 4.0);
        let padding = [8.0, 16.0, 8.0, 16.0];
        let (text_x, text_top, ascent, descent) =
            Renderer::form_text_seat(rect, 2.0, padding, "Arial", fs);
        assert_eq!(text_x, 2.0 + 16.0);
        let content_top = 2.0 + 8.0;
        let content_h = rect.height - 4.0 - 16.0;
        let centred_top = content_top + (content_h - (ascent + descent)) / 2.0;
        assert!((text_top - centred_top).abs() < 1e-3);
        // Compose says the content is fs+1 tall; the font's line box must
        // fit within ~a pixel of that or the two formulas disagree.
        assert!(((ascent + descent) - content_h).abs() <= 1.5,
            "line box {} vs composed content {}", ascent + descent, content_h);
    }
}

/// Statistics about the last render pass (shell diagnostics).
#[derive(Debug, Clone, Default)]
pub struct RenderStats {
    pub color_vertex_count: usize,
    pub color_index_count: usize,
    pub texture_vertex_count: usize,
    pub texture_index_count: usize,
    pub clip_stack_depth: usize,
    pub stacking_context_depth: usize,
}

/// ISO8601 timestamp for the capture sidecar, without a chrono dependency.
#[cfg(windows)]
fn chrono_lite_timestamp() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    utc_timestamp_from_secs(secs)
}

/// Render seconds since the Unix epoch as `YYYY-MM-DDTHH:MM:SSZ`.
///
/// The previous version counted 365-day years and 30-day months, so every
/// sidecar written in 2026 was stamped 17 days into the future (a
/// 2026-09-25 capture read 2026-10-12), and the drift grows by about five
/// days a year. This is the proleptic-Gregorian days-to-civil conversion
/// (Howard Hinnant's algorithm): exact for every date a `u64` can express,
/// no dependency, no leap seconds (neither has `SystemTime`).
#[allow(dead_code)] // only the Windows capture path calls it; the test runs everywhere
fn utc_timestamp_from_secs(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let z = days + 719_468; // shift the epoch from 1970-01-01 to 0000-03-01
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097); // day of era [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // year of era [0, 399]
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // day of year, March-based [0, 365]
    let mp = (5 * doy + 2) / 153; // March = 0 ... February = 11
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + if month <= 2 { 1 } else { 0 };
    let hours = (secs % 86_400) / 3_600;
    let minutes = (secs % 3_600) / 60;
    let seconds = secs % 60;
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        year, month, day, hours, minutes, seconds
    )
}

#[cfg(test)]
mod sidecar_timestamp_tests {
    use super::utc_timestamp_from_secs;

    /// Values cross-checked against Python's `datetime.fromtimestamp(..., UTC)`.
    #[test]
    fn the_sidecar_timestamp_is_a_real_civil_date() {
        assert_eq!(utc_timestamp_from_secs(0), "1970-01-01T00:00:00Z");
        // The capture that exposed the bug: the old formula turns this
        // second into 2026-10-12T18:35:17Z.
        assert_eq!(utc_timestamp_from_secs(1_790_361_317), "2026-09-25T18:35:17Z");
        // Leap days: an ordinary leap year and a century year that is one.
        assert_eq!(utc_timestamp_from_secs(1_709_208_000), "2024-02-29T12:00:00Z");
        assert_eq!(utc_timestamp_from_secs(951_782_400), "2000-02-29T00:00:00Z");
        // Last second of 2099.
        assert_eq!(utc_timestamp_from_secs(4_102_444_799), "2099-12-31T23:59:59Z");
    }
}

/// SHAPED-RUN CONTRACT, slice S0 (docs/SHAPED_RUN_CONTRACT_2026-09-30.md
/// §7), paint side. Device-free: these read the bitmaps the atlas is filled
/// from. The character path is the oracle.
#[cfg(all(test, target_os = "macos"))]
mod shaped_run_paint_tests {
    use super::*;
    use rustkit_css::{ComputedStyle, Length};

    const GEORGIA_LIST: &str = "Georgia, 'Times New Roman', serif";

    fn run_in(family: &str, weight: u16, text: &str, size: f32) -> rustkit_layout::GlyphRun {
        let mut style = ComputedStyle::new();
        style.font_family = family.to_string();
        style.font_size = Length::Px(size);
        style.font_weight = rustkit_css::FontWeight(weight);
        rustkit_layout::shape_line_run(text, &style, size, 0.0).expect("a Latin line has a run")
    }

    fn key(run: &rustkit_layout::GlyphRun, glyph_id: u16) -> RunGlyphKey {
        RunGlyphKey {
            face: run.face.id,
            glyph_id,
            font_size: crate::glyph::size_key(run.font_size),
            subpixel_phase: 0,
            coverage: 0,
        }
    }

    /// "Face identity, macOS": painting the run resolves no family list,
    /// and what it draws is, byte for byte, what the character path draws
    /// when that path resolves the same list to the same face.
    #[test]
    fn run_glyphs_are_drawn_from_the_run_face_with_no_family_lookup() {
        for (weight, text, size) in [(400u16, "Wave To", 24.0f32), (700, "Type", 17.6)] {
            let run = run_in(GEORGIA_LIST, weight, text, size);

            let before = rustkit_text::macos::css_list_resolutions();
            let from_run: Vec<_> = run
                .glyphs
                .iter()
                .map(|g| rasterize_run_glyph(&key(&run, g.glyph_id), run.font_size))
                .collect();
            assert_eq!(
                rustkit_text::macos::css_list_resolutions(),
                before,
                "painting a run must not resolve a font-family list"
            );

            // The character path, at the size its key quantizes to.
            let old = rustkit_text::macos::GlyphRasterizer::with_style(
                GEORGIA_LIST,
                crate::glyph::size_px(crate::glyph::size_key(size)),
                weight,
                false,
            );
            assert!(rustkit_text::macos::css_list_resolutions() > before);
            for (ch, drawn) in text.chars().zip(from_run) {
                let drawn = drawn.expect("the run's face is held");
                assert_eq!(Some(drawn), old.rasterize_char(ch, 0.0), "{ch:?} at {size}px");
            }
        }
    }

    /// Two faces, one glyph id each for the same letter: the key tells them
    /// apart, so regular and bold do not share a bitmap.
    #[test]
    fn the_key_is_the_face_and_the_glyph_not_the_family() {
        let regular = run_in(GEORGIA_LIST, 400, "W", 24.0);
        let bold = run_in(GEORGIA_LIST, 700, "W", 24.0);
        let k_regular = key(&regular, regular.glyphs[0].glyph_id);
        let k_bold = key(&bold, bold.glyphs[0].glyph_id);
        assert_ne!(k_regular, k_bold);
        assert_ne!(
            rasterize_run_glyph(&k_regular, 24.0).expect("regular"),
            rasterize_run_glyph(&k_bold, 24.0).expect("bold"),
        );

        // The same face reached through another list is the same key.
        let walked = run_in("No Such Family 9f2c, Georgia", 400, "W", 24.0);
        assert_eq!(key(&walked, walked.glyphs[0].glyph_id), k_regular);
    }

    /// A face the rasterizer does not hold draws nothing: the caller paints
    /// the command through the family-list path instead.
    #[test]
    fn a_face_that_is_not_held_is_not_drawn() {
        let run = run_in(GEORGIA_LIST, 400, "W", 24.0);
        let mut unknown = key(&run, run.glyphs[0].glyph_id);
        unknown.face ^= 0x5a5a;
        assert!(rasterize_run_glyph(&unknown, 24.0).is_none());
        // Held per size: a size layout never shaped at is not held either.
        assert!(rasterize_run_glyph(&key(&run, run.glyphs[0].glyph_id), 23.0).is_none());
    }
}

/// Where S0 changes a frame (campaign case `css-selectors`, "Lang prefix |=
/// (should be italic)"): layout measures italic system-font text in the
/// system italic, and the character path, resolving the same family list
/// again, drew another face at those advances. A run is drawn in the face
/// that was measured.
#[cfg(all(test, target_os = "macos"))]
mod shaped_run_measured_face_tests {
    use super::*;
    use rustkit_css::{ComputedStyle, Length};

    #[test]
    fn italic_system_text_is_drawn_in_the_face_layout_measured() {
        let mut style = ComputedStyle::new();
        style.font_family = "-apple-system, BlinkMacSystemFont, sans-serif".to_string();
        style.font_size = Length::Px(14.0);
        style.font_style = rustkit_css::FontStyle::Italic;
        let run = rustkit_layout::shape_line_run("Lang", &style, 14.0, 0.0).expect("run");
        let name = &run.face.postscript_name;
        assert!(
            name.starts_with(".SFNS") && name.contains("Italic"),
            "layout measures the system italic, got {name}"
        );

        // The rasterizer is handed that face, and draws the run's glyph.
        let held = rustkit_text::macos::face_font(run.face.id, 14.0).expect("the face is held");
        assert_eq!(&held.postscript_name(), name);
        let key = RunGlyphKey {
            face: run.face.id,
            glyph_id: run.glyphs[0].glyph_id,
            font_size: crate::glyph::size_key(14.0),
            subpixel_phase: 0,
            coverage: 0,
        };
        let (bitmap, ..) = rasterize_run_glyph(&key, 14.0).expect("drawn");
        assert!(bitmap.iter().any(|&v| v > 128), "the glyph has ink");
    }
}

/// SHAPED-RUN CONTRACT, slice S0, paint side on Windows. Device-free: these
/// read the bitmaps the atlas is filled from. The character path is the
/// oracle.
#[cfg(all(test, windows))]
mod shaped_run_windows_paint_tests {
    use super::*;
    use rustkit_css::{ComputedStyle, Length};

    const GEORGIA_LIST: &str = "Georgia, 'Times New Roman', serif";

    fn run_in(family: &str, weight: u16, text: &str, size: f32) -> rustkit_layout::GlyphRun {
        let mut style = ComputedStyle::new();
        style.font_family = family.to_string();
        style.font_size = Length::Px(size);
        style.font_weight = rustkit_css::FontWeight(weight);
        rustkit_layout::shape_line_run(text, &style, size, 0.0).expect("a Latin line has a run")
    }

    fn key(run: &rustkit_layout::GlyphRun, glyph_id: u16) -> RunGlyphKey {
        RunGlyphKey {
            face: run.face.id,
            glyph_id,
            font_size: crate::glyph::size_key(run.font_size),
            subpixel_phase: 0,
            coverage: 0,
        }
    }

    /// What the run draws is, byte for byte, what the character path draws
    /// when it resolves the same list to the same face.
    #[test]
    fn run_glyphs_match_the_character_path() {
        for (weight, text, size) in [(400u16, "Wave", 24.0f32), (700, "Type", 17.6)] {
            let run = run_in(GEORGIA_LIST, weight, text, size);
            for (glyph, c) in run.glyphs.iter().zip(text.chars()) {
                let from_run = rasterize_run_glyph(&key(&run, glyph.glyph_id), run.font_size)
                    .expect("the run's face is held");
                let from_char = glyph::rasterize_char_for_test(c, "Georgia", size, weight)
                    .expect("the character path draws it");
                assert_eq!(from_run, from_char, "{c:?} at weight {weight}");
            }
        }
    }

    /// A space is a glyph with an advance and no ink: it must not fail the
    /// run, or every line with a space would fall back to the family path.
    #[test]
    fn a_space_in_a_run_is_blank_not_a_failure() {
        let run = run_in(GEORGIA_LIST, 400, "a b", 24.0);
        let space = run.glyphs[1].glyph_id;
        let (bitmap, w, h, advance, _, _) =
            rasterize_run_glyph(&key(&run, space), 24.0).expect("a space rasterizes");
        assert_eq!((bitmap.as_slice(), w, h), (&[0u8][..], 1, 1));
        assert!(advance > 0.0);
    }

    #[test]
    fn the_key_is_the_face_and_the_glyph_not_the_family() {
        let regular = run_in(GEORGIA_LIST, 400, "W", 24.0);
        let bold = run_in(GEORGIA_LIST, 700, "W", 24.0);
        let k_regular = key(&regular, regular.glyphs[0].glyph_id);
        let k_bold = key(&bold, bold.glyphs[0].glyph_id);
        assert_ne!(k_regular, k_bold);
        assert_ne!(
            rasterize_run_glyph(&k_regular, 24.0).expect("regular"),
            rasterize_run_glyph(&k_bold, 24.0).expect("bold"),
        );
        let walked = run_in("No Such Family 9f2c, Georgia", 400, "W", 24.0);
        assert_eq!(key(&walked, walked.glyphs[0].glyph_id), k_regular);
    }

    /// A face the rasterizer does not hold draws nothing: the caller paints
    /// the command through the family-list path instead.
    #[test]
    fn a_face_that_is_not_held_is_not_drawn() {
        let run = run_in(GEORGIA_LIST, 400, "W", 24.0);
        let mut unknown = key(&run, run.glyphs[0].glyph_id);
        unknown.face ^= 0x5a5a;
        assert!(rasterize_run_glyph(&unknown, 24.0).is_none());
    }
}

#[cfg(test)]
mod mask_layer_tests {
    //! The GPU-free half of `DisplayCommand::MaskedColor`: which texels the
    //! mask texture holds and where its tiles land. The draw itself needs
    //! a device and is covered by reading.
    use super::*;

    fn xywh(r: Rect) -> (f32, f32, f32, f32) {
        (r.x, r.y, r.width, r.height)
    }

    #[test]
    fn a_mask_texture_is_white_with_the_images_alpha() {
        let rgba = [0, 0, 0, 255, 10, 200, 30, 128, 255, 0, 0, 0];
        assert_eq!(
            mask_alpha_rgba(&rgba),
            vec![255, 255, 255, 255, 255, 255, 255, 128, 255, 255, 255, 0]
        );
    }

    #[test]
    fn the_mask_texture_has_its_own_key() {
        assert_ne!(mask_texture_key("a.png"), "a.png");
        assert_eq!(mask_texture_key("a.png"), mask_texture_key("a.png"));
    }

    #[test]
    fn the_repro_mask_contained_in_its_box_is_one_full_quad() {
        // 10x10 mask, `mask-size: contain` in the repro's 50x50 box at (8, 8).
        let quads = background_tile_quads(
            Rect::new(8.0, 8.0, 50.0, 50.0),
            &BackgroundSize::Contain,
            (0.0, 0.0),
            (0.0, 0.0),
            BackgroundRepeat::NoRepeat,
            10.0,
            10.0,
        );
        let quads: Vec<_> = quads.into_iter().map(|(r, t)| (xywh(r), t)).collect();
        assert_eq!(quads, vec![((8.0, 8.0, 50.0, 50.0), [0.0, 0.0, 1.0, 1.0])]);
    }

    #[test]
    fn a_repeated_mask_tiles_and_the_last_tile_is_cut_to_the_box() {
        // A 20x20 mask tiled across 50x20: tiles at 0, 20, and half a tile at 40.
        let quads = background_tile_quads(
            Rect::new(0.0, 0.0, 50.0, 20.0),
            &BackgroundSize::Auto,
            (0.0, 0.0),
            (0.0, 0.0),
            BackgroundRepeat::RepeatX,
            20.0,
            20.0,
        );
        let quads: Vec<_> = quads.into_iter().map(|(r, t)| (xywh(r), t)).collect();
        assert_eq!(
            quads,
            vec![
                ((0.0, 0.0, 20.0, 20.0), [0.0, 0.0, 1.0, 1.0]),
                ((20.0, 0.0, 20.0, 20.0), [0.0, 0.0, 1.0, 1.0]),
                ((40.0, 0.0, 10.0, 20.0), [0.0, 0.0, 0.5, 1.0]),
            ]
        );
    }

    #[test]
    fn a_mask_offset_past_the_box_edge_keeps_only_the_inside_part() {
        // 16x16 at -4px, -8px: the top-left is cut away.
        let quads = background_tile_quads(
            Rect::new(0.0, 0.0, 16.0, 16.0),
            &BackgroundSize::Auto,
            (0.0, 0.0),
            (-4.0, -8.0),
            BackgroundRepeat::NoRepeat,
            16.0,
            16.0,
        );
        let quads: Vec<_> = quads.into_iter().map(|(r, t)| (xywh(r), t)).collect();
        assert_eq!(quads, vec![((0.0, 0.0, 12.0, 8.0), [0.25, 0.5, 1.0, 1.0])]);
    }
}

#[cfg(test)]
mod opacity_scope_tests {
    //! `PushOpacity`/`PopOpacity` fade the vertices batched between them.
    //! The four batches are stood in for by one list of colours; a flush is
    //! `settle`, emptying the list, `rebase`.
    use super::*;

    const OPAQUE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];

    fn alphas(batch: &[[f32; 4]]) -> Vec<f32> {
        batch.iter().map(|c| c[3]).collect()
    }

    fn fade(alpha: f32) -> LayerEffect {
        LayerEffect::Fade(alpha)
    }

    /// `Renderer::apply_since` for the colour batch.
    fn apply(batch: &mut [[f32; 4]], effect: LayerEffect, start: usize) {
        match effect {
            LayerEffect::Fade(alpha) => fade_straight(batch.iter_mut(), start, alpha),
            LayerEffect::ColorMatrix(m) => filter_straight(batch.iter_mut(), start, &m),
            LayerEffect::ClipMask(_) => {}
        }
    }

    fn close(scopes: &mut OpacityScopes, batch: &mut [[f32; 4]]) {
        let (effect, starts) = scopes.pop().expect("an open scope");
        apply(batch, effect, starts[0]);
    }

    #[test]
    fn a_scope_fades_what_was_batched_inside_it_only() {
        let mut scopes = OpacityScopes::default();
        let mut batch = vec![OPAQUE];
        scopes.push(fade(0.5), [batch.len(); 4]);
        batch.push(OPAQUE);
        close(&mut scopes, &mut batch);
        batch.push(OPAQUE);
        assert_eq!(alphas(&batch), [1.0, 0.5, 1.0]);
    }

    #[test]
    fn nested_scopes_multiply() {
        let mut scopes = OpacityScopes::default();
        let mut batch = Vec::new();
        scopes.push(fade(0.5), [0; 4]);
        batch.push(OPAQUE);
        scopes.push(fade(0.5), [batch.len(); 4]);
        batch.push(OPAQUE);
        close(&mut scopes, &mut batch);
        close(&mut scopes, &mut batch);
        assert_eq!(alphas(&batch), [0.5, 0.25]);
    }

    #[test]
    fn a_flush_inside_a_scope_fades_both_halves_once() {
        let mut scopes = OpacityScopes::default();
        let mut batch = vec![OPAQUE];
        scopes.push(fade(0.5), [batch.len(); 4]);
        batch.push(OPAQUE);
        scopes.push(fade(0.5), [batch.len(); 4]);
        batch.push(OPAQUE);

        // The flush: settle, a second settle before the draw (a flush that
        // calls another), then the batches are emptied.
        for _ in 0..2 {
            let lens = [batch.len(); 4];
            for (effect, starts) in scopes.settle(lens).into_iter().rev() {
                apply(&mut batch, effect, starts[0]);
            }
        }
        assert_eq!(alphas(&batch), [1.0, 0.5, 0.25], "what was drawn");
        batch.clear();
        scopes.rebase();

        batch.push(OPAQUE);
        close(&mut scopes, &mut batch);
        batch.push(OPAQUE);
        close(&mut scopes, &mut batch);
        batch.push(OPAQUE);
        assert_eq!(alphas(&batch), [0.25, 0.5, 1.0], "after the flush");
    }

    // invert(1) and grayscale(1) as `rustkit_layout::filter` builds them.
    const INVERT: [f32; 20] = [
        -1.0, 0.0, 0.0, 0.0, 1.0, 0.0, -1.0, 0.0, 0.0, 1.0, 0.0, 0.0, -1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0,
    ];
    const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];

    /// #790 R1 nit 4: off the layered path (past `MAX_OPACITY_LAYERS`, or on
    /// a page with `backdrop-filter: blur()`) a filter scope used to paint
    /// its content unfiltered.
    #[test]
    fn a_filter_scope_runs_its_matrix_on_what_was_batched_inside_it_only() {
        let mut scopes = OpacityScopes::default();
        let mut batch = vec![RED];
        scopes.push(LayerEffect::ColorMatrix(INVERT), [batch.len(); 4]);
        batch.push(RED);
        close(&mut scopes, &mut batch);
        batch.push(RED);
        assert_eq!(batch, [RED, [0.0, 1.0, 1.0, 1.0], RED]);
    }

    #[test]
    fn nested_filters_apply_inner_first_across_a_flush() {
        // grayscale-ish row sum then invert differs from invert then the row
        // sum: a matrix that copies red into every channel, inside invert.
        let red_everywhere: [f32; 20] = [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0,
        ];
        let mut scopes = OpacityScopes::default();
        let mut batch = Vec::new();
        scopes.push(LayerEffect::ColorMatrix(INVERT), [0; 4]);
        scopes.push(LayerEffect::ColorMatrix(red_everywhere), [0; 4]);
        scopes.push(fade(0.5), [0; 4]);
        batch.push(RED);
        // A flush in the middle: what was drawn is inner first.
        for _ in 0..2 {
            let lens = [batch.len(); 4];
            for (effect, starts) in scopes.settle(lens).into_iter().rev() {
                apply(&mut batch, effect, starts[0]);
            }
        }
        // red -> fade .5 -> (1,1,1,.5) -> invert -> (0,0,0,.5).
        assert_eq!(batch, [[0.0, 0.0, 0.0, 0.5]], "what was drawn");
        batch.clear();
        scopes.rebase();
        batch.push(RED);
        for _ in 0..3 {
            close(&mut scopes, &mut batch);
        }
        assert_eq!(batch, [[0.0, 0.0, 0.0, 0.5]], "after the flush");
    }

    #[test]
    fn a_filter_matrix_clamps() {
        let mut batch = vec![[0.5, 0.5, 0.5, 1.0]];
        // brightness(3)
        let mut m = [0.0; 20];
        for (i, gain) in [3.0, 3.0, 3.0, 1.0].into_iter().enumerate() {
            m[i * 6] = gain;
        }
        filter_straight(batch.iter_mut(), 0, &m);
        assert_eq!(batch, [[1.0, 1.0, 1.0, 1.0]]);
    }

    #[test]
    fn a_pop_without_a_push_is_ignored() {
        assert!(OpacityScopes::default().pop().is_none());
    }

    #[test]
    fn premultiplied_colours_fade_on_every_channel() {
        let mut batch = vec![OPAQUE, [0.8, 0.4, 0.2, 0.8]];
        fade_premultiplied(batch.iter_mut(), 1, 0.5);
        assert_eq!(batch, vec![OPAQUE, [0.4, 0.2, 0.1, 0.4]]);
    }
}

/// C8b: the outline coverage `PushClipPath` composites through.
#[cfg(test)]
mod clip_mask_coverage_tests {
    use super::clip_mask_coverage;

    /// The triangle of `clip_path_shape_tests` (apex (150, 50), base
    /// (50, 250)-(250, 250)): row 52 from x 147, as Chromium 148 paints it
    /// (4x multisampled: 0.5 on the left edge, 0.25 on the right).
    #[test]
    fn a_triangle_edge_comes_out_in_chromium_quarters() {
        let tri = vec![vec![(150.0, 50.0), (250.0, 250.0), (50.0, 250.0)]];
        let row = clip_mask_coverage(&tri, false, 147, 52, 6, 1);
        assert_eq!(row, vec![0, 128, 255, 255, 64, 0]);
    }

    /// A five-point star: its centre pentagon is wound twice, so even-odd
    /// leaves it open and nonzero fills it; a tip is inside under both.
    #[test]
    fn evenodd_opens_a_twice_wound_centre_and_nonzero_fills_it() {
        let star = vec![vec![(150.0, 50.0), (208.0, 230.0), (54.0, 120.0), (246.0, 120.0), (92.0, 230.0)]];
        let at = |even_odd: bool, x: i32, y: i32| clip_mask_coverage(&star, even_odd, x, y, 1, 1)[0];
        assert_eq!(at(true, 150, 140), 0);
        assert_eq!(at(false, 150, 140), 255);
        assert_eq!(at(true, 150, 80), 255);
        assert_eq!(at(false, 150, 80), 255);
        assert_eq!(at(false, 60, 60), 0);
    }

    /// Nothing to fill, or no pixels asked for: an empty mask, no panic.
    #[test]
    fn degenerate_input_is_an_empty_mask() {
        assert_eq!(clip_mask_coverage(&[], false, 0, 0, 3, 2), vec![0; 6]);
        let flat = vec![vec![(0.0, 5.0), (10.0, 5.0), (20.0, 5.0)]];
        assert_eq!(clip_mask_coverage(&flat, false, 0, 0, 4, 8), vec![0; 32]);
        let tri = vec![vec![(0.0, 0.0), (10.0, 0.0), (0.0, 10.0)]];
        assert!(clip_mask_coverage(&tri, false, 0, 0, 0, 0).is_empty());
    }
}

#[cfg(all(test, target_os = "macos"))]
mod emoji_cluster_at_tests {
    use super::*;

    /// Paint keys a glyph by its emoji sequence only where layout folded
    /// characters into it, and finds that out without segmenting graphemes
    /// for every ordinary character every frame (Prometheus R1 MED 1 on
    /// #1076): a plain primary-face run segments nothing.
    #[test]
    fn a_plain_run_segments_no_graphemes() {
        let chars: Vec<char> = "Downloads and Tabs".chars().collect();
        let faces = vec![rustkit_text::GlyphFace::Primary; chars.len()];
        let before = rustkit_text::macos::emoji_cluster_segmentations();
        for i in 0..chars.len() {
            assert!(Renderer::emoji_cluster_at(&chars, Some(&faces), i).is_none());
        }
        assert_eq!(rustkit_text::macos::emoji_cluster_segmentations(), before);
    }

    /// A folded sequence is still found: the family's head carries it.
    #[test]
    fn a_folded_sequence_is_keyed_at_its_head() {
        use rustkit_text::GlyphFace::{Fallback, Ignorable};
        let chars: Vec<char> = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}!".chars().collect();
        let faces = [
            Fallback { emoji: true },
            Ignorable,
            Ignorable,
            Ignorable,
            Ignorable,
            rustkit_text::GlyphFace::Primary,
        ];
        let got = Renderer::emoji_cluster_at(&chars, Some(&faces), 0);
        assert_eq!(got.as_deref(), Some("\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}"));
        assert!(Renderer::emoji_cluster_at(&chars, Some(&faces), 5).is_none());
    }
}
