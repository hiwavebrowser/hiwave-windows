use super::parse_length;
use crate::text::GlyphRun;
use crate::{FilterStep, Rect, TextControlKind};
use rustkit_css::Color;

/// One corner's used radii in px: the horizontal and vertical semi-axes of
/// its quarter ellipse. A circle has `h == v`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CornerRadius {
    pub h: f32,
    pub v: f32,
}

impl CornerRadius {
    /// A quarter circle of radius `r`.
    pub fn circular(r: f32) -> Self {
        Self { h: r, v: r }
    }

    /// A corner with either radius zero is square (CSS Backgrounds 3 §5.1).
    pub fn is_zero(&self) -> bool {
        self.h <= 0.0 || self.v <= 0.0
    }

    /// The radii of the curve `dx` in from the vertical edge and `dy` in from
    /// the horizontal one: the padding edge for border widths (§5.2). Square
    /// once either inset swallows its radius.
    pub fn inset(&self, dx: f32, dy: f32) -> Self {
        let inner = Self {
            h: (self.h - dx).max(0.0),
            v: (self.v - dy).max(0.0),
        };
        if inner.is_zero() {
            Self::default()
        } else {
            inner
        }
    }

    /// The radii of a shadow's corner when the box's shape is grown by
    /// `spread` px, or shrunk by a negative one (CSS Backgrounds 3 §6.1.1).
    ///
    /// A radius grows by the spread. One smaller than the spread grows by
    /// less, `spread * (1 + (r / spread - 1)^3)`, so a nearly square corner
    /// stays nearly square and a square one stays square.
    pub fn spread(&self, spread: f32) -> Self {
        if self.is_zero() || spread == 0.0 {
            return *self;
        }
        let grow = |r: f32| {
            if spread > 0.0 && r < spread {
                r + spread * (1.0 + (r / spread - 1.0).powi(3))
            } else {
                (r + spread).max(0.0)
            }
        };
        let out = Self {
            h: grow(self.h),
            v: grow(self.v),
        };
        if out.is_zero() {
            Self::default()
        } else {
            out
        }
    }
}

/// Border radius values for each corner.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BorderRadius {
    pub top_left: CornerRadius,
    pub top_right: CornerRadius,
    pub bottom_right: CornerRadius,
    pub bottom_left: CornerRadius,
}

impl BorderRadius {
    /// Create uniform, circular border radius.
    pub fn uniform(radius: f32) -> Self {
        let corner = CornerRadius::circular(radius);
        Self {
            top_left: corner,
            top_right: corner,
            bottom_right: corner,
            bottom_left: corner,
        }
    }

    /// Check if every corner is square (no rounding).
    pub fn is_zero(&self) -> bool {
        self.top_left.is_zero()
            && self.top_right.is_zero()
            && self.bottom_right.is_zero()
            && self.bottom_left.is_zero()
    }

    /// The radii as they are used on a `width` x `height` box: negative
    /// values dropped, a corner with one zero radius made square, and all of
    /// them scaled by one factor so that adjacent corners do not overlap
    /// (CSS Backgrounds 3 §5.5):
    /// `f = min(1, width / (two radii along a horizontal side), height / (two
    /// radii along a vertical side))`.
    ///
    /// One factor for all eight radii keeps every corner's shape. It is
    /// applied as `side * (r / sum)` for the side that overlaps most, so two
    /// equal radii on that side come out at exactly half of it: four equal
    /// circular radii give `min(r, width / 2, height / 2)` to the bit.
    pub fn fitted(&self, width: f32, height: f32) -> Self {
        let clean = |c: CornerRadius| {
            let c = CornerRadius {
                h: c.h.max(0.0),
                v: c.v.max(0.0),
            };
            if c.is_zero() {
                CornerRadius::default()
            } else {
                c
            }
        };
        let (tl, tr, br, bl) = (
            clean(self.top_left),
            clean(self.top_right),
            clean(self.bottom_right),
            clean(self.bottom_left),
        );
        // The side whose radii overlap most: (side length, sum of its two).
        let mut tightest: Option<(f32, f32)> = None;
        for (side, sum) in [
            (width.max(0.0), tl.h + tr.h),
            (width.max(0.0), bl.h + br.h),
            (height.max(0.0), tl.v + bl.v),
            (height.max(0.0), tr.v + br.v),
        ] {
            let tighter = match tightest {
                Some((s, total)) => side / sum < s / total,
                None => true,
            };
            if sum > side && tighter {
                tightest = Some((side, sum));
            }
        }
        let Some((side, sum)) = tightest else {
            return Self {
                top_left: tl,
                top_right: tr,
                bottom_right: br,
                bottom_left: bl,
            };
        };
        let scale = |c: CornerRadius| CornerRadius {
            h: side * (c.h / sum),
            v: side * (c.v / sum),
        };
        Self {
            top_left: scale(tl),
            top_right: scale(tr),
            bottom_right: scale(br),
            bottom_left: scale(bl),
        }
    }

