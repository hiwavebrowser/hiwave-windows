//! Counters of one `Renderer::execute`: what a frame cost and where.
//!
//! They exist for the scroll-cost measurements (a scrolled frame of a
//! 20,000-command page took 426 ms on the Mac after threads P3, #703) and for
//! tests that pin how often a frame flushes. Counting is a few integer adds
//! per command; the parts that cost more (timing the overlap check, sorting
//! emitted quads into on- and off-screen) only run while
//! `Renderer::set_measure` is on.

use std::sync::atomic::{AtomicU64, Ordering};

/// What the last `Renderer::execute` did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameStats {
    /// Commands in the list.
    pub commands: u64,
    /// Commands skipped as wholly outside the viewport (see `cull`).
    pub culled: u64,
    /// Of the culled commands, those skipped in runs by the window scroll index.
    pub indexed_skipped: u64,
    /// The window scroll index was built for this list during this draw.
    pub index_rebuilt: bool,
    /// Solid fills that reached the glyph-overlap check with glyphs batched.
    pub overlap_checks: u64,
    /// Batched glyph quads those checks compared a fill against.
    pub overlap_comparisons: u64,
    /// Time spent in the overlap check, in nanoseconds (measure mode only).
    pub overlap_ns: u64,
    /// Flushes forced mid-list because a fill landed on batched glyphs.
    pub overlap_flushes: u64,
    /// Render passes that drew batched geometry.
    pub batch_flushes: u64,
    /// `queue.submit` calls.
    pub submits: u64,
    /// Times the list was walked again this frame because the glyph atlas
    /// started over while it was recorded: 0, 1 or 2. The frame shown is
    /// the last walk's; when `per_pass`, that walk was a pass at a time.
    pub rebuilds: u64,
    /// The frame's glyphs did not fit the atlas, so its last walk was drawn
    /// a pass per layer with each pass submitted as it was recorded (the
    /// path before LAT13), from an empty atlas.
    pub per_pass: bool,
    /// Quads handed to the GPU (colors, glyphs, images).
    pub quads: u64,
    /// Outline clip masks (`PushClipPath`) rasterised on the CPU and
    /// uploaded this frame, i.e. not found in the mask cache.
    pub clip_masks_rasterized: u64,
    /// Of those, quads with no pixel inside the viewport (measure mode only).
    pub quads_offscreen: u64,
    /// Vertex and index bytes the frame's batched draws uploaded (the draw
    /// arena). Glyph-atlas, image and clip-mask texture writes are not in it.
    pub bytes_uploaded: u64,
    /// Draw calls issued (each batch run, each layer composite): a gradient is its own image run.
    pub draws: u64,
    /// Gradients baked into textures this frame (SCROLL-LAG-2 A2b), and the texels and time it took.
    pub gradient_bakes: u64,
    pub gradient_bake_texels: u64,
    pub gradient_bake_ns: u64,
}

/// What one kind of display command cost the last measured frame
/// (`Renderer::set_measure`): SCROLL-LAG-2's count of which commands make a
/// scrolled frame's quads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KindStats {
    /// Commands of the kind that reached the renderer's batching.
    pub drawn: u64,
    /// Commands of the kind culled as wholly outside the viewport.
    pub culled: u64,
    /// Quads (4 vertices) those commands added to the batches.
    pub quads: u64,
}

/// `queue.submit` count: submissions happen behind `&self`, so the counter
/// is atomic rather than a plain field.
#[derive(Debug, Default)]
pub(crate) struct SubmitCounter(AtomicU64);

impl SubmitCounter {
    pub(crate) fn bump(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn take(&self) -> u64 {
        self.0.swap(0, Ordering::Relaxed)
    }

    pub(crate) fn add(&self, n: u64) {
        self.0.fetch_add(n, Ordering::Relaxed);
    }
}

/// Quads in a 4-vertex-per-quad batch whose bounding box misses
/// `[0, w] x [0, h]`.
pub(crate) fn offscreen_quads<V>(verts: &[V], pos: impl Fn(&V) -> [f32; 2], w: f32, h: f32) -> u64 {
    verts
        .chunks_exact(4)
        .filter(|quad| {
            let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
            for v in *quad {
                let [x, y] = pos(v);
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
            x1 <= 0.0 || y1 <= 0.0 || x0 >= w || y0 >= h
        })
        .count() as u64
}