    /// The radii of the same box drawn `sx` times as wide and `sy` times as
    /// tall.
    pub fn scaled(&self, sx: f32, sy: f32) -> Self {
        let scale = |c: CornerRadius| CornerRadius {
            h: c.h * sx,
            v: c.v * sy,
        };
        Self {
            top_left: scale(self.top_left),
            top_right: scale(self.top_right),
            bottom_right: scale(self.bottom_right),
            bottom_left: scale(self.bottom_left),
        }
    }

    /// The radii of this shape grown by `spread` px on every side: the
    /// corners of a box shadow (see `CornerRadius::spread`).
    pub fn spread(&self, spread: f32) -> Self {
        Self {
            top_left: self.top_left.spread(spread),
            top_right: self.top_right.spread(spread),
            bottom_right: self.bottom_right.spread(spread),
            bottom_left: self.bottom_left.spread(spread),
        }
    }
}

/// A paint command for rendering.
/// `PartialEq` (SKIP-IDENTICAL-RENDER): two lists of equal commands draw the same frame. Floats compare
/// as floats, so a NaN anywhere makes a list unequal to itself: drawn, never wrongly skipped.
#[derive(Debug, Clone, PartialEq)]
pub enum DisplayCommand {
    /// Fill a rectangle with a solid color.
    SolidColor(Color, Rect),
    /// Fill a rounded rectangle with a solid color.
    RoundedRect {
        color: Color,
        rect: Rect,
        radius: BorderRadius,
    },
    /// Draw a border.
    Border {
        color: Color,
        rect: Rect,
        top: f32,
        right: f32,
        bottom: f32,
        left: f32,
    },
    /// Draw text.
    Text {
        text: String,
        x: f32,
        y: f32,
        color: Color,
        font_size: f32,
        font_family: String,
        font_weight: u16,
        font_style: u8,
        /// ADVANCE CONTRACT (text-stack unification, 2026-07-11): per-char
        /// horizontal advances from the LAYOUT shaper. When present, paint
        /// places glyphs at these advances instead of re-deriving its own —
        /// layout width and painted ink stay in lockstep (the ~3-4% drift
        /// class). None = legacy paths (forms/svg placeholders); the
        /// renderer falls back to its own advances.
        advances: Option<Vec<f32>>,
        /// Baseline ascent from the layout shaper (same contract): paint
        /// positions the baseline at y + ascent instead of consulting a
        /// third per-glyph shaper.
        ascent: Option<f32>,
        /// SHAPED-RUN CONTRACT, slice S0
        /// (docs/SHAPED_RUN_CONTRACT_2026-09-30.md): the frozen run layout
        /// shaped for this line. When present, paint places ITS glyph ids
        /// from ITS face and resolves no family list; `advances` is then
        /// this run's per-character projection and `font_family` is kept
        /// for the old path only. `None` where the run is outside the slice
        /// (a fallback character, an emoji, a platform whose shaper does
        /// not name its face) and on the legacy callers; paint then walks
        /// `text` as before. A lane that edits the emitter keeps this field.
        run: Option<std::sync::Arc<GlyphRun>>,
        /// FACE CONTRACT: the face each character was measured in
        /// (`rustkit_text::macos::select_face`, ONE decision per character,
        /// parallel to `advances`). Paint draws every character from the
        /// recorded face, colour or mask, and never decides a face itself,
        /// so the advance it owes and the glyph it draws are layout's. `None`
        /// on the legacy callers (paint then decides with the same function
        /// on its own font) and wherever `advances` is `None`.
        faces: Option<Vec<rustkit_text::GlyphFace>>,
        /// The glyphs are drawn from the undilated outline (Skia's path for
        /// unhinted text on macOS: `-webkit-font-smoothing: antialiased`,
        /// `text-rendering: geometricPrecision`). `false`, the default, is
        /// Chrome's normal macOS text: CoreGraphics-smoothed (dilated)
        /// masks with Skia's mask pre-blend for the text colour
        /// (`ComputedStyle::text_dilated`).
        undilated: bool,
    },
    /// Draw text decoration line (underline, strikethrough, overline).
    TextDecoration {
        x: f32,
        y: f32,
        width: f32,
        thickness: f32,
        color: Color,
        style: TextDecorationStyleValue,
    },
    /// Draw an image.
    Image {
        /// URL or cache key of the image
        url: String,
        /// Source rectangle in the image (for sprites or cropping)
        src_rect: Option<Rect>,
        /// Destination rectangle on screen
        dest_rect: Rect,
        /// Object-fit mode
        object_fit: ObjectFit,
        /// The element's content box: the object-fit container. The painter
        /// re-fits the decoded texture into it, because `dest_rect` was
        /// computed from whatever natural size layout knew (a placeholder
        /// when the image had not loaded yet) and is not clipped.
        content_box: Rect,
        /// `object-position` as a fraction of the free space per axis…
        object_position: (f32, f32),
        /// …plus a pixel offset (`right 10px` is 100% and -10px).
        object_position_offset: (f32, f32),
        /// Opacity (0.0 - 1.0)
        opacity: f32,
        /// The box's computed CSS `color` — what `currentColor` resolves to
        /// when the image is a vector document painted in place (an inline
        /// `<svg>` icon). Raster images ignore it.
        current_color: Color,
    },
    /// Draw a background image.
    BackgroundImage {
        /// URL or cache key of the image
        url: String,
        /// Destination rectangle
        rect: Rect,
        /// Background size
        size: BackgroundSize,
        /// Background position (0-1 range)
        position: (f32, f32),
        /// Px added to the position: a `background-position` length
        /// (`10px 20px`, a sprite's `-40px -30px`). Zero on an axis
        /// positioned by a percentage or keyword.
        offset: (f32, f32),
        /// Background repeat
        repeat: BackgroundRepeat,
    },
    /// Paint `color` through the alpha of a mask image (CSS Masking 1 §6):
    /// the icon idiom `background-color: currentColor; mask-image:
    /// url(icon.svg)`. The mask image is sized, positioned and repeated in
    /// `rect` exactly as a `BackgroundImage` is (see [`background_tiles`]),
    /// and nothing paints outside `rect`. Where the mask is transparent
    /// nothing paints; where it is opaque, `color` does.
    MaskedColor {
        /// The colour seen through the mask (the box's background colour).
        color: Color,
        /// URL or cache key of the mask image.
        url: String,
        /// The mask positioning area (the `mask-origin` box).
        rect: Rect,
        /// `mask-size`, resolved as `BackgroundImage::size` is.
        size: BackgroundSize,
        /// `mask-position` fractions (0-1).
        position: (f32, f32),
        /// `mask-position` px offsets.
        offset: (f32, f32),
        /// `mask-repeat`.
        repeat: BackgroundRepeat,
    },
    /// Draw a box shadow.
    BoxShadow {
        /// Shadow offset X
        offset_x: f32,
        /// Shadow offset Y
        offset_y: f32,
        /// Blur radius
        blur_radius: f32,
        /// Spread radius
        spread_radius: f32,
        /// Shadow color
        color: Color,
        /// Box rectangle (shadow is drawn outside this box, or inside if inset)
        rect: Rect,
        /// The box's used border-box corner radii. The shadow's shape is
        /// this shape moved and spread, and an outer shadow is clipped to
        /// outside this shape (CSS Backgrounds 3 §6.1).
        border_radius: BorderRadius,
        /// Whether this is an inset shadow
        inset: bool,
    },
    /// Apply a backdrop filter (blur, grayscale, etc.) to the pixels behind this rectangle.
    BackdropFilter {
        /// The rectangle to apply the filter to.
        rect: Rect,
        /// Border radius for clipping.
        border_radius: BorderRadius,
        /// The filter list's steps, in order; never empty.
        steps: Vec<FilterStep>,
        /// How many groups (`PushOpacity` / `PushFilter`) the box itself
        /// opened before this command. The backdrop is what is painted
        /// below them (Filter Effects 2 §3: up to the backdrop root); the
        /// filtered backdrop is drawn inside them, so the box's opacity
        /// fades it with the box, as in Chromium.
        own_groups: u8,
    },
    /// Draw a linear gradient.
    LinearGradient {
        rect: Rect,
        direction: rustkit_css::GradientDirection,
        stops: Vec<rustkit_css::ColorStop>,
        repeating: bool,
        border_radius: BorderRadius,
    },
    /// Draw a radial gradient.
    RadialGradient {
        rect: Rect,
        shape: rustkit_css::RadialShape,
        size: rustkit_css::RadialSize,
        center: (f32, f32),
        stops: Vec<rustkit_css::ColorStop>,
        repeating: bool,
        border_radius: BorderRadius,
    },
    /// Draw a conic gradient.
    ConicGradient {
        rect: Rect,
        from_angle: f32,
        center: (f32, f32),
        stops: Vec<rustkit_css::ColorStop>,
        repeating: bool,
        border_radius: BorderRadius,
    },
    /// Draw a text input field.
    TextInput {
        rect: Rect,
        value: String,
        placeholder: String,
        font_size: f32,
        text_color: Color,
        placeholder_color: Color,
        background_color: Color,
        border_color: Color,
        border_width: f32,
        focused: bool,
        caret_position: Option<usize>,
        /// The control's computed font — the renderer used to paint every
        /// control in a hardcoded sans-serif 400.
        font_family: String,
        font_weight: u16,
        /// Resolved author padding `[top, right, bottom, left]` (px, zero for
        /// a bare UA control). `rect` is the border box; the text line is
        /// seated inside border + padding, as Chrome's inner editor is.
        padding: [f32; 4],
        /// Which control this is; see `TextControlKind`.
        kind: TextControlKind,
        /// The selected characters `[start, end)` of `value` when the
        /// control is focused with a non-collapsed selection: painted in
        /// [`SELECTION_COLOR`] behind the text (`forms::calculate_selection_rects`).
        selection: Option<(usize, usize)>,
        /// The value's letter-spacing, word-spacing and text-transform; the
        /// caret and selection indices stay in `value`'s characters.
        spacing: crate::forms::TextInputSpacing,
    },
    /// Draw a list box (`<select>` with `size > 1` or `multiple`): one row
    /// per option inside the frame, the selected rows highlighted, rows past
    /// the frame clipped.
    ListBox {
        rect: Rect,
        options: Vec<String>,
        /// Indices into `options` of the selected rows.
        selected: Vec<usize>,
        row_height: f32,
        font_size: f32,
        font_family: String,
        font_weight: u16,
        text_color: Color,
        background_color: Color,
        border_color: Color,
        border_width: f32,
    },
    /// Draw a button.
    Button {
        rect: Rect,
        label: String,
        font_size: f32,
        text_color: Color,
        background_color: Color,
        border_color: Color,
        border_width: f32,
        border_radius: f32,
        pressed: bool,
        focused: bool,
        /// See `TextInput::font_family` / `padding`.
        font_family: String,
        font_weight: u16,
        padding: [f32; 4],
    },
    /// Draw a focus ring around an element.
    FocusRing {
        rect: Rect,
        color: Color,
        width: f32,
        offset: f32,
    },
    /// Draw a text caret (cursor).
    Caret {
        x: f32,
        y: f32,
        height: f32,
        color: Color,
    },
    /// Push a clip rect (for overflow handling).
    PushClip(Rect),
    /// Push a clip rect whose corners are rounded.
    ///
    /// `overflow` other than `visible` clips descendants to the padding box,
    /// and when the box has a border radius that clip is round. Emitting
    /// `PushClip` here instead loses the corner notches: a child painting its
    /// own background fills the square corner the parent's radius cut away.
    PushClipRounded { rect: Rect, radius: BorderRadius },
    /// Push a clip to an outline (`clip-path: polygon()`, `path()`,
    /// `shape()`; C8b), closed by `PopClip` like every clip. `contours` are
    /// closed polygons in document space, flattened; a point is inside by
    /// the nonzero rule, or the even-odd rule when `even_odd`. `rect` is
    /// their bounding box: a painter that cannot clip to an outline clips
    /// to it, which never shows more than the outline's own box.
    PushClipPath {
        rect: Rect,
        contours: Vec<Vec<(f32, f32)>>,
        even_odd: bool,
    },
    /// Solid borders around a border box with rounded corners. `rect` is
    /// the border box, `widths`/`colors` are `[top, right, bottom, left]`,
    /// and `radius` is the outer (border-edge) radius. The inner (padding)
    /// edge curves with `radius − width` per axis (CSS Backgrounds 3 §5.2).
    /// The side strips alone painted a square frame around a rounded
    /// background.
    RoundedBorder {
        rect: Rect,
        widths: [f32; 4],
        colors: [Color; 4],
        radius: BorderRadius,
    },
    /// Pop clip rect.
    PopClip,
    /// Start stacking context.
    PushStackingContext { z_index: i32, rect: Rect },
    /// End stacking context.
    PopStackingContext,
    /// Push a 2D transform matrix.
    /// The matrix is [a, b, c, d, e, f] representing:
    /// | a c e |
    /// | b d f |
    /// | 0 0 1 |
    /// Origin is the point around which the transform is applied.
    PushTransform {
        matrix: [f32; 6],
        origin: (f32, f32),
    },
    /// Pop a transform matrix.
    PopTransform,
    /// Fade everything up to the matching `PopOpacity` by this factor (CSS
    /// Color 4 §4 `opacity`, strictly between 0 and 1: a box at 0 emits
    /// nothing and a box at 1 needs no scope). Scopes nest and multiply.
    ///
    /// The group is to be faded as one picture: a child over its parent's
    /// background does not show the background through it. A painter that
    /// cannot draw the scope into a layer of its own fades each command
    /// instead, which differs only where the group's paint overlaps itself.
    PushOpacity(f32),
    /// End the innermost opacity scope.
    PopOpacity,
    /// Paint everything up to the matching `PopFilter` as one group and lay
    /// it down through this 4x5 row-major colour matrix, applied to
    /// unpremultiplied colour and clamped: the colour-matrix functions of
    /// CSS `filter` (Filter Effects 1 §13), composed in order. Scopes nest.
    PushFilter([f32; 20]),
    /// End the innermost filter scope.
    PopFilter,

    /// Start of a `position: fixed` box whose containing block is the
    /// viewport. What follows, up to the matching `PopViewportFixed`, does
    /// not move when the page scrolls. The pair draws nothing and the list
    /// stays in document coordinates: whoever draws a scrolled page undoes
    /// the scroll for this run (`Renderer::set_scroll_offset`). Runs do
    /// not nest: a fixed box inside one is already held.
    PushViewportFixed,
    /// End of a `PushViewportFixed` run.
    PopViewportFixed,

    /// Start of a `position: sticky` box that sticks to the window. What
    /// follows, up to the matching `PopWindowSticky`, is drawn moved by what
    /// the rule gives at the page's scroll, which only whoever draws the list
    /// knows (`Renderer::set_scroll_offset`), so a window scroll does not
    /// build the list again. These nest.
    PushWindowSticky(rustkit_css::StickyRule),
    /// End of a `PushWindowSticky` run.
    PopWindowSticky,

    /// Draw text with a gradient fill (for background-clip: text effect).
    GradientText {
        text: String,
        x: f32,
        y: f32,
        font_size: f32,
        font_family: String,
        font_weight: u16,
        font_style: u8,
        gradient: rustkit_css::Gradient,
        rect: Rect,
        /// ADVANCE CONTRACT — same semantics as Text: layout's per-char
        /// advances and ascent; paint places, never re-measures.
        advances: Option<Vec<f32>>,
        ascent: Option<f32>,
        /// FACE CONTRACT — same record as `Text::faces`: the face each
        /// character was measured in, parallel to `advances`. Paint takes
        /// that face's glyph as a coverage mask and tints it with the
        /// gradient (a colour face's artwork by its alpha); it decides no
        /// face itself. `None` wherever `advances` is `None`.
        faces: Option<Vec<rustkit_text::GlyphFace>>,
    },

    // SVG-specific commands
    /// Fill a rectangle with solid color.
    FillRect { rect: Rect, color: Color },
    /// Stroke a rectangle.
    StrokeRect {
        rect: Rect,
        color: Color,
        width: f32,
    },
    /// Fill a circle.
    FillCircle {
        cx: f32,
        cy: f32,
        radius: f32,
        color: Color,
    },
    /// Stroke a circle.
    StrokeCircle {
        cx: f32,
        cy: f32,
        radius: f32,
        color: Color,
        width: f32,
    },
    /// Fill an ellipse.
    FillEllipse { rect: Rect, color: Color },
    /// Draw a line.
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        color: Color,
        width: f32,
    },
    /// Draw a polyline (connected line segments).
    Polyline {
        points: Vec<(f32, f32)>,
        color: Color,
        width: f32,
    },
    /// Fill a polygon.
    FillPolygon {
        points: Vec<(f32, f32)>,
        color: Color,
    },
    /// Consecutive same-colour convex quadrilaterals of a vector fill.
    /// Each uses the same two triangles as a four-point FillPolygon.
    FillQuads {
        quads: std::sync::Arc<[[(f32, f32); 4]]>,
        color: Color,
    },
    /// Fill a convex polygon whose colour varies linearly across it: one
    /// colour per point (`colors[i]` at `points[i]`), blended between them
    /// as the renderer's triangles interpolate, non-premultiplied. An SVG
    /// linear gradient between two neighbouring stops is exactly this, so a
    /// gradient fill is a few of these instead of one flat polygon per
    /// pixel (SVG-GRADIENT-SHADED).
    GradientPolygon {
        points: Vec<(f32, f32)>,
        colors: Vec<Color>,
    },
    /// Stroke a polygon.
    StrokePolygon {
        points: Vec<(f32, f32)>,
        color: Color,
        width: f32,
    },
}

/// Text decoration style for display commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextDecorationStyleValue {
    Solid,
    Double,
    Dotted,
    Dashed,
    Wavy,
}

/// CSS object-fit values for images.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ObjectFit {
    /// Fill the box, possibly distorting the image
    #[default]
    Fill,
    /// Scale to fit inside the box, preserving aspect ratio
    Contain,
    /// Scale to cover the box, preserving aspect ratio
    Cover,
    /// Don't scale the image
    None,
    /// Like contain but never scale up
    ScaleDown,
}

impl ObjectFit {
    /// Parse from CSS value
    pub fn from_css(value: &str) -> Self {
        match value.trim().to_lowercase().as_str() {
            "fill" => ObjectFit::Fill,
            "contain" => ObjectFit::Contain,
            "cover" => ObjectFit::Cover,
            "none" => ObjectFit::None,
            "scale-down" => ObjectFit::ScaleDown,
            _ => ObjectFit::default(),
        }
    }

    /// Calculate the image rectangle within a container
    pub fn compute_rect(
        &self,
        container: Rect,
        image_width: f32,
        image_height: f32,
        position: (f32, f32),
    ) -> ImageDrawRect {
        if image_width == 0.0 || image_height == 0.0 {
            return ImageDrawRect {
                dest: container,
                src: None,
            };
        }

        let image_aspect = image_width / image_height;
        let container_aspect = container.width / container.height;

        let (draw_width, draw_height) = match self {
            ObjectFit::Fill => (container.width, container.height),

            ObjectFit::Contain => {
                if image_aspect > container_aspect {
                    (container.width, container.width / image_aspect)
                } else {
                    (container.height * image_aspect, container.height)
                }
            }

            ObjectFit::Cover => {
                if image_aspect > container_aspect {
                    (container.height * image_aspect, container.height)
                } else {
                    (container.width, container.width / image_aspect)
                }
            }

            ObjectFit::None => (image_width, image_height),

            ObjectFit::ScaleDown => {
                if image_width <= container.width && image_height <= container.height {
                    (image_width, image_height)
                } else if image_aspect > container_aspect {
                    (container.width, container.width / image_aspect)
                } else {
                    (container.height * image_aspect, container.height)
                }
            }
        };

        let x = container.x + (container.width - draw_width) * position.0;
        let y = container.y + (container.height - draw_height) * position.1;

        ImageDrawRect {
            dest: Rect {
                x,
                y,
                width: draw_width,
                height: draw_height,
            },
            src: None,
        }
    }
}

impl ObjectFit {
    /// Where an image paints and which part of it shows (CSS Images 3
    /// §5.5 `object-fit`, §5.6 `object-position`): the fitted object box,
    /// clipped to the content box, as a screen rect plus the matching
    /// normalized texture coordinates `[u0, v0, u1, v1]`.
    ///
    /// `cover` and an oversized `none` overflow the box; replaced content
    /// is clipped to it, so the overflow becomes a UV crop rather than
    /// paint outside the element. `None` when nothing is visible.
    pub fn paint_quad(
        &self,
        container: Rect,
        image_width: f32,
        image_height: f32,
        position: (f32, f32),
        offset: (f32, f32),
    ) -> Option<(Rect, [f32; 4])> {
        let positive = |v: f32| v.is_finite() && v > 0.0;
        if !(positive(container.width)
            && positive(container.height)
            && positive(image_width)
            && positive(image_height))
        {
            return None;
        }

        let mut object = self
            .compute_rect(container, image_width, image_height, position)
            .dest;
        object.x += offset.0;
        object.y += offset.1;

        let x0 = object.x.max(container.x);
        let y0 = object.y.max(container.y);
        let x1 = (object.x + object.width).min(container.x + container.width);
        let y1 = (object.y + object.height).min(container.y + container.height);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }

        let uv = [
            (x0 - object.x) / object.width,
            (y0 - object.y) / object.height,
            (x1 - object.x) / object.width,
            (y1 - object.y) / object.height,
        ];
        Some((Rect::new(x0, y0, x1 - x0, y1 - y0), uv))
    }
}

/// Result of computing image draw rectangle
#[derive(Debug, Clone)]
pub struct ImageDrawRect {
    /// Destination rectangle
    pub dest: Rect,
    /// Source rectangle (for cropping, e.g., in cover mode)
    pub src: Option<Rect>,
}

/// CSS background-size values.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum BackgroundSize {
    /// Stretch to fill
    Cover,
    /// Scale to fit
    Contain,
    /// Explicit size
    Explicit {
        width: Option<f32>,
        height: Option<f32>,
    },
    /// Auto sizing
    #[default]
    Auto,
}

impl BackgroundSize {
    /// Parse from CSS value
    pub fn from_css(value: &str) -> Self {
        match value.trim().to_lowercase().as_str() {
            "cover" => BackgroundSize::Cover,
            "contain" => BackgroundSize::Contain,
            "auto" => BackgroundSize::Auto,
            _ => {
                // Try to parse explicit size
                let parts: Vec<&str> = value.split_whitespace().collect();
                let width = parts.first().and_then(|s| parse_length(s));
                let height = parts.get(1).and_then(|s| parse_length(s));
                BackgroundSize::Explicit { width, height }
            }
        }
    }

    /// Calculate the background image size
    pub fn compute_size(&self, container: Rect, image_width: f32, image_height: f32) -> (f32, f32) {
        if image_width == 0.0 || image_height == 0.0 {
            return (0.0, 0.0);
        }

        let image_aspect = image_width / image_height;
        let container_aspect = container.width / container.height;

        match self {
            BackgroundSize::Cover => {
                if image_aspect > container_aspect {
                    (container.height * image_aspect, container.height)
                } else {
                    (container.width, container.width / image_aspect)
                }
            }

            BackgroundSize::Contain => {
                if image_aspect > container_aspect {
                    (container.width, container.width / image_aspect)
                } else {
                    (container.height * image_aspect, container.height)
                }
            }

            BackgroundSize::Auto => (image_width, image_height),

            BackgroundSize::Explicit { width, height } => match (width, height) {
                (Some(w), Some(h)) => (*w, *h),
                (Some(w), None) => (*w, *w / image_aspect),
                (None, Some(h)) => (*h * image_aspect, *h),
                (None, None) => (image_width, image_height),
            },
        }
    }
}

/// CSS background-repeat values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackgroundRepeat {
    /// Repeat in both directions
    #[default]
    Repeat,
    /// Repeat horizontally only
    RepeatX,
    /// Repeat vertically only
    RepeatY,
    /// No repeat
    NoRepeat,
    /// Space evenly
    Space,
    /// Round to fill
    Round,
}

impl BackgroundRepeat {
    /// Parse from CSS value
    pub fn from_css(value: &str) -> Self {
        match value.trim().to_lowercase().as_str() {
            "repeat" => BackgroundRepeat::Repeat,
            "repeat-x" => BackgroundRepeat::RepeatX,
            "repeat-y" => BackgroundRepeat::RepeatY,
            "no-repeat" => BackgroundRepeat::NoRepeat,
            "space" => BackgroundRepeat::Space,
            "round" => BackgroundRepeat::Round,
            _ => BackgroundRepeat::default(),
        }
    }

    /// Check if repeating on x-axis
    pub fn repeats_x(&self) -> bool {
        matches!(
            self,
            BackgroundRepeat::Repeat
                | BackgroundRepeat::RepeatX
                | BackgroundRepeat::Space
                | BackgroundRepeat::Round
        )
    }

    /// Check if repeating on y-axis
    pub fn repeats_y(&self) -> bool {
        matches!(
            self,
            BackgroundRepeat::Repeat
                | BackgroundRepeat::RepeatY
                | BackgroundRepeat::Space
                | BackgroundRepeat::Round
        )
    }
}

/// A vector mask image's paint (an SVG mask spliced in as commands),
/// recoloured for `MaskedColor`: every colour becomes `color`, and the
/// command's own alpha stays as coverage, so what paints is `color` times
/// the mask's alpha (CSS Masking 1 §6.2, `mask-mode: alpha`). Commands
/// that carry no colour (clips, transforms, raster images) are left.
pub fn tint_mask_commands(commands: &mut [DisplayCommand], color: Color) {
    let tint = |c: &mut Color| *c = Color { a: color.a * c.a, ..color };
    let tint_stops = |stops: &mut Vec<rustkit_css::ColorStop>| {
        for stop in stops {
            tint(&mut stop.color);
        }
    };
    for cmd in commands {
        match cmd {
            DisplayCommand::SolidColor(c, _)
            | DisplayCommand::RoundedRect { color: c, .. }
            | DisplayCommand::Text { color: c, .. }
            | DisplayCommand::FillRect { color: c, .. }
            | DisplayCommand::StrokeRect { color: c, .. }
            | DisplayCommand::FillCircle { color: c, .. }
            | DisplayCommand::StrokeCircle { color: c, .. }
            | DisplayCommand::FillEllipse { color: c, .. }
            | DisplayCommand::Line { color: c, .. }
            | DisplayCommand::Polyline { color: c, .. }
            | DisplayCommand::FillPolygon { color: c, .. }
            | DisplayCommand::FillQuads { color: c, .. }
            | DisplayCommand::StrokePolygon { color: c, .. }
            | DisplayCommand::MaskedColor { color: c, .. } => tint(c),
            DisplayCommand::LinearGradient { stops, .. }
            | DisplayCommand::RadialGradient { stops, .. }
            | DisplayCommand::ConicGradient { stops, .. } => tint_stops(stops),
            DisplayCommand::GradientPolygon { colors, .. } => {
                for c in colors {
                    tint(c);
                }
            }
            _ => {}
        }
    }
}
