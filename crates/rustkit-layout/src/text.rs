//! # Text Rendering Module
//!
//! Comprehensive text rendering support using DirectWrite on Windows and Core Text on macOS.
//! Provides font fallback, text shaping, text decoration, and line height calculation.
//!
//! ## Features
//!
//! - **Font Fallback Chain**: Automatic fallback for missing glyphs
//! - **Complex Script Support**: Full Unicode shaping via DirectWrite/Core Text
//! - **Text Decoration**: Underline, strikethrough, overline
//! - **Line Height**: Proper line-height calculation with various units
//! - **Font Variants**: Bold, italic, weights, stretches
//! - **Metrics**: Accurate glyph and line metrics
//! - **Bidirectional Text**: Support for mixed LTR/RTL text via UAX #9
//! - **Line Breaking**: Text wrapping with CSS word-break support via UAX #14

use rustkit_css::{
    Color, Direction as CssDirection, FontStretch, FontStyle, FontWeight, Length,
    OverflowWrap as CssOverflowWrap, TextDecorationLine, TextDecorationStyle, TextTransform,
    WhiteSpace, WordBreak as CssWordBreak,
};
use rustkit_text::bidi::{BidiInfo, Direction as BidiDirection};
use rustkit_text::GlyphFace;
use rustkit_text::line_break::{LineBreaker, OverflowWrap, WordBreak as LineBreakWordBreak};
use std::collections::HashMap;
use std::sync::RwLock;
use thiserror::Error;

#[cfg(windows)]
use rustkit_text::{
    FontCollection as RkFontCollection, FontStretch as RkFontStretch, FontStyle as RkFontStyle,
    FontWeight as RkFontWeight,
};
#[cfg(windows)]
use std::sync::Arc;

#[cfg(target_os = "macos")]
use core_foundation::base::TCFType;
#[cfg(target_os = "macos")]
use core_graphics::geometry::CGSize;
#[cfg(target_os = "macos")]
use core_text::font as ct_font;

/// Errors that can occur in text operations.
#[derive(Error, Debug)]
pub enum TextError {
    #[error("Font not found: {0}")]
    FontNotFound(String),

    #[error("Text shaping failed: {0}")]
    ShapingFailed(String),

    #[error("Font loading failed: {0}")]
    FontLoadFailed(String),

    #[error("DirectWrite error: {0}")]
    DirectWriteError(String),
}

/// A font family with fallback chain.
#[derive(Debug, Clone)]
pub struct FontFamilyChain {
    /// Primary font family name.
    pub primary: String,
    /// Fallback font families in order.
    pub fallbacks: Vec<String>,
}

impl FontFamilyChain {
    /// Create a new font family chain.
    pub fn new(primary: impl Into<String>) -> Self {
        Self {
            primary: primary.into(),
            fallbacks: Vec::new(),
        }
    }

    /// Add a fallback font.
    pub fn with_fallback(mut self, family: impl Into<String>) -> Self {
        self.fallbacks.push(family.into());
        self
    }

    /// Get all families in order (primary + fallbacks).
    pub fn all_families(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.primary.as_str()).chain(self.fallbacks.iter().map(|s| s.as_str()))
    }

    /// Create default font chain for sans-serif.
    /// Helvetica first: it is Chrome's `sans-serif` on macOS. The chain led
    /// with the system font, which is `system-ui` and a different face: a
    /// 28-character line at 16px measured 220.78 where Chrome 148 has 217.02.
    #[cfg(target_os = "macos")]
    pub fn sans_serif() -> Self {
        Self::new("Helvetica")
            .with_fallback("Helvetica Neue")
            .with_fallback("Arial")
            .with_fallback("PingFang SC")
            .with_fallback("Hiragino Sans")
            .with_fallback("sans-serif")
    }

    /// Create default font chain for sans-serif.
    /// Arial first: it is Chrome's `sans-serif` on Windows (Chrome 157, Windows 11: the same width
    /// as Arial, not Segoe UI, which is `system-ui`).
    #[cfg(windows)]
    pub fn sans_serif() -> Self {
        Self::new("Arial")
            .with_fallback("Segoe UI")
            .with_fallback("Microsoft YaHei")
            .with_fallback("sans-serif")
    }

    /// Create default font chain for sans-serif.
    #[cfg(not(any(target_os = "macos", windows)))]
    pub fn sans_serif() -> Self {
        Self::new("Segoe UI")
            .with_fallback("Arial")
            .with_fallback("Helvetica")
            .with_fallback("Noto Sans")
            .with_fallback("Noto Sans CJK SC")
            .with_fallback("Microsoft YaHei")
            .with_fallback("sans-serif")
    }

    /// Create default font chain for serif.
    /// Times first: it is Chrome's `serif` (and its default font) on macOS.
    #[cfg(target_os = "macos")]
    pub fn serif() -> Self {
        Self::new("Times")
            .with_fallback("Times New Roman")
            .with_fallback("Georgia")
            .with_fallback("Songti SC")
            .with_fallback("serif")
    }

    /// Create default font chain for serif.
    #[cfg(not(target_os = "macos"))]
    pub fn serif() -> Self {
        Self::new("Times New Roman")
            .with_fallback("Georgia")
            .with_fallback("Noto Serif")
            .with_fallback("Noto Serif CJK SC")
            .with_fallback("SimSun")
            .with_fallback("serif")
    }

    /// Create default font chain for monospace.
    /// Courier first: it is Chrome's `monospace` on macOS. Chrome 148
    /// measures 9.6016px per character at 16px, which is Courier's advance;
    /// Menlo, which led this chain, is 9.6328. SF Mono is an Xcode/Terminal
    /// bundle font, so it stays out of the chain: stock machines do not have
    /// it, and machines that do would measure a face Chrome does not use.
    #[cfg(target_os = "macos")]
    pub fn monospace() -> Self {
        Self::new("Courier")
            .with_fallback("Courier New")
            .with_fallback("Menlo")
            .with_fallback("Monaco")
            .with_fallback("monospace")
    }

    /// The family a list falls back to when nothing in it is installed: the
    /// UA's default font, which in Chrome on macOS is Times. The system font
    /// stood here, so `font-family: "Not Installed"` measured 220.78 for a
    /// line Chrome sets at 199.52.
    #[cfg(target_os = "macos")]
    pub const UA_DEFAULT_FAMILY: &'static str = "Times";

    /// Create default font chain for monospace.
    /// Consolas first: it is Chrome's `monospace` on Windows (Chrome 157, Windows 11: the same width
    /// as Consolas; Cascadia Code is not a default Chrome uses).
    #[cfg(windows)]
    pub fn monospace() -> Self {
        Self::new("Consolas")
            .with_fallback("Courier New")
            .with_fallback("monospace")
    }

    /// Create default font chain for monospace.
    #[cfg(not(any(target_os = "macos", windows)))]
    pub fn monospace() -> Self {
        Self::new("Cascadia Code")
            .with_fallback("Consolas")
            .with_fallback("Courier New")
            .with_fallback("Noto Sans Mono")
            .with_fallback("monospace")
    }

    /// Create system-ui font chain (platform-specific).
    #[cfg(target_os = "macos")]
    pub fn system_ui() -> Self {
        Self::new(".AppleSystemUIFont")
            .with_fallback("SF Pro")
            .with_fallback("Helvetica Neue")
            .with_fallback("Helvetica")
            .with_fallback("Arial")
    }

    /// Create system-ui font chain (platform-specific).
    #[cfg(not(target_os = "macos"))]
    pub fn system_ui() -> Self {
        Self::new("Segoe UI")
            .with_fallback("Roboto")
            .with_fallback("Arial")
            .with_fallback("Noto Sans")
    }

    /// Resolve a CSS font-family value to a chain.
    pub fn from_css_value(value: &str) -> Self {
        let listed: Vec<&str> = value
            .split(',')
            .map(|s| s.trim().trim_matches('"').trim_matches('\''))
            .collect();
        // `-apple-system` is WebKit's name for the system font; Chrome has
        // never supported it, so it is an unknown family and the stack goes
        // on to the next one (Chrome for Testing 148: `-apple-system` alone
        // is the default serif, `-apple-system, "Segoe UI", Helvetica` is
        // Helvetica). CB7b.
        let families: Vec<&str> = listed
            .iter()
            .copied()
            .filter(|f| !f.eq_ignore_ascii_case("-apple-system"))
            // Windows: Chrome there does not know `BlinkMacSystemFont` either
            // (macOS's name for the system font), so it is skipped too. Chrome
            // for Testing 148 win64: `BlinkMacSystemFont, sans-serif` is Arial.
            .filter(|f| !(cfg!(windows) && f.eq_ignore_ascii_case("BlinkMacSystemFont")))
            .collect();

        if families.is_empty() {
            // Only unknown names: Chrome's default (standard) font.
            return if listed.is_empty() { Self::sans_serif() } else { Self::serif() };
        }

        let primary = families[0];

        // Handle generic families
        match primary.to_lowercase().as_str() {
            "sans-serif" => Self::sans_serif(),
            "serif" => Self::serif(),
            "monospace" => Self::monospace(),
            "system-ui" | "blinkmacsystemfont" => Self::system_ui(),
            // Chrome's faces on Windows: Comic Sans MS and Impact (Chrome 157, Windows 11). Papyrus
            // is not Chrome's `fantasy` there even where Office installed it.
            #[cfg(windows)]
            "cursive" => Self::new("Comic Sans MS").with_fallback("cursive"),
            #[cfg(windows)]
            "fantasy" => Self::new("Impact").with_fallback("fantasy"),
            // Chrome's faces on macOS lead: Apple Chancery and Papyrus.
            #[cfg(not(windows))]
            "cursive" => Self::new("Apple Chancery")
                .with_fallback("Comic Sans MS")
                .with_fallback("Brush Script MT")
                .with_fallback("cursive"),
            #[cfg(not(windows))]
            "fantasy" => Self::new("Papyrus")
                .with_fallback("Impact")
                .with_fallback("fantasy"),
            _ => {
                let mut chain = Self::new(primary);
                for fallback in families.iter().skip(1) {
                    // Recursively handle generic families in fallback chain
                    let lower = fallback.to_lowercase();
                    if lower == "system-ui" || lower == "blinkmacsystemfont" {
                        let sys_chain = Self::system_ui();
                        chain.fallbacks.push(sys_chain.primary);
                        chain.fallbacks.extend(sys_chain.fallbacks);
                    } else if lower == "sans-serif" {
                        let sans_chain = Self::sans_serif();
                        chain.fallbacks.push(sans_chain.primary);
                        chain.fallbacks.extend(sans_chain.fallbacks);
                    } else if lower == "serif" || lower == "monospace" {
                        // A generic keyword is not a font name. Left in the
                        // chain as written it matched nothing, and the walk
                        // went on to the system font appended below:
                        // `Consolas, monospace` was measured in a
                        // proportional face (and painted in Menlo, which is
                        // what paint maps the keyword to).
                        let generic = if lower == "serif" {
                            Self::serif()
                        } else {
                            Self::monospace()
                        };
                        chain.fallbacks.push(generic.primary);
                        chain.fallbacks.extend(generic.fallbacks);
                    } else {
                        chain.fallbacks.push(fallback.to_string());
                    }
                }
                // Add platform-specific system fallbacks
                #[cfg(target_os = "macos")]
                {
                    chain.fallbacks.push(Self::UA_DEFAULT_FAMILY.to_string());
                    chain.fallbacks.push("Helvetica".to_string());
                }
                #[cfg(not(target_os = "macos"))]
                {
                    chain.fallbacks.push("Segoe UI".to_string());
                    chain.fallbacks.push("Arial".to_string());
                }
                chain
            }
        }
    }
}

/// Text metrics from shaping.
#[derive(Debug, Clone, Default)]
pub struct TextMetrics {
    /// Total width of the text run.
    pub width: f32,
    /// Total height (ascent + descent + line gap).
    pub height: f32,
    /// Distance from baseline to top of highest glyph.
    pub ascent: f32,
    /// Distance from baseline to bottom of lowest glyph.
    pub descent: f32,
    /// Leading (line gap).
    pub leading: f32,
    /// Underline position relative to baseline.
    pub underline_offset: f32,
    /// Underline thickness.
    pub underline_thickness: f32,
    /// Strikethrough position relative to baseline.
    pub strikethrough_offset: f32,
    /// Strikethrough thickness.
    pub strikethrough_thickness: f32,
    /// Overline position relative to baseline (top of text).
    pub overline_offset: f32,
}

impl TextMetrics {
    /// Create metrics with baseline values.
    /// Ratios based on SF Pro font metrics (macOS system font).
    /// SF Pro: ~0.82 ascent, ~0.21 descent (measured from actual Core Text metrics).
    /// Previous values (0.88/0.24) were too large and caused baseline shifts.
    pub fn with_font_size(font_size: f32) -> Self {
        // Use SF Pro ratios as default - these match macOS system font better
        let ascent = font_size * 0.82;
        let descent = font_size * 0.21;
        let leading = 0.0;

        Self {
            width: 0.0,
            height: ascent + descent + leading,
            ascent,
            descent,
            leading,
            underline_offset: descent * 0.5,
            underline_thickness: font_size / 14.0,
            strikethrough_offset: -ascent * 0.35,
            strikethrough_thickness: font_size / 14.0,
            overline_offset: -ascent,
        }
    }

    /// Create metrics from a Core Text font (macOS).
    /// This provides accurate metrics directly from the font.
    #[cfg(target_os = "macos")]
    pub fn from_core_text_font(ct_font: &core_text::font::CTFont, width: f32) -> Self {
        let ascent = rustkit_text::macos::blink_ascent(ct_font);
        let descent = ct_font.descent() as f32;
        let leading = ct_font.leading() as f32;
        let underline_position = ct_font.underline_position() as f32;
        let underline_thickness = ct_font.underline_thickness() as f32;
        let x_height = ct_font.x_height() as f32;
        let strikethrough_offset = x_height * 0.5;

        Self {
            width,
            height: ascent + descent + leading,
            ascent,
            descent,
            leading,
            underline_offset: underline_position,
            underline_thickness,
            strikethrough_offset,
            strikethrough_thickness: underline_thickness,
            overline_offset: -ascent,
        }
    }
}

/// A positioned glyph in a text run.
#[derive(Debug, Clone)]
pub struct PositionedGlyph {
    /// Glyph ID (font-specific).
    pub glyph_id: u16,
    /// X offset from the start of the run.
    pub x: f32,
    /// Y offset from the baseline.
    pub y: f32,
    /// Advance width.
    pub advance: f32,
    /// The character this glyph represents.
    pub character: char,
    /// Cluster index for multi-glyph characters.
    pub cluster: u32,
    /// The face this glyph was measured in (`rustkit_text::macos::select_face`,
    /// ONE decision for layout and paint): the run's own face, a fallback
    /// face by presentation, or nothing for a selector. The display list
    /// carries it to paint (`DisplayCommand::Text::faces`), which draws
    /// from that face and never decides again.
    pub face: GlyphFace,
}

/// A shaped text run.
#[derive(Debug, Clone)]
pub struct ShapedRun {
    /// The original text.
    pub text: String,
    /// Positioned glyphs.
    pub glyphs: Vec<PositionedGlyph>,
    /// Font family used.
    pub font_family: String,
    /// Font weight.
    pub font_weight: FontWeight,
    /// Font style.
    pub font_style: FontStyle,
    /// Font stretch.
    pub font_stretch: FontStretch,
    /// Font size in pixels.
    pub font_size: f32,
    /// Text metrics.
    pub metrics: TextMetrics,
    /// Text direction (LTR or RTL).
    pub direction: TextDirection,
    /// The face the glyph ids belong to, when the shaper can name it (see
    /// [`FaceIdentity`]). `None` where a platform shaper does not record it
    /// yet; such a run cannot be frozen into a [`GlyphRun`].
    pub face: Option<FaceIdentity>,
}

/// Text direction for a shaped run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextDirection {
    /// Left-to-right (Latin, Greek, Cyrillic, etc.)
    #[default]
    Ltr,
    /// Right-to-left (Arabic, Hebrew, etc.)
    Rtl,
}

impl TextDirection {
    /// Convert from CSS Direction.
    pub fn from_css(direction: CssDirection) -> Self {
        match direction {
            CssDirection::Ltr => TextDirection::Ltr,
            CssDirection::Rtl => TextDirection::Rtl,
        }
    }

    /// Convert from bidi Direction.
    pub fn from_bidi(direction: BidiDirection) -> Self {
        match direction {
            BidiDirection::Ltr => TextDirection::Ltr,
            BidiDirection::Rtl => TextDirection::Rtl,
        }
    }

    /// Convert to bidi Direction.
    pub fn to_bidi(self) -> BidiDirection {
        match self {
            TextDirection::Ltr => BidiDirection::Ltr,
            TextDirection::Rtl => BidiDirection::Rtl,
        }
    }

    /// Check if this is left-to-right.
    pub fn is_ltr(self) -> bool {
        self == TextDirection::Ltr
    }

    /// Check if this is right-to-left.
    pub fn is_rtl(self) -> bool {
        self == TextDirection::Rtl
    }
}

/// Which face a run's glyph ids belong to.
///
/// A CSS `font-family` list does not say this: the list is an order of
/// preference, and the face that answers depends on what is installed, what
/// the document registered, and the weight and style asked for. Layout
/// resolves the list once, when it shapes. Paint is handed the answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaceIdentity {
    /// Handle the platform rasterizer accepts for this face
    /// (`rustkit_text::macos::face_font`). Two runs with the same id draw
    /// from the same face; the id is what a glyph cache keys on.
    pub id: u64,
    /// PostScript name of the selected face (Core Text).
    pub postscript_name: String,
    /// Index of the face in its file. 0 today: no collection face is
    /// selected by index yet.
    pub face_index: u32,
}

/// What the shaper faked because the face lacks it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FaceSynthesis {
    pub bold: bool,
    pub italic: bool,
}

/// One glyph of a [`GlyphRun`].
#[derive(Debug, Clone, PartialEq)]
pub struct RunGlyph {
    /// Glyph id in the run's face.
    pub glyph_id: u16,
    /// How far the pen moves after this glyph. Letter-spacing,
    /// word-spacing and justification are already in it.
    pub advance: f32,
    /// Offset of the glyph's origin from the pen.
    pub x_offset: f32,
    pub y_offset: f32,
    /// The UTF-16 code units of the source text this glyph draws. Glyphs of
    /// one cluster (a ligature, a base with its marks) share one range, and
    /// a range is the only place a line may break or a caret may stand.
    pub cluster: std::ops::Range<u32>,
}

/// A shaped run, frozen: the one result layout, paint and caret read.
///
/// Built by one shaper call for one face, with letter-spacing, word-spacing
/// and justification already applied, then never edited. Paint places
/// `glyphs` by id from `face`; it has no family list to resolve.
/// (docs/SHAPED_RUN_CONTRACT_2026-09-30.md §1; this is slice S0, so a run
/// exists only for a single left-to-right face with no fallback character.)
#[derive(Debug, Clone, PartialEq)]
pub struct GlyphRun {
    pub face: FaceIdentity,
    /// Size in CSS px.
    pub font_size: f32,
    pub font_weight: FontWeight,
    pub font_style: FontStyle,
    pub font_stretch: FontStretch,
    pub synthesis: FaceSynthesis,
    /// Variation axis values, `(tag, value)`. Empty until a variable-font
    /// slice sets them.
    pub variations: Vec<(u32, f32)>,
    pub glyphs: Vec<RunGlyph>,
    pub direction: TextDirection,
    /// ISO 15924 script of the run's letters (`Zyyy` when it has none of
    /// one script, `Zzzz` when it mixes scripts or uses one not told apart
    /// here).
    pub script: [u8; 4],
    /// BCP 47 language of the content, when layout knows it. It does not
    /// today: no `lang` reaches computed style.
    pub language: Option<String>,
    pub ascent: f32,
    pub descent: f32,
    pub leading: f32,
}

impl GlyphRun {
    /// Freeze `run`, the shaper's result for one line with spacing applied.
    /// `justify_space` is the slack layout gave each word separator of a
    /// justified line; it goes into the advances here, before the freeze.
    ///
    /// `None` when the run is outside S0: the shaper did not name its face,
    /// it is not left-to-right, or a character has no glyph in the face
    /// (the shaper measured that one from a fallback face, and an emoji is
    /// painted in colour from one). Such a line keeps the per-character
    /// path until the fallback-boundary slice.
    pub fn freeze(run: &ShapedRun, justify_space: f32) -> Option<GlyphRun> {
        let face = run.face.clone()?;
        if run.direction != TextDirection::Ltr {
            return None;
        }
        // A glyph measured in a fallback face (`select_face`) is not this
        // face's to draw: `©️` keeps the primary's glyph id but is the
        // emoji face's, so its line stays on the per-character path, where
        // paint reads the recorded face.
        if run.glyphs.iter().any(|g| {
            g.glyph_id == 0
                || matches!(g.face, GlyphFace::Fallback { .. })
                || is_color_glyph_char(g.character)
        }) {
            return None;
        }

        // UTF-16 offset of every character, and of the end of the text.
        let mut unit_offsets: Vec<u32> = Vec::with_capacity(run.text.len() + 1);
        let mut units = 0u32;
        for c in run.text.chars() {
            unit_offsets.push(units);
            units += c.len_utf16() as u32;
        }
        unit_offsets.push(units);
        let unit_at = |char_index: u32| -> u32 {
            unit_offsets
                .get(char_index as usize)
                .copied()
                .unwrap_or(units)
        };

        let mut glyphs = Vec::with_capacity(run.glyphs.len());
        for (i, g) in run.glyphs.iter().enumerate() {
            // A cluster runs from its first character to the first
            // character of the next cluster (left-to-right, so the next
            // glyph that starts a different one), or to the end of the text.
            let next_cluster = run.glyphs[i + 1..]
                .iter()
                .map(|n| n.cluster)
                .find(|&c| c != g.cluster);
            let start = unit_at(g.cluster);
            let end = next_cluster.map_or(units, unit_at).max(start);
            let justify = if justify_space > 0.0 && is_justify_separator(g.character) {
                justify_space
            } else {
                0.0
            };
            glyphs.push(RunGlyph {
                glyph_id: g.glyph_id,
                advance: g.advance + justify,
                // Today's shapers report the pen position (`x`) and no
                // offset from it.
                x_offset: 0.0,
                y_offset: g.y,
                cluster: start..end,
            });
        }

        Some(GlyphRun {
            face,
            font_size: run.font_size,
            font_weight: run.font_weight,
            font_style: run.font_style,
            font_stretch: run.font_stretch,
            synthesis: FaceSynthesis::default(),
            variations: Vec::new(),
            glyphs,
            direction: run.direction,
            script: script_of(&run.text),
            language: None,
            ascent: run.metrics.ascent,
            descent: run.metrics.descent,
            leading: run.metrics.leading,
        })
    }

    /// This run cut after its first `kept` glyphs, with `tail` (the
    /// ellipsis, shaped alone) appended: `text-overflow: ellipsis`. The cut
    /// is made where layout cut the characters, so it is only asked of a
    /// run with one glyph per character. `None` when `tail` is in another
    /// face (one run is one face) or the cut would split a cluster.
    pub fn cut_with_tail(&self, kept: usize, tail: &GlyphRun) -> Option<GlyphRun> {
        if tail.face != self.face || kept > self.glyphs.len() {
            return None;
        }
        let cut_unit = match kept {
            0 => 0,
            n => self.glyphs[n - 1].cluster.end,
        };
        if self
            .glyphs
            .get(kept)
            .is_some_and(|next| next.cluster.start < cut_unit)
        {
            return None;
        }
        let mut glyphs = self.glyphs[..kept].to_vec();
        glyphs.extend(tail.glyphs.iter().map(|g| RunGlyph {
            cluster: g.cluster.start + cut_unit..g.cluster.end + cut_unit,
            ..g.clone()
        }));
        Some(GlyphRun {
            glyphs,
            ..self.clone()
        })
    }

    /// The advance of each cluster, in order: glyphs that share a cluster
    /// range are summed.
    pub fn cluster_advances(&self) -> Vec<(std::ops::Range<u32>, f32)> {
        let mut out: Vec<(std::ops::Range<u32>, f32)> = Vec::new();
        for g in &self.glyphs {
            match out.last_mut() {
                Some((range, advance)) if *range == g.cluster => *advance += g.advance,
                _ => out.push((g.cluster.clone(), g.advance)),
            }
        }
        out
    }

    /// The run projected onto `text`'s characters: one advance per `char`.
    /// `None` when a cluster is not exactly one character, which is where a
    /// per-character vector cannot describe the run.
    pub fn char_advances(&self, text: &str) -> Option<Vec<f32>> {
        let clusters = self.cluster_advances();
        let mut out = Vec::with_capacity(clusters.len());
        let mut clusters = clusters.into_iter();
        let mut unit = 0u32;
        for c in text.chars() {
            let (range, advance) = clusters.next()?;
            let end = unit + c.len_utf16() as u32;
            if range != (unit..end) {
                return None;
            }
            out.push(advance);
            unit = end;
        }
        clusters.next().is_none().then_some(out)
    }

    /// Pen x of every glyph when the run starts at `x`: where paint puts
    /// each glyph's origin, before the glyph's own offset.
    pub fn pen_positions(&self, x: f32) -> Vec<f32> {
        let mut pen = x;
        self.glyphs
            .iter()
            .map(|g| {
                let here = pen;
                pen += g.advance;
                here
            })
            .collect()
    }

    /// Total advance of the run.
    pub fn width(&self) -> f32 {
        self.glyphs.iter().map(|g| g.advance).sum()
    }
}

/// A run's line extents united with those of the fallback faces it drew characters from, as Blink
/// unites every used font into the line box under `line-height: normal`
/// (`NGInlineBoxState::AccumulateUsedFonts`). Each argument is (ascent, descent, line gap) in px.
///
/// Each face carries ITS OWN half-leading (half its rounded line gap) before the max is taken, so a
/// primary face's gap never rides on top of a taller fallback face, and the united run then carries
/// no gap of its own. Shared by every platform shaper; each collects its fallback faces' extents
/// its own way.
///
/// Several fallback faces fold one at a time: the united run has no gap, so
/// `unite(unite(p, f1), f2)` is the max over every face of its ascent (and descent) plus its own
/// half-gap. Folding the faces' raw extents together first (the max ascent with the max gap of
/// any face) is not the same when their gaps differ: that pairs one face's ascent with another
/// face's gap.
pub fn unite_fallback_extents(
    primary: (f32, f32, f32),
    fallback: (f32, f32, f32),
) -> (f32, f32, f32) {
    let (ascent, descent, gap) = primary;
    let (fb_ascent, fb_descent, fb_gap) = fallback;
    let primary_half = gap.round() / 2.0;
    let fallback_half = fb_gap.round() / 2.0;
    (
        (ascent + primary_half).max(fb_ascent + fallback_half),
        (descent + primary_half).max(fb_descent + fallback_half),
        0.0,
    )
}

/// The word separators a justified line widens (`TextLine::is_word_separator`).
fn is_justify_separator(c: char) -> bool {
    matches!(c, ' ' | '\u{a0}')
}

/// Is `c` painted from the colour-glyph (emoji) path?
fn is_color_glyph_char(c: char) -> bool {
    #[cfg(any(target_os = "macos", windows))]
    {
        rustkit_text::is_emoji(c)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = c;
        false
    }
}

/// ISO 15924 tag for the letters of `text`. Tells apart the scripts a
/// single-face left-to-right run can be today; everything else is `Zzzz`.
fn script_of(text: &str) -> [u8; 4] {
    let mut found: Option<[u8; 4]> = None;
    for c in text.chars().filter(|c| c.is_alphabetic()) {
        let script = match c as u32 {
            0x0041..=0x024F | 0x1E00..=0x1EFF | 0x2C60..=0x2C7F | 0xA720..=0xA7FF => *b"Latn",
            0x0370..=0x03FF | 0x1F00..=0x1FFF => *b"Grek",
            0x0400..=0x052F => *b"Cyrl",
            _ => return *b"Zzzz",
        };
        match found {
            None => found = Some(script),
            Some(seen) if seen != script => return *b"Zzzz",
            Some(_) => {}
        }
    }
    found.unwrap_or(*b"Zyyy")
}

impl ShapedRun {
    /// Get the total width of the run.
    pub fn width(&self) -> f32 {
        self.metrics.width
    }

    /// Get the height of the run.
    pub fn height(&self) -> f32 {
        self.metrics.height
    }

    /// Apply letter-spacing to the shaped run.
    /// Letter-spacing adds extra space after each character.
    pub fn apply_letter_spacing(&mut self, letter_spacing: f32) {
        if letter_spacing == 0.0 || self.glyphs.is_empty() {
            return;
        }

        let mut accumulated_offset = 0.0;
        for glyph in &mut self.glyphs {
            // Shift glyph position by accumulated offset
            glyph.x += accumulated_offset;
            // Add letter-spacing to advance
            glyph.advance += letter_spacing;
            accumulated_offset += letter_spacing;
        }

        // Update total width
        self.metrics.width += accumulated_offset;
    }

    /// Apply word-spacing to the shaped run.
    /// Word-spacing adds extra space to whitespace characters.
    pub fn apply_word_spacing(&mut self, word_spacing: f32) {
        if word_spacing == 0.0 || self.glyphs.is_empty() {
            return;
        }

        let mut accumulated_offset = 0.0;
        for glyph in &mut self.glyphs {
            // Shift glyph position by accumulated offset
            glyph.x += accumulated_offset;

            // Add word-spacing to whitespace characters
            if glyph.character.is_whitespace() {
                glyph.advance += word_spacing;
                accumulated_offset += word_spacing;
            }
        }

        // Update total width
        self.metrics.width += accumulated_offset;
    }

    /// Apply both letter-spacing and word-spacing.
    pub fn apply_spacing(&mut self, letter_spacing: f32, word_spacing: f32) {
        // Apply word-spacing first, then letter-spacing
        // This matches CSS specification behavior
        self.apply_word_spacing(word_spacing);
        self.apply_letter_spacing(letter_spacing);
    }
}

/// Text decoration rendering information.
#[derive(Debug, Clone)]
pub struct TextDecoration {
    /// Decoration lines to draw.
    pub lines: TextDecorationLine,
    /// Decoration color (defaults to text color).
    pub color: Option<Color>,
    /// Decoration style.
    pub style: TextDecorationStyle,
    /// Decoration thickness (auto uses font metrics).
    pub thickness: Option<f32>,
}

impl TextDecoration {
    /// Create decoration from CSS properties.
    pub fn from_style(
        lines: TextDecorationLine,
        color: Option<Color>,
        style: TextDecorationStyle,
        thickness: Length,
        font_size: f32,
    ) -> Self {
        let thickness_px = match thickness {
            Length::Auto => None,
            Length::Px(px) => Some(px),
            Length::Em(em) => Some(em * font_size),
            Length::Rem(rem) => Some(rem * rustkit_css::root_font_px()),
            _ => None,
        };

        Self {
            lines,
            color,
            style,
            thickness: thickness_px,
        }
    }

    /// Check if any decorations are active.
    pub fn has_decorations(&self) -> bool {
        self.lines.underline || self.lines.overline || self.lines.line_through
    }
}

/// Line height calculation modes.
#[derive(Debug, Clone, Copy)]
pub enum LineHeight {
    /// Normal line height (use font metrics).
    Normal,
    /// Multiplier (e.g., 1.5 = 150% of font size).
    Number(f32),
    /// Absolute length in pixels.
    Length(f32),
}

impl LineHeight {
    /// Parse from CSS line-height value.
    pub fn from_css(value: f32, is_number: bool) -> Self {
        if is_number {
            LineHeight::Number(value)
        } else {
            LineHeight::Length(value)
        }
    }

    /// Compute the actual line height in pixels.
    pub fn compute(&self, font_size: f32, metrics: &TextMetrics) -> f32 {
        match self {
            LineHeight::Normal => metrics.height,
            LineHeight::Number(n) => font_size * n,
            LineHeight::Length(px) => *px,
        }
    }

    /// Compute leading (extra space above/below text).
    pub fn compute_leading(&self, font_size: f32, metrics: &TextMetrics) -> f32 {
        let line_height = self.compute(font_size, metrics);
        let content_height = metrics.ascent + metrics.descent;
        (line_height - content_height).max(0.0)
    }
}

/// Apply text transform to a string.
pub fn apply_text_transform(text: &str, transform: TextTransform) -> String {
    match transform {
        TextTransform::None => text.to_string(),
        TextTransform::Uppercase => text.to_uppercase(),
        TextTransform::Lowercase => text.to_lowercase(),
        TextTransform::Capitalize => {
            let mut result = String::with_capacity(text.len());
            let mut capitalize_next = true;
            for c in text.chars() {
                if c.is_whitespace() {
                    capitalize_next = true;
                    result.push(c);
                } else if capitalize_next {
                    result.extend(c.to_uppercase());
                    capitalize_next = false;
                } else {
                    result.push(c);
                }
            }
            result
        }
    }
}

/// Collapse whitespace according to white-space property.
pub fn collapse_whitespace(text: &str, white_space: WhiteSpace) -> String {
    match white_space {
        WhiteSpace::Normal | WhiteSpace::Nowrap => {
            // Collapse sequences of whitespace to single space
            let mut result = String::with_capacity(text.len());
            let mut last_was_space = false;
            for c in text.chars() {
                if c.is_whitespace() {
                    if !last_was_space {
                        result.push(' ');
                        last_was_space = true;
                    }
                } else {
                    result.push(c);
                    last_was_space = false;
                }
            }
            result.trim().to_string()
        }
        WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::BreakSpaces => {
            // Preserve whitespace
            text.to_string()
        }
        WhiteSpace::PreLine => {
            // Collapse spaces but preserve newlines
            let mut result = String::with_capacity(text.len());
            let mut last_was_space = false;
            for c in text.chars() {
                if c == '\n' {
                    result.push('\n');
                    last_was_space = false;
                } else if c.is_whitespace() {
                    if !last_was_space {
                        result.push(' ');
                        last_was_space = true;
                    }
                } else {
                    result.push(c);
                    last_was_space = false;
                }
            }
            result
        }
    }
}

/// The face a family chain resolves to on Windows, for measuring (shaping) and for painting a
/// per-character glyph alike: for each family in order, a face the document registered via
/// `@font-face` (it outranks the system, as on macOS), then the system collection, where a name
/// Windows substitutes ("Times" is Times New Roman) resolves to its substitute. Returns the face,
/// the family that resolved and the face's PostScript name; `None` when no family in the chain
/// resolves (the caller's own last resort applies).
#[cfg(windows)]
pub fn resolve_windows_face(
    chain: &FontFamilyChain,
    weight: FontWeight,
    style: FontStyle,
    stretch: FontStretch,
) -> Option<(rustkit_text::FontFace, String, String)> {
    let collection = RkFontCollection::system().ok()?;
    resolve_windows_face_in(&collection, chain, weight, style, stretch)
}

#[cfg(windows)]
fn resolve_windows_face_in(
    collection: &RkFontCollection,
    chain: &FontFamilyChain,
    weight: FontWeight,
    style: FontStyle,
    stretch: FontStretch,
) -> Option<(rustkit_text::FontFace, String, String)> {
    let dw_weight = RkFontWeight::from_u32(weight.0 as u32);
    let dw_style = match style {
        FontStyle::Normal => RkFontStyle::Normal,
        FontStyle::Italic => RkFontStyle::Italic,
        FontStyle::Oblique => RkFontStyle::Oblique,
    };
    let dw_stretch = RkFontStretch::from_u32(stretch.to_dwrite_value());
    for family_name in chain.all_families() {
        if let Some(face) = rustkit_text::web_font_face(family_name, weight.0, style == FontStyle::Italic) {
            let postscript_name = face.postscript_name();
            return Some((face, family_name.to_string(), postscript_name));
        }
        if let Ok(Some(family)) = collection.font_family_by_name(family_name) {
            if let Ok(font) = family.first_matching_font(dw_weight, dw_stretch, dw_style) {
                if let Ok(face) = font.create_font_face() {
                    return Some((face, family_name.to_string(), font.postscript_name()));
                }
            }
        }
    }
    None
}

/// Font cache for reusing font objects.
#[derive(Default)]
pub struct FontCache {
    #[cfg(windows)]
    fonts: RwLock<HashMap<FontKey, Arc<FontCacheEntry>>>,
    #[cfg(not(windows))]
    _fonts: RwLock<HashMap<FontKey, ()>>,
}

#[derive(Debug, Clone, Hash, PartialEq, Eq)]
struct FontKey {
    family: String,
    weight: u16,
    style: u8,
    stretch: u8,
}

#[cfg(windows)]
struct FontCacheEntry {
    #[allow(dead_code)]
    font_face: rustkit_text::FontFace,
    metrics: TextMetrics,
}

impl FontCache {
    /// Create a new font cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Get font metrics for a given font configuration.
    #[cfg(windows)]
    pub fn get_metrics(
        &self,
        family: &str,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
    ) -> Result<TextMetrics, TextError> {
        let key = FontKey {
            family: family.to_string(),
            weight: weight.0,
            style: match style {
                FontStyle::Normal => 0,
                FontStyle::Italic => 1,
                FontStyle::Oblique => 2,
            },
            stretch: stretch.to_dwrite_value() as u8,
        };

        // A face the document registered via @font-face outranks every platform lookup (as on
        // macOS). Not cached by family name: the same name resolves to another face once the
        // document's faces change.
        if let Some(face) = rustkit_text::web_font_face(family, weight.0, style == FontStyle::Italic) {
            if let Ok(design_metrics) = face.metrics() {
                return Ok(Self::metrics_from_design(&design_metrics, size));
            }
        }

        // Try cache first
        {
            let cache = self.fonts.read().unwrap();
            if let Some(entry) = cache.get(&key) {
                let mut metrics = entry.metrics.clone();
                // Scale metrics to requested size
                let scale = size / 16.0;
                metrics.width *= scale;
                metrics.height *= scale;
                metrics.ascent *= scale;
                metrics.descent *= scale;
                metrics.leading *= scale;
                metrics.underline_offset *= scale;
                metrics.underline_thickness *= scale;
                metrics.strikethrough_offset *= scale;
                metrics.strikethrough_thickness *= scale;
                metrics.overline_offset *= scale;
                return Ok(metrics);
            }
        }

        // Load font and get metrics
        self.load_font_metrics(family, weight, style, stretch, size)
    }

    #[cfg(windows)]
    fn load_font_metrics(
        &self,
        family: &str,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
    ) -> Result<TextMetrics, TextError> {
        let collection =
            RkFontCollection::system().map_err(|e| TextError::DirectWriteError(e.to_string()))?;

        // Try to find the font family
        let dw_family = collection
            .font_family_by_name(family)
            .map_err(|e| TextError::DirectWriteError(e.to_string()))?
            .or_else(|| collection.font_family_by_name("Segoe UI").ok().flatten());

        if let Some(family) = dw_family {
            let dw_weight = RkFontWeight::from_u32(weight.0 as u32);
            let dw_style = match style {
                FontStyle::Normal => RkFontStyle::Normal,
                FontStyle::Italic => RkFontStyle::Italic,
                FontStyle::Oblique => RkFontStyle::Oblique,
            };
            let dw_stretch = RkFontStretch::from_u32(stretch.to_dwrite_value());

            if let Ok(font) = family.first_matching_font(dw_weight, dw_stretch, dw_style) {
                let face = font
                    .create_font_face()
                    .map_err(|e| TextError::DirectWriteError(e.to_string()))?;
                let design_metrics = face
                    .metrics()
                    .map_err(|e| TextError::DirectWriteError(e.to_string()))?;

                return Ok(Self::metrics_from_design(&design_metrics, size));
            }
        }

        // Fallback to computed metrics
        Ok(TextMetrics::with_font_size(size))
    }

    /// A face's design metrics at `size` px.
    #[cfg(windows)]
    fn metrics_from_design(design_metrics: &rustkit_text::FontMetrics, size: f32) -> TextMetrics {
        // Convert design units to pixels (DWRITE uses camelCase)
        let units_per_em = design_metrics.design_units_per_em as f32;
        let scale = size / units_per_em;

        let ascent = design_metrics.ascent as f32 * scale;
        let descent = design_metrics.descent as f32 * scale;
        let leading = design_metrics.line_gap as f32 * scale;

        TextMetrics {
            width: 0.0,
            height: ascent + descent + leading,
            ascent,
            descent,
            leading,
            underline_offset: design_metrics.underline_position as f32 * scale,
            underline_thickness: design_metrics.underline_thickness as f32 * scale,
            strikethrough_offset: design_metrics.strikethrough_position as f32 * scale,
            strikethrough_thickness: design_metrics.strikethrough_thickness as f32 * scale,
            overline_offset: -ascent,
        }
    }

    #[cfg(target_os = "macos")]
    pub fn get_metrics(
        &self,
        family: &str,
        weight: FontWeight,
        style: FontStyle,
        _stretch: FontStretch,
        size: f32,
    ) -> Result<TextMetrics, TextError> {
        // Try to get real Core Text metrics for the requested font
        if let Ok(font) = TextShaper::create_ct_font_with_traits(
            family,
            size,
            weight.0,
            style == FontStyle::Italic,
        ) {
            return Ok(TextMetrics::from_core_text_font(&font, 0.0));
        }

        // Try system font as fallback
        if let Ok(font) = ct_font::new_from_name("Helvetica", size as f64) {
            return Ok(TextMetrics::from_core_text_font(&font, 0.0));
        }

        // Ultimate fallback to computed metrics
        Ok(TextMetrics::with_font_size(size))
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    pub fn get_metrics(
        &self,
        _family: &str,
        _weight: FontWeight,
        _style: FontStyle,
        _stretch: FontStretch,
        size: f32,
    ) -> Result<TextMetrics, TextError> {
        // Fallback metrics for other platforms (Linux, etc.)
        Ok(TextMetrics::with_font_size(size))
    }
}

/// Which backend `TextShaper::shape` actually calls on this build, and whether
/// its advances come from a font at all.
///
/// This exists because the answer is not observable from the outside and the
/// wrong answer is silent. `shape` has three bodies: DirectWrite on Windows,
/// Core Text on macOS, and — on every other target, the one the Linux parity
/// seat compiles — a stub that assigns `font_size * 0.5` to each ASCII
/// character and `font_size` to each wider one, reads no font, and returns
/// `Ok`. A caller cannot tell that apart from a successful shaping, so a
/// parity oracle run on such a build reports geometry deltas against a fixed
/// ruler and presents them as RustKit box-math defects
/// (trench/digest-parity-finish-line.md, 2026-10-01).
///
/// The name is the provenance a capture carries so an oracle can refuse to
/// attribute, rather than a feature flag: nothing in layout branches on it.
pub const TEXT_SHAPER_BACKEND: &str = match TARGET_FONT_BACKEND {
    Some(name) if TEXT_METRICS_ARE_FONT_DERIVED => name,
    _ => "stub-0.5em",
};

/// The font-reading shaper each target is ported against, named once so the
/// provenance test checks the current target's name instead of a hardcoded
/// list. Linux names FreeType as hiwave-linux does; this tree compiles no
/// FreeType body, so here Linux keeps `TEXT_METRICS_ARE_FONT_DERIVED` false
/// and `TEXT_SHAPER_BACKEND` still reports the stub.
pub const TARGET_FONT_BACKEND: Option<&str> = if cfg!(windows) {
    Some("directwrite")
} else if cfg!(target_os = "macos") {
    Some("coretext")
} else if cfg!(target_os = "linux") {
    Some("freetype")
} else {
    None
};

/// Whether this build's text advances are measured from a real font face.
///
/// False means every advance is a constant fraction of the font size, so any
/// box whose size or inline position depends on a text measurement is reporting
/// that constant and not a defect. Geometry taken on such a build is MECHANICS
/// and can never be a parity receipt.
pub const TEXT_METRICS_ARE_FONT_DERIVED: bool = cfg!(any(windows, target_os = "macos"));

#[cfg(test)]
thread_local! {
    /// Test-only: how many shapes missed the per-thread memo on this thread.
    static MISSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Test-only: shapes that missed the memo on this thread so far.
#[cfg(test)]
pub(crate) fn shape_memo_misses() -> usize {
    MISSES.with(|c| c.get())
}

#[cfg(test)]
thread_local! {
    /// Test-only: characters handed to the platform shaper (`shape_uncached`) on this thread
    /// (WORD-SHAPE-CACHE): what reaches Core Text, after every memo.
    static PLATFORM_CHARS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Test-only: characters handed to the platform shaper on this thread so far.
#[cfg(test)]
pub(crate) fn platform_shaped_chars() -> usize {
    PLATFORM_CHARS.with(|c| c.get())
}

#[cfg(test)]
thread_local! {
    /// Test-only: owned shaped-text keys built on this thread (ALLOC-SOURCES).
    static SHAPED_KEYS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Test-only: owned shaped-text keys built on this thread so far.
#[cfg(test)]
pub(crate) fn shaped_keys_built() -> usize {
    SHAPED_KEYS.with(|c| c.get())
}

#[cfg(test)]
thread_local! {
    /// Test-only: shaped runs copied out of the memo on this thread (ALLOC-SOURCES).
    static RUN_COPIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Test-only: shaped runs copied out of the memo on this thread so far.
#[cfg(test)]
pub(crate) fn shaped_run_copies() -> usize {
    RUN_COPIES.with(|c| c.get())
}

#[cfg(test)]
thread_local! {
    /// Test-only: characters passed to `TextShaper::shape` on this thread (WRAP-WINDOW).
    static SHAPED_CHARS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Test-only: characters passed to `TextShaper::shape` on this thread so far.
#[cfg(test)]
pub(crate) fn shaped_chars() -> usize {
    SHAPED_CHARS.with(|c| c.get())
}

#[cfg(test)]
thread_local! {
    /// Test-only: wrap against the whole rest of a paragraph, as before WRAP-WINDOW (the
    /// differential test's reference).
    pub(crate) static WRAP_WINDOW_OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Bytes the per-thread shaped-text memo of [`TextShaper::shape`] may hold
/// (SHAPED-CAP), its queue of turned-away strings included; past it, entries
/// are evicted one at a time (`text_memo`), never all at once. Each entry is
/// weighed by [`shaped_entry_bytes`]: its key, its run with its glyphs, and
/// the memo's bookkeeping. A relayout shapes each text row under at least two
/// keys (layout, display list): a 16,384-entry cap made relayouts above about
/// 16 k distinct rows re-shape most of them. A short row (a 5-digit number)
/// weighs about 500 bytes, so this holds about 60,000 of them.
pub(crate) const SHAPED_TEXT_MEMO_BYTES: usize = 32 << 20;

type ShapedKey = (String, String, Vec<String>, u16, u8, u8, u32);

fn shaped_key(
    text: &str, chain: &FontFamilyChain, weight: FontWeight, style: FontStyle,
    stretch: FontStretch, size: f32,
) -> ShapedKey {
    #[cfg(test)]
    SHAPED_KEYS.with(|c| c.set(c.get() + 1));
    (text.to_owned(), chain.primary.clone(), chain.fallbacks.clone(), weight.0,
        style as u8, stretch as u8, size.to_bits())
}

/// One view of a shaped-text key, owned or borrowed (ALLOC-SOURCES, as TEXT-MEMO-KEY did for the
/// measure memo): both hash and compare through `parts`, so a lookup with borrowed text and family
/// names finds the owned entry and builds no key. `String` and `&str`, `Vec<String>` and
/// `&[String]`, hash alike, so `parts` hashes as the owned tuple's derived `Hash` does.
trait ShapedKeyLike {
    fn parts(&self) -> (&str, &str, &[String], u16, u8, u8, u32);
}

impl ShapedKeyLike for ShapedKey {
    fn parts(&self) -> (&str, &str, &[String], u16, u8, u8, u32) {
        (&self.0, &self.1, &self.2, self.3, self.4, self.5, self.6)
    }
}

impl ShapedKeyLike for (&str, &str, &[String], u16, u8, u8, u32) {
    fn parts(&self) -> (&str, &str, &[String], u16, u8, u8, u32) {
        *self
    }
}

impl std::hash::Hash for dyn ShapedKeyLike + '_ {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.parts().hash(h)
    }
}

impl PartialEq for dyn ShapedKeyLike + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.parts() == other.parts()
    }
}

impl Eq for dyn ShapedKeyLike + '_ {}

impl<'a> std::borrow::Borrow<dyn ShapedKeyLike + 'a> for std::rc::Rc<ShapedKey> {
    fn borrow(&self) -> &(dyn ShapedKeyLike + 'a) {
        &**self
    }
}

fn shaped_key_heap_bytes(key: &ShapedKey) -> usize {
    key.0.capacity() + key.1.capacity()
        + key.2.capacity() * std::mem::size_of::<String>()
        + key.2.iter().map(String::capacity).sum::<usize>()
}

#[derive(Hash, PartialEq, Eq)]
struct WrapKey {
    shape: ShapedKey,
    first_width: u32,
    width: u32,
    word_break: u8,
    overflow_wrap: u8,
    starts_mid_line: bool,
    preserve_spaces: bool,
    /// The shaper's letter-spacing and word-spacing (bits): they move the breaks
    /// (LETTER-SPACING-BREAK).
    letter_spacing: u32,
    word_spacing: u32,
}

struct LineSpan {
    start: usize,
    end: usize,
    width: f32,
}

// Store offsets relative to the segment. Glyphs and faces are already held by the shape memo.
type LineSpans = std::rc::Rc<[LineSpan]>;
const WRAP_MEMO_BYTES: usize = 2 << 20;

fn wrap_entry_bytes(key: &WrapKey, spans: &LineSpans) -> usize {
    use std::mem::{size_of, size_of_val};
    size_of::<WrapKey>() + shaped_key_heap_bytes(&key.shape)
        + 2 * size_of::<usize>() + size_of_val(&**spans)
        + crate::text_memo::bookkeeping_bytes::<WrapKey, LineSpans>()
}

thread_local! {
    static WRAP_MEMO: std::cell::RefCell<crate::text_memo::TextMemo<WrapKey, LineSpans>> =
        std::cell::RefCell::new(crate::text_memo::TextMemo::with_byte_budget(
            WRAP_MEMO_BYTES, wrap_entry_bytes,
        ));
}

/// What one shaped-memo entry costs: the key and the run with everything
/// they own on the heap (texts, family names, glyphs, face name) and the
/// memo's per-entry bookkeeping. Allocator rounding is not counted.
fn shaped_entry_bytes(key: &ShapedKey, run: &std::rc::Rc<ShapedRun>) -> usize {
    use std::mem::size_of;
    let key_bytes = size_of::<ShapedKey>() + shaped_key_heap_bytes(key);
    let run_bytes = 2 * size_of::<usize>()
        + size_of::<ShapedRun>()
        + run.text.capacity()
        + run.font_family.capacity()
        + run.glyphs.capacity() * size_of::<PositionedGlyph>()
        + run
            .face
            .as_ref()
            .map_or(0, |face| face.postscript_name.capacity());
    key_bytes
        + run_bytes
        + crate::text_memo::bookkeeping_bytes::<ShapedKey, std::rc::Rc<ShapedRun>>()
}

thread_local! {
    static SHAPED_MEMO: std::cell::RefCell<
        crate::text_memo::TextMemo<ShapedKey, std::rc::Rc<ShapedRun>>,
    > = std::cell::RefCell::new(crate::text_memo::TextMemo::with_byte_budget(
        SHAPED_TEXT_MEMO_BYTES,
        shaped_entry_bytes,
    ));
}

/// Test-only: the bytes this thread's shaped-text memo holds.
#[cfg(test)]
pub(crate) fn shaped_memo_bytes() -> usize {
    SHAPED_MEMO.with(|m| m.borrow().weight())
}

/// Bytes the word store may hold, every face and thread together (WORD-SHAPE-CACHE): one shaped
/// run per distinct word and face, as Blink's per-font ShapeCache. A word weighs about 400 bytes,
/// so this holds about 40,000 words; a real-prose page of 2.6M characters has about 17,000
/// distinct words. Past it, the face being added to starts over.
pub(crate) const WORD_SHAPE_MEMO_BYTES: usize = 16 << 20;

/// Characters a face shapes whole (in runs the word shaper could take) before its probe starts
/// (WORD-SHAPE-CACHE). The probe (`probe_face`) shapes about 570 short strings, 5-7 ms; it runs
/// off the layout thread, and the face is shaped whole until it answers. Beside a layout it still
/// costs that layout about 1 ms (Core Text is shared), so it starts only once a page has shaped
/// enough to win that back. A page hands shaping about 7x its text (overflow windows, lines,
/// painted lines: 24,000 characters for 3,566 of prose), so a page under about 6,000 characters
/// of text never starts one.
pub(crate) const WORD_SHAPE_WARMUP_CHARS: usize = 40_000;

/// The longest run the word shaper composes, in UTF-16 units. Core Text kerns no pair at all in a
/// line longer than this (Arial at 13 and 40 px and Times at 16 px, with fills of spaces, letters
/// and words: every run of up to 10,240 units is kerned, every run of 10,241 or more is not), so a
/// longer run is shaped whole and comes out unkerned exactly as before; composing it would kern it.
pub(crate) const WORD_COMPOSE_MAX_UNITS: usize = 10_240;

/// The word shaper's switch, `RUSTKIT_WORD_SHAPE` (read once): `off` shapes every run whole (A/B);
/// `verify` also shapes every run taken from the word store whole and panics if the two differ
/// in any glyph, position or advance, so a capture's bytes cannot depend on when a face's
/// off-thread probe answered.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum WordShapeMode {
    Off,
    On,
    Verify,
}

#[cfg(test)]
pub(crate) fn word_shape_mode_is_verify() -> bool {
    word_shape_mode() == WordShapeMode::Verify
}

fn word_shape_mode() -> WordShapeMode {
    #[cfg(test)]
    if WORD_SHAPE_VERIFY.with(|v| v.get()) {
        return WordShapeMode::Verify;
    }
    static MODE: std::sync::OnceLock<WordShapeMode> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("RUSTKIT_WORD_SHAPE").as_deref() {
        Ok("off") | Ok("0") => WordShapeMode::Off,
        Ok("verify") => WordShapeMode::Verify,
        _ => WordShapeMode::On,
    })
}

/// WORD-SHAPE-CACHE verify: `composed` (from the word store) must be `whole` exactly, every field
/// and every float bit (glyphs, positions, advances, metrics, face).
pub(crate) fn word_shape_verify(text: &str, composed: &ShapedRun, whole: &ShapedRun) {
    let (a, b) = (format!("{composed:?}"), format!("{whole:?}"));
    if a != b {
        let at = a.chars().zip(b.chars()).position(|(x, y)| x != y).unwrap_or(a.len().min(b.len()));
        panic!(
            "WORD-SHAPE-CACHE verify: the run composed from words for {text:?} differs from the run \
             shaped whole at byte {at}: {:?} vs {:?}",
            a.get(at.saturating_sub(40)..(at + 80).min(a.len())),
            b.get(at.saturating_sub(40)..(at + 80).min(b.len()))
        );
    }
}

/// A face's standing with the word shaper.
#[derive(Clone, Debug)]
enum WordFace {
    /// Not probed yet: characters shaped whole so far.
    Warming(usize),
    /// Its probe is running off the layout thread; the answer lands in the cell (0 not yet,
    /// 1 safe, 2 not).
    Probing(std::sync::Arc<std::sync::atomic::AtomicU8>),
    Safe,
    Unsafe,
}

/// `word_safe` for family lists that resolve to system faces, every thread's (keyed by the
/// process face epoch).
static WORD_SAFE_SYSTEM: std::sync::LazyLock<std::sync::Mutex<(u64, HashMap<ShapedKey, WordFace>)>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new((u64::MAX, HashMap::new())));

/// One face's words (WORD-SHAPE-CACHE): each word (and space, and boundary pair) shaped alone.
pub(crate) struct FontWords {
    words: HashMap<Box<str>, std::sync::Arc<ShapedRun>>,
    bytes: usize,
}

impl Drop for FontWords {
    fn drop(&mut self) {
        // A store dropped from its map while another thread still held it returns its bytes when
        // that thread lets go.
        WORD_BYTES.fetch_sub(self.bytes, std::sync::atomic::Ordering::Relaxed);
    }
}

type FontWordsRef = std::sync::Arc<std::sync::Mutex<FontWords>>;

/// Bytes every face's words hold together, every thread's.
static WORD_BYTES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Bytes the word store holds now, every face and thread together (WORD-SHAPE-CACHE; at most
/// `WORD_SHAPE_MEMO_BYTES`).
pub fn word_store_bytes() -> usize {
    WORD_BYTES.load(std::sync::atomic::Ordering::Relaxed)
}

/// Words of faces that resolve to system fonts: the same on every thread, so every thread (each
/// tab's page) shares them, keyed by the process face epoch.
static SYSTEM_WORDS: std::sync::LazyLock<std::sync::RwLock<(u64, HashMap<ShapedKey, FontWordsRef>)>> =
    std::sync::LazyLock::new(|| std::sync::RwLock::new((u64::MAX, HashMap::new())));

fn word_entry_bytes(word: &str, run: &ShapedRun) -> usize {
    use std::mem::size_of;
    64 + 2 * word.len() + size_of::<ShapedRun>() + run.font_family.capacity()
        + run.glyphs.capacity() * size_of::<PositionedGlyph>()
        + run.face.as_ref().map_or(0, |f| f.postscript_name.capacity())
}

thread_local! {
    /// Words of faces that resolve to this thread's web fonts, keyed by its web-font generation.
    static WEB_WORDS: std::cell::RefCell<(u64, HashMap<ShapedKey, FontWordsRef>)> =
        std::cell::RefCell::new((u64::MAX, HashMap::new()));
    /// Per font (the shaped key without its text) and web-font generation: whether it shapes word
    /// by word, i.e. kerns no pair with a space (`word_safe`).
    static WORD_SAFE: std::cell::RefCell<(u64, HashMap<ShapedKey, WordFace>)> =
        std::cell::RefCell::new((u64::MAX, HashMap::new()));
    /// Runs the word shaper declined, by reason (no space, another script, the font, parts
    /// unlike), and runs it composed, on this thread.
    static WORD_OUTCOMES: std::cell::Cell<[u64; 5]> = const { std::cell::Cell::new([0; 5]) };
    /// Word memo hits and misses on this thread.
    static WORD_COUNTS: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((0, 0)) };
}

thread_local! {
    /// Probe faces on this thread, at once (tests that count what a layout shapes; the probe
    /// otherwise runs off the layout thread for system faces).
    pub(crate) static WORD_PROBE_INLINE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
thread_local! {
    /// Test-only: shape every run whole (the word-composition tests' reference).
    pub(crate) static WORD_SHAPING_OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Test-only: WORD-SHAPE-CACHE verify mode on this thread.
    pub(crate) static WORD_SHAPE_VERIFY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// This thread's word memo hits and misses so far (WORD-SHAPE-CACHE).
pub fn word_shape_counts() -> (u64, u64) {
    WORD_COUNTS.with(|c| c.get())
}

/// Characters shaped word by word (WORD-SHAPE-CACHE): printable ASCII, Latin-1 but its controls,
/// NBSP and the soft hyphen, and the common quotes and dashes. Each has one glyph from a
/// context-free lookup and its kerning with a space is probed per font (`WORD_PROBE`); text with
/// any other character (other scripts, combining marks, emoji, joiners, selectors, controls) is
/// shaped whole, as Blink keeps complex text off its word shaper.
fn word_shapeable(c: char) -> bool {
    matches!(c,
        '\u{21}'..='\u{7E}'
        | '\u{A1}'..='\u{AC}'
        | '\u{AE}'..='\u{FF}'
        | '\u{2013}' | '\u{2014}' | '\u{2018}' | '\u{2019}' | '\u{201C}' | '\u{201D}' | '\u{2026}')
}

/// Every word-shapeable character with a space on each side: shaped whole and word by word, the
/// two agree exactly when the font kerns no such character with a space.
fn word_probe() -> &'static str {
    static PROBE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PROBE.get_or_init(|| {
        let chars: Vec<String> = (0u32..0x2100)
            .filter_map(char::from_u32)
            .filter(|&c| word_shapeable(c))
            .map(String::from)
            .collect();
        format!(" {} ", chars.join(" "))
    })
}

/// `text` as words and single spaces, in order.
fn word_segments(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let end = if rest.starts_with(' ') {
            1
        } else {
            rest.find(' ').unwrap_or(rest.len())
        };
        let (seg, tail) = rest.split_at(end);
        rest = tail;
        Some(seg)
    })
}

/// `parts` (one run per segment of `text`, in order) joined into the run shaping `text` whole
/// gives. A glyph's advance depends on its character and the next one (pair kerning), so the last
/// glyph of each part but the final one takes `boundary[k]`: its advance before the next part's
/// first character. The flag says whether the parts were shaped alike (one family and face, the
/// same extents: no fallback face's extents in some part only); if not, the run is only good for
/// comparing glyphs.
fn compose_words(
    text: &str,
    parts: &[std::sync::Arc<ShapedRun>],
    boundary: &[f32],
) -> Option<(ShapedRun, bool)> {
    let first = parts.first()?;
    let m = &first.metrics;
    let same_metrics = |n: &TextMetrics| {
        (n.height, n.ascent, n.descent, n.leading, n.underline_offset, n.underline_thickness,
            n.strikethrough_offset, n.strikethrough_thickness, n.overline_offset)
            == (m.height, m.ascent, m.descent, m.leading, m.underline_offset, m.underline_thickness,
                m.strikethrough_offset, m.strikethrough_thickness, m.overline_offset)
    };
    let alike = parts.iter().all(|p| {
        p.font_family == first.font_family
            && p.face == first.face
            && p.direction == TextDirection::Ltr
            && same_metrics(&p.metrics)
    });
    let mut glyphs = Vec::with_capacity(parts.iter().map(|p| p.glyphs.len()).sum());
    // Pen positions summed in the order the whole-run shaper sums them, so they are the same
    // floats.
    let mut x = 0.0f32;
    let mut base = 0u32;
    for (k, p) in parts.iter().enumerate() {
        let last = p.glyphs.len().checked_sub(1)?;
        for (i, g) in p.glyphs.iter().enumerate() {
            let advance = match boundary.get(k) {
                Some(&a) if i == last => a,
                _ => g.advance,
            };
            glyphs.push(PositionedGlyph { x, advance, cluster: g.cluster + base, ..g.clone() });
            x += advance;
        }
        base += p.text.chars().count() as u32;
    }
    let run = ShapedRun {
        text: text.to_string(),
        glyphs,
        font_family: first.font_family.clone(),
        font_weight: first.font_weight,
        font_style: first.font_style,
        font_stretch: first.font_stretch,
        font_size: first.font_size,
        metrics: TextMetrics { width: x, ..m.clone() },
        direction: TextDirection::Ltr,
        face: first.face.clone(),
    };
    Some((run, alike))
}

/// Bytes the process's pass memos (the wrap memo here and the line-run memo, PASS-MEMO) may hold
/// together, as they count them: every thread, every view, both passes. The process's footprint
/// grows 1.5-2x the counted bytes (allocator overhead, the box tree's clones), so 256 MB counted
/// is about 450 MB of real memory. Census2x's text page counts 6.1 MB at 87k characters (a
/// bing.com-sized page) and 150 MB at 2.6M (+220-300 MB footprint), both within it. Past it whole
/// views are dropped, the oldest pass first (`pass_memo::Budget`).
pub(crate) const TEXT_PASS_MEMO_BUDGET_BYTES: usize = 256 << 20;

/// The budget every pass memo of the process shares.
pub(crate) static TEXT_PASS_MEMO_BUDGET: crate::pass_memo::Budget =
    crate::pass_memo::Budget::new(TEXT_PASS_MEMO_BUDGET_BYTES);

/// Room for `bytes` more in the pass memos, never dropping the views this thread's current
/// layout and paint passes belong to. Whether it fits.
pub(crate) fn pass_memo_room(bytes: usize) -> bool {
    // A memo with no begin on this thread files under owner 0, which is not protected (and, never
    // begun, is the first dropped): shaping outside any pass cannot hold the budget.
    let protect: Vec<(u64, u64)> = [
        PASS_WRAP_MEMO.with(|m| m.borrow().current_view()),
        crate::LINE_RUN_MEMO.with(|m| m.borrow().current_view()),
    ]
    .into_iter()
    .flatten()
    .collect();
    TEXT_PASS_MEMO_BUDGET.make_room(bytes, &protect)
}

/// The process's pass memos: bytes held, and views dropped whole to stay in the budget.
pub fn pass_memo_budget() -> (usize, u64) {
    (TEXT_PASS_MEMO_BUDGET.bytes(), TEXT_PASS_MEMO_BUDGET.evictions())
}

/// A wrap's whole input: `wrap_text_lines`' arguments, the shaper's letter/word-spacing and the
/// web-font generation.
pub(crate) struct PassWrapKey {
    text: String,
    primary: String,
    fallbacks: Vec<String>,
    weight: u16,
    style: FontStyle,
    stretch: FontStretch,
    size: u32,
    first_line_max_width: u32,
    max_width: u32,
    word_break: CssWordBreak,
    overflow_wrap: CssOverflowWrap,
    starts_mid_line: bool,
    white_space: WhiteSpace,
    letter_spacing: u32,
    word_spacing: u32,
    generation: u64,
}

thread_local! {
    pub(crate) static PASS_WRAP_MEMO: std::cell::RefCell<crate::pass_memo::PassMemo<PassWrapKey, Vec<WrappedLine>>> =
        std::cell::RefCell::new(crate::pass_memo::PassMemo::new(&TEXT_PASS_MEMO_BUDGET));
}

/// `RUSTKIT_TEXT_PASS_MEMO`: `off` (or `0`) turns the pass wrap and line-run memos off (A/B);
/// `verify` recomputes every hit uncached and panics, naming the field, when the two differ (a
/// key that misses an input); anything else is on (the default). Read once.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PassMemoMode {
    Off,
    On,
    Verify,
}

pub(crate) fn pass_memo_mode() -> PassMemoMode {
    #[cfg(test)]
    {
        if PASS_MEMO_OFF.with(|off| off.get()) || WRAP_WINDOW_OFF.with(|off| off.get()) {
            return PassMemoMode::Off;
        }
        if PASS_MEMO_VERIFY.with(|v| v.get()) {
            return PassMemoMode::Verify;
        }
    }
    static MODE: std::sync::OnceLock<PassMemoMode> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("RUSTKIT_TEXT_PASS_MEMO").as_deref() {
        Ok("off") | Ok("0") => PassMemoMode::Off,
        Ok("verify") => PassMemoMode::Verify,
        _ => PassMemoMode::On,
    })
}

pub(crate) fn pass_memo_on() -> bool {
    pass_memo_mode() != PassMemoMode::Off
}

/// Verify mode: the memo's answer and the uncached one must be the same; the panic names the first
/// field (of their `{:#?}` forms) that differs.
pub(crate) fn verify_pass_memo_hit<T: std::fmt::Debug>(what: &str, input: &str, memo: &T, fresh: &T) {
    let (a, b) = (format!("{memo:#?}"), format!("{fresh:#?}"));
    if a == b {
        return;
    }
    let at = a
        .lines()
        .zip(b.lines())
        .enumerate()
        .find(|(_, (x, y))| x != y)
        .map(|(i, (x, y))| format!("line {i}: memo `{}`, uncached `{}`", x.trim(), y.trim()))
        .unwrap_or_else(|| "one form is longer".to_string());
    panic!(
        "PASS-MEMO verify: the {what} memo's answer for {input:?} differs from the uncached one at {at}"
    );
}

#[cfg(test)]
thread_local! {
    /// Test-only: no pass wrap or line-run memo (the equivalence tests' reference).
    pub(crate) static PASS_MEMO_OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Test-only: verify mode on this thread.
    pub(crate) static PASS_MEMO_VERIFY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The view whose layout pass starts now (PASS-MEMO): wraps it does not repeat from its last
/// pass are dropped after this one. The engine calls it once per document layout.
pub fn begin_layout_pass(owner: u64) {
    PASS_WRAP_MEMO.with(|m| m.borrow_mut().begin(owner));
}

/// This thread's pass wrap memo hits and misses so far (PASS-MEMO): a relayout that touched one
/// paragraph of many misses once.
pub fn wrap_memo_counts() -> (u64, u64) {
    PASS_WRAP_MEMO.with(|m| m.borrow().counts())
}

#[cfg(test)]
pub(crate) fn wrap_memo_bytes() -> usize {
    PASS_WRAP_MEMO.with(|m| m.borrow().bytes())
}

#[cfg(test)]
pub(crate) fn clear_pass_memos() {
    PASS_WRAP_MEMO.with(|m| m.borrow_mut().clear());
    crate::LINE_RUN_MEMO.with(|m| m.borrow_mut().clear());
}

fn wrapped_lines_bytes(text: &str, lines: &[WrappedLine]) -> usize {
    use std::mem::size_of;
    let mut n = size_of::<PassWrapKey>() + text.len() + 64;
    for l in lines {
        n += size_of::<WrappedLine>();
        for r in &l.runs {
            n += size_of::<ShapedRun>() + r.text.capacity() + r.font_family.capacity()
                + r.glyphs.capacity() * size_of::<PositionedGlyph>();
        }
    }
    n
}

/// Text shaper for complex text layout.
pub struct TextShaper {
    #[allow(dead_code)]
    cache: FontCache,
    /// `letter-spacing` and `word-spacing` in px that the wrap functions fit lines with
    /// (LETTER-SPACING-BREAK). The runs they return are still unspaced: the spacing is applied
    /// where the lines are shaped for paint (`ShapedRun::apply_spacing`).
    spacing: (f32, f32),
}

impl TextShaper {
    /// Create a new text shaper.
    pub fn new() -> Self {
        Self {
            cache: FontCache::new(),
            spacing: (0.0, 0.0),
        }
    }

    /// This shaper with the `letter-spacing` and `word-spacing` (px) its wrap functions fit
    /// lines with. The spacing is part of the content's width (CSS Text 3 §8), so a line breaks
    /// where its spaced width no longer fits: without it `1 2` at `letter-spacing:1em` in a 5em
    /// box stayed on one line 6em wide (WPT css-text/letter-spacing/letter-spacing-200).
    pub fn with_spacing(mut self, letter_spacing: f32, word_spacing: f32) -> Self {
        self.spacing = (letter_spacing, word_spacing);
        self
    }

    /// `run`'s width with this shaper's spacing, as `ShapedRun::apply_spacing` would make it:
    /// the letter-spacing after every glyph and the word-spacing after every white-space glyph.
    /// The two must count the same units (per glyph, so a ligature or a cluster takes one
    /// letter-spacing): if they disagree, lines are fitted at one width and painted at another.
    fn fit_width(&self, run: &ShapedRun) -> f32 {
        let (letter, word) = self.spacing;
        if letter == 0.0 && word == 0.0 {
            return run.metrics.width;
        }
        let spaces = if word == 0.0 {
            0
        } else {
            run.glyphs.iter().filter(|g| g.character.is_whitespace()).count()
        };
        run.metrics.width + letter * run.glyphs.len() as f32 + word * spaces as f32
    }

    /// `line`'s width with this shaper's spacing: what it takes on its line box, and what
    /// `text-align` aligns. The wrap functions fit lines with it but return their unspaced width
    /// (LETTER-SPACING-BREAK).
    ///
    /// Spaces that hang off the line's end are not in `line.width` (`line_ink_width`), so they
    /// take no spacing here either: Chrome centres `1 2 3 ` at `letter-spacing:0.5em` (Ahem 20px)
    /// as 150px, where spacing the hanging space too made it 160.
    pub fn spaced_width(&self, line: &WrappedLine) -> f32 {
        let (letter, word) = self.spacing;
        if letter == 0.0 && word == 0.0 {
            return line.width;
        }
        let extra: f32 = line.runs.iter().map(|r| self.fit_width(r) - r.metrics.width).sum();
        let unspaced: f32 = line.runs.iter().map(|r| r.metrics.width).sum();
        let hanging = line.runs.last().map_or(0, |r| {
            let trailing = r.glyphs.iter().rev().take_while(|g| is_collapsible_space(g.character));
            let (count, advance) = trailing.fold((0usize, 0.0f32), |(n, a), g| (n + 1, a + g.advance));
            // They hang only where the wrap left them out of the line's width.
            if count > 0 && unspaced - line.width >= advance - 0.01 {
                count
            } else {
                0
            }
        });
        line.width + extra - hanging as f32 * (letter + word)
    }

    /// Whether `c`, a character the primary face lacks, takes the emoji
    /// presentation on Windows (Unicode TR51 ED-9, as Chrome's
    /// `SymbolsIterator`): U+FE0F after it asks for the emoji face if `c` can
    /// be one, U+FE0E for a text face, and otherwise Emoji_Presentation decides.
    #[cfg(windows)]
    fn windows_presentation(c: char, next: Option<char>) -> bool {
        match rustkit_text::Variation::after(next) {
            rustkit_text::Variation::Emoji => rustkit_text::has_emoji_property(c),
            rustkit_text::Variation::Text => false,
            rustkit_text::Variation::None => rustkit_text::has_emoji_presentation(c),
        }
    }

    /// Shape text using DirectWrite on Windows (uncached; see `shape`).
    #[cfg(windows)]
    fn shape_uncached(
        &self,
        text: &str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
    ) -> Result<ShapedRun, TextError> {
        // The face is chosen for the text's first non-space character (R1 HOLD 6292996167, #1738).
        let _probe = rustkit_text::webfonts::ProbeScope::for_text(text);
        if text.is_empty() {
            return Ok(ShapedRun {
                text: String::new(),
                glyphs: Vec::new(),
                font_family: font_chain.primary.clone(),
                font_weight: weight,
                font_style: style,
                font_stretch: stretch,
                font_size: size,
                metrics: TextMetrics::with_font_size(size),
                direction: TextDirection::Ltr,
                face: None,
            });
        }

        let collection =
            RkFontCollection::system().map_err(|e| TextError::DirectWriteError(e.to_string()))?;

        // The first family in the chain that resolves (`resolve_windows_face`, which paint uses
        // too, so the glyphs drawn are the face measured here).
        let mut font_family_name = font_chain.primary.clone();
        let found_font = resolve_windows_face_in(&collection, font_chain, weight, style, stretch).map(
            |(face, family, postscript_name)| {
                font_family_name = family;
                (face, postscript_name)
            },
        );

        // If we found a font, use DirectWrite for accurate shaping
        if let Some((face, postscript_name)) = found_font {
            let design_metrics = face
                .metrics()
                .map_err(|e| TextError::DirectWriteError(e.to_string()))?;

            let units_per_em = design_metrics.design_units_per_em as f32;
            let scale = size / units_per_em;

            // Get glyph indices - handle Result
            let text_chars: Vec<char> = text.chars().collect();
            let codepoints: Vec<u32> = text_chars.iter().map(|c| *c as u32).collect();

            // Try to get glyph indices, fall back to simple shaping if it fails
            if let Ok(glyph_indices) = face.glyph_indices(&codepoints) {
                // Try to get glyph metrics
                if let Ok(glyph_metrics) = face.design_glyph_metrics(&glyph_indices, false) {
                    let mut glyphs = Vec::with_capacity(text_chars.len());
                    let mut x_offset: f32 = 0.0;

                    // Advances for characters the primary face has no glyph
                    // for. Chrome takes them from the face it falls back to,
                    // and the renderer paints emoji from Segoe UI Emoji, so
                    // the emoji's advance must come from that face too or
                    // the glyph is centred on the wrong width (image-gallery
                    // placed every emoji 8 px right of Chrome). Looked up
                    // once per shape, only when an emoji actually appears.
                    //
                    // A symbol WITHOUT Emoji_Presentation (U+1F6E1, U+2699,
                    // U+2B07) is not an emoji to Chrome: its DirectWrite
                    // fallback draws it from Segoe UI Symbol, a text face
                    // (and so does U+FE0E after any of them). Only an
                    // Emoji_Presentation character, or one U+FE0F turns into
                    // an emoji, takes Segoe UI Emoji (`windows_presentation`).
                    let fallback_advance =
                        |slot: &mut Option<Option<(rustkit_text::FontFace, f32)>>, family: &str, c: char| -> Option<f32> {
                            let face = slot.get_or_insert_with(|| {
                                let family = collection.font_family_by_name(family).ok()??;
                                let font = family
                                    .first_matching_font(
                                        RkFontWeight::from_u32(400),
                                        RkFontStretch::from_u32(5),
                                        RkFontStyle::Normal,
                                    )
                                    .ok()?;
                                let face = font.create_font_face().ok()?;
                                let upem = face.metrics().ok()?.design_units_per_em as f32;
                                Some((face, size / upem))
                            });
                            let (face, scale) = face.as_ref()?;
                            let ids = face.glyph_indices(&[c as u32]).ok()?;
                            if ids[0] == 0 {
                                return None;
                            }
                            let m = face.design_glyph_metrics(&ids, false).ok()?;
                            Some(m[0].advance_width as f32 * scale)
                        };
                    let mut emoji_face: Option<Option<(rustkit_text::FontFace, f32)>> = None;
                    let mut symbol_face: Option<Option<(rustkit_text::FontFace, f32)>> = None;
                    // Which fallback faces this run drew a character from: their
                    // extents are united into the run's line below.
                    let (mut used_symbol, mut used_emoji) = (false, false);
                    // Any other face a missing glyph was measured in
                    // (`rustkit_text::text_fallback_face`: Blink's per-block
                    // table, then DirectWrite's system fallback), by family,
                    // with its px-per-design-unit scale.
                    let mut text_faces: Vec<(String, rustkit_text::FontFace, f32)> = Vec::new();
                    // Pair kerning, as Chrome kerns (HarfBuzz, the face's GPOS
                    // `kern`): "Tools" in 13px Segoe UI Semibold is 30.437 in
                    // Chrome for Testing 148 win64, 31.700 of nominal advances.
                    let kerned = face.kerned_advances(text, size);

                    for (i, (&glyph_id, &c)) in
                        glyph_indices.iter().zip(text_chars.iter()).enumerate()
                    {
                        let mut face = GlyphFace::Primary;
                        let advance = if Self::is_default_ignorable(c) {
                            // Variation selectors, joiners and the like take
                            // no space; the primary face's .notdef would.
                            0.0
                        } else if glyph_id == 0 && rustkit_text::is_emoji(c) {
                            let notdef = if i < glyph_metrics.len() {
                                glyph_metrics[i].advance_width as f32 * scale
                            } else {
                                size * 0.5
                            };
                            let emoji = Self::windows_presentation(c, text_chars.get(i + 1).copied());
                            let text_face = if emoji {
                                None
                            } else {
                                fallback_advance(&mut symbol_face, "Segoe UI Symbol", c)
                            };
                            match text_face {
                                Some(advance) => {
                                    face = GlyphFace::Fallback { emoji: false };
                                    used_symbol = true;
                                    advance
                                }
                                // An emoji, or a symbol Segoe UI Symbol lacks:
                                // Segoe UI Emoji's, as before.
                                None => {
                                    face = GlyphFace::Fallback { emoji: true };
                                    match fallback_advance(&mut emoji_face, "Segoe UI Emoji", c) {
                                        Some(advance) => {
                                            used_emoji = true;
                                            advance
                                        }
                                        None => notdef,
                                    }
                                }
                            }
                        } else if glyph_id == 0 && !c.is_control() && !c.is_whitespace() {
                            // A character the primary face lacks that is not
                            // an emoji: Chrome draws it from its fallback
                            // face (U+25BE from Cambria Math under Segoe UI),
                            // not the primary's .notdef.
                            let notdef = if i < glyph_metrics.len() {
                                glyph_metrics[i].advance_width as f32 * scale
                            } else {
                                size * 0.5
                            };
                            let measured = rustkit_text::text_fallback_face(c, &font_family_name).and_then(|(fb, name)| {
                                let ids = fb.glyph_indices(&[c as u32]).ok()?;
                                let upem = fb.metrics().ok()?.design_units_per_em as f32;
                                let m = fb.design_glyph_metrics(&ids, false).ok()?;
                                let fb_scale = size / upem;
                                // Whole-pixel at a size the face has a bitmap
                                // strike for, as Skia measures it (Cambria Math
                                // at 12 and 16px).
                                let advance = fb
                                    .gdi_classic_advance(ids[0], size)
                                    .unwrap_or(m[0].advance_width as f32 * fb_scale);
                                if !text_faces.iter().any(|(n, _, _)| *n == name) {
                                    text_faces.push((name, fb, fb_scale));
                                }
                                Some(advance)
                            });
                            match measured {
                                Some(advance) => {
                                    face = GlyphFace::Fallback { emoji: false };
                                    advance
                                }
                                None => notdef,
                            }
                        } else if let Some(advance) = kerned.as_ref().and_then(|k| k.get(i).copied()) {
                            advance
                        } else if i < glyph_metrics.len() {
                            glyph_metrics[i].advance_width as f32 * scale
                        } else {
                            size * 0.5
                        };

                        glyphs.push(PositionedGlyph {
                            glyph_id,
                            x: x_offset,
                            y: 0.0,
                            advance,
                            character: c,
                            cluster: i as u32,
                            face,
                        });

                        x_offset += advance;
                    }

                    let mut ascent = design_metrics.ascent as f32 * scale;
                    let mut descent = design_metrics.descent as f32 * scale;
                    let mut leading = design_metrics.line_gap as f32 * scale;
                    // Blink unites every face the run drew from into its line
                    // under `line-height: normal` (`unite_fallback_extents`,
                    // shared with the macOS shaper): Chrome for Testing 148
                    // win64 builds Arial 14px with U+1F6E1 (Segoe UI Symbol)
                    // a 19px line, plain 16. One face at a time.
                    //
                    // Blink rounds each face's ascent, descent and line gap
                    // to whole pixels before uniting them (SimpleFontData):
                    // 16px Segoe UI with U+21BB (Cambria Math, typo metrics
                    // 0.7778 / 0.2222 / gap 0.1724) is 17 + max(4, 4 + 1.5)
                    // = 22.5, a 23px line, where the raw extents give 22.
                    let mut united: Vec<(rustkit_text::FontFace, f32)> = Vec::new();
                    for (used, slot) in [(used_symbol, &symbol_face), (used_emoji, &emoji_face)] {
                        if let Some(Some((fb_face, fb_scale))) = slot.as_ref().filter(|_| used) {
                            united.push((fb_face.clone(), *fb_scale));
                        }
                    }
                    united.extend(text_faces.iter().map(|(_, fb, fb_scale)| (fb.clone(), *fb_scale)));
                    if !united.is_empty() {
                        (ascent, descent, leading) = (ascent.round(), descent.round(), leading.round());
                    }
                    for (fb_face, fb_scale) in &united {
                        if let Ok(m) = fb_face.metrics() {
                            (ascent, descent, leading) = unite_fallback_extents(
                                (ascent, descent, leading),
                                (
                                    (m.ascent as f32 * fb_scale).round(),
                                    (m.descent as f32 * fb_scale).round(),
                                    (m.line_gap as f32 * fb_scale).round(),
                                ),
                            );
                        }
                    }

                    let metrics = TextMetrics {
                        width: x_offset,
                        height: ascent + descent + leading,
                        ascent,
                        descent,
                        leading,
                        underline_offset: design_metrics.underline_position as f32 * scale,
                        underline_thickness: design_metrics.underline_thickness as f32 * scale,
                        strikethrough_offset: design_metrics.strikethrough_position as f32 * scale,
                        strikethrough_thickness: design_metrics.strikethrough_thickness as f32
                            * scale,
                        overline_offset: -ascent,
                    };

                    // Name the face the glyph ids above belong to, and keep
                    // it, so paint can draw this run with it instead of
                    // resolving the family list a second time (see
                    // `FaceIdentity`).
                    let face_identity = FaceIdentity {
                        id: rustkit_text::intern_face(&face),
                        postscript_name: postscript_name.clone(),
                        face_index: face.index(),
                    };

                    return Ok(ShapedRun {
                        text: text.to_string(),
                        glyphs,
                        font_family: font_family_name,
                        font_weight: weight,
                        font_style: style,
                        font_stretch: stretch,
                        font_size: size,
                        metrics,
                        direction: TextDirection::Ltr,
                        face: Some(face_identity),
                    });
                }
            }
        }

        // Fallback to simple shaping
        self.shape_simple(text, font_chain, weight, style, stretch, size)
    }

    /// Simple shaping fallback when DirectWrite is unavailable.
    /// Default-ignorable code points that Chrome lays out with zero
    /// advance: variation selectors (U+FE0F asks for emoji presentation),
    /// zero-width space/joiner/non-joiner, word joiner, BOM.
    #[cfg(windows)]
    fn is_default_ignorable(c: char) -> bool {
        matches!(c as u32, 0xFE00..=0xFE0F | 0x200B..=0x200D | 0x2060 | 0xFEFF | 0xE0100..=0xE01EF)
    }

    #[cfg(windows)]
    fn shape_simple(
        &self,
        text: &str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
    ) -> Result<ShapedRun, TextError> {
        let avg_char_width = size * 0.5;
        let mut glyphs = Vec::with_capacity(text.len());
        let mut x_offset: f32 = 0.0;

        for (i, c) in text.chars().enumerate() {
            let advance = if c.is_ascii() {
                avg_char_width
            } else {
                size // CJK and other wide characters
            };

            glyphs.push(PositionedGlyph {
                glyph_id: c as u16,
                x: x_offset,
                y: 0.0,
                advance,
                character: c,
                cluster: i as u32,
                face: GlyphFace::Primary,
            });

            x_offset += advance;
        }

        let metrics = TextMetrics {
            width: x_offset,
            ..TextMetrics::with_font_size(size)
        };

        Ok(ShapedRun {
            text: text.to_string(),
            glyphs,
            font_family: font_chain.primary.clone(),
            font_weight: weight,
            font_style: style,
            font_stretch: stretch,
            font_size: size,
            metrics,
            direction: TextDirection::Ltr,
            face: None,
        })
    }

    /// Shape text with the given style, on every platform.
    ///
    /// Results are memoised per thread. Layout shapes the same strings over
    /// and over: every flex/grid measuring pass re-wraps its text, and each
    /// wrap probes a prefix per break opportunity. On cnn, line wrapping was
    /// 29% of the main thread, spread over thousands of small repeated
    /// shapes. The answer depends only on the arguments and on the installed
    /// `@font-face` set, so entries are dropped whenever that set changes
    /// (the rule `create_ct_font_with_traits` uses). The measuring itself is
    /// each platform's `shape_uncached`.
    pub fn shape(
        &self,
        text: &str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
    ) -> Result<ShapedRun, TextError> {
        let run = self.shape_shared(text, font_chain, weight, style, stretch, size)?;
        #[cfg(test)]
        if std::rc::Rc::strong_count(&run) > 1 {
            RUN_COPIES.with(|c| c.set(c.get() + 1));
        }
        Ok(std::rc::Rc::unwrap_or_clone(run))
    }

    /// [`Self::shape`], answered with the memo's own run (ALLOC-SOURCES): a caller that only reads
    /// the run (its metrics, its width) takes no copy of its glyphs and text.
    pub fn shape_shared(
        &self,
        text: &str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
    ) -> Result<std::rc::Rc<ShapedRun>, TextError> {
        #[cfg(test)]
        SHAPED_CHARS.with(|c| c.set(c.get() + text.chars().count()));
        // `font-size: 0`: no glyph, no advance, no extent. Core Text is not
        // asked: it answers a size of 0 with its default size, so text that
        // a page had hidden this way was measured about 12px tall.
        if size <= 0.0 {
            return Ok(std::rc::Rc::new(ShapedRun {
                text: text.to_string(),
                glyphs: Vec::new(),
                font_family: font_chain.primary.clone(),
                font_weight: weight,
                font_style: style,
                font_stretch: stretch,
                font_size: 0.0,
                metrics: TextMetrics::with_font_size(0.0),
                direction: TextDirection::Ltr,
                face: None,
            }));
        }

        let generation = rustkit_text::webfonts::generation();
        // A hit is answered from a borrowed view of the key; only a miss builds the owned key it
        // stores (ALLOC-SOURCES).
        let view = (
            text,
            font_chain.primary.as_str(),
            font_chain.fallbacks.as_slice(),
            weight.0,
            style as u8,
            stretch as u8,
            size.to_bits(),
        );
        let cached = SHAPED_MEMO.with(|m| {
            let mut m = m.borrow_mut();
            m.sync_generation(generation);
            m.get_by(&view as &dyn ShapedKeyLike)
        });
        if let Some(run) = cached {
            return Ok(run);
        }
        #[cfg(test)]
        MISSES.with(|c| c.set(c.get() + 1));
        let run = match self.shape_by_words(text, font_chain, weight, style, stretch, size, true)? {
            Some(run) => run,
            None => self.shape_uncached(text, font_chain, weight, style, stretch, size)?,
        };
        let run = std::rc::Rc::new(run);
        let key = shaped_key(text, font_chain, weight, style, stretch, size);
        SHAPED_MEMO.with(|m| m.borrow_mut().insert(key, run.clone()));
        Ok(run)
    }

    /// WORD-SHAPE-CACHE: `text` shaped word by word, each word (and space) from the per-font word
    /// memo, composed into the run shaping it whole gives; None when it must be shaped whole: no
    /// space, a character outside `word_shapeable`, a font `word_safe` turns away, or parts not
    /// shaped alike. This shaper forms no ligatures (Core Text's line is asked with ligatures
    /// off) and finds each glyph without context, so the only effect one word has on another is
    /// pair kerning across the space, which the boundary pairs carry (`compose_words`).
    #[allow(clippy::too_many_arguments)]
    fn shape_by_words(
        &self,
        text: &str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
        warm: bool,
    ) -> Result<Option<ShapedRun>, TextError> {
        #[cfg(test)]
        if WORD_SHAPING_OFF.with(|off| off.get()) {
            return Ok(None);
        }
        match word_shape_mode() {
            WordShapeMode::Off => return Ok(None),
            WordShapeMode::On => {}
            WordShapeMode::Verify => {
                // Every run taken from the store is also shaped whole and must be identical.
                let run = self.shape_by_words_unverified(text, font_chain, weight, style, stretch, size, warm)?;
                if let Some(run) = &run {
                    let whole = self.shape_uncached(text, font_chain, weight, style, stretch, size)?;
                    word_shape_verify(text, run, &whole);
                }
                return Ok(run);
            }
        }
        self.shape_by_words_unverified(text, font_chain, weight, style, stretch, size, warm)
    }

    #[allow(clippy::too_many_arguments)]
    fn shape_by_words_unverified(
        &self,
        text: &str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
        warm: bool,
    ) -> Result<Option<ShapedRun>, TextError> {
        // Past WORD_COMPOSE_MAX_UNITS Core Text kerns nothing, so such a run is shaped whole.
        // (Word-shapeable characters are all in the BMP: one UTF-16 unit each.)
        let shapeable = text.len() <= 2 * WORD_COMPOSE_MAX_UNITS
            && text.chars().count() <= WORD_COMPOSE_MAX_UNITS
            && text.chars().all(|c| c == ' ' || word_shapeable(c));
        let outcome = if !text.contains(' ') {
            // One word: from the word memo (shaped alone, which is shaping it whole), where it is
            // kept past the shaped-text memo's laps.
            if shapeable
                && !text.is_empty()
                && self.word_safe(font_chain, weight, style, stretch, size, text.len(), warm)?
            {
                let words = self.font_words(font_chain, weight, style, stretch, size);
                let run = self.shape_word(&words, text, font_chain, weight, style, stretch, size)?;
                return Ok(Some(std::sync::Arc::unwrap_or_clone(run)));
            }
            0
        } else if !shapeable {
            1
        } else if !self.word_safe(font_chain, weight, style, stretch, size, text.len(), warm)? {
            2
        } else {
            match self.compose_from_words(text, font_chain, weight, style, stretch, size)? {
                Some((run, true)) => {
                    WORD_OUTCOMES.with(|o| {
                        let mut v = o.get();
                        v[4] += 1;
                        o.set(v);
                    });
                    return Ok(Some(run));
                }
                _ => 3,
            }
        };
        // RUST_LOG=rustkit_layout=debug: why runs are shaped whole, at every doubling.
        WORD_OUTCOMES.with(|o| {
            let mut v = o.get();
            v[outcome] += 1;
            o.set(v);
            let n: u64 = v.iter().sum();
            if n.is_power_of_two() {
                tracing::debug!(
                    no_space = v[0], other_script = v[1], font = v[2], unlike = v[3], composed = v[4],
                    "word shaper: runs shaped whole, by reason, and composed"
                );
            }
        });
        Ok(None)
    }

    /// `text`'s words and spaces from the word memo, each part's last advance from the memo's
    /// shape of the character pair across the boundary (`compose_words`).
    fn compose_from_words(
        &self,
        text: &str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
    ) -> Result<Option<(ShapedRun, bool)>, TextError> {
        let words = self.font_words(font_chain, weight, style, stretch, size);
        let segs: Vec<&str> = word_segments(text).collect();
        let mut parts = Vec::with_capacity(segs.len());
        for seg in &segs {
            parts.push(self.shape_word(&words, seg, font_chain, weight, style, stretch, size)?);
        }
        let mut boundary = Vec::with_capacity(segs.len().saturating_sub(1));
        let mut pair = String::new();
        for w in segs.windows(2) {
            let (Some(a), Some(b)) = (w[0].chars().last(), w[1].chars().next()) else {
                return Ok(None);
            };
            pair.clear();
            pair.push(a);
            pair.push(b);
            let shaped = self.shape_word(&words, &pair, font_chain, weight, style, stretch, size)?;
            if shaped.glyphs.len() != 2 {
                return Ok(None);
            }
            boundary.push(shaped.glyphs[0].advance);
        }
        Ok(compose_words(text, &parts, &boundary))
    }

    /// The word store of this face: the process's for a system face, this thread's for a web font.
    fn font_words(
        &self,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
    ) -> FontWordsRef {
        let key = shaped_key("", font_chain, weight, style, stretch, size);
        let italic = style == FontStyle::Italic;
        let fresh = || std::sync::Arc::new(std::sync::Mutex::new(FontWords { words: HashMap::new(), bytes: 0 }));
        let system = font_chain
            .all_families()
            .all(|f| rustkit_text::webfonts::face_id(f, weight.0, italic) == 0);
        if system {
            let epoch = rustkit_text::webfonts::epoch();
            {
                let r = SYSTEM_WORDS.read().unwrap_or_else(|e| e.into_inner());
                if r.0 == epoch {
                    if let Some(f) = r.1.get(&key) {
                        return f.clone();
                    }
                }
            }
            let mut w = SYSTEM_WORDS.write().unwrap_or_else(|e| e.into_inner());
            if w.0 != epoch {
                *w = (epoch, HashMap::new());
            }
            w.1.entry(key).or_insert_with(fresh).clone()
        } else {
            let generation = rustkit_text::webfonts::generation();
            WEB_WORDS.with(|w| {
                let mut w = w.borrow_mut();
                if w.0 != generation {
                    *w = (generation, HashMap::new());
                }
                w.1.entry(key).or_insert_with(fresh).clone()
            })
        }
    }

    /// One word (or space, or boundary pair) from `words`, shaped alone on a miss.
    #[allow(clippy::too_many_arguments)]
    fn shape_word(
        &self,
        words: &FontWordsRef,
        word: &str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
    ) -> Result<std::sync::Arc<ShapedRun>, TextError> {
        let cached = words.lock().unwrap_or_else(|e| e.into_inner()).words.get(word).cloned();
        let (mut hits, mut misses) = WORD_COUNTS.with(|c| c.get());
        if cached.is_some() {
            hits += 1;
        } else {
            misses += 1;
        }
        WORD_COUNTS.with(|c| c.set((hits, misses)));
        // RUST_LOG=rustkit_layout=debug: the hit rate at every doubling of lookups.
        if (hits + misses).is_power_of_two() {
            tracing::debug!(hits, misses, stored_bytes = word_store_bytes(), "word shape memo");
        }
        if let Some(run) = cached {
            return Ok(run);
        }
        let run = std::sync::Arc::new(self.shape_uncached(word, font_chain, weight, style, stretch, size)?);
        let bytes = word_entry_bytes(word, &run);
        let mut f = words.lock().unwrap_or_else(|e| e.into_inner());
        use std::sync::atomic::Ordering::Relaxed;
        if WORD_BYTES.load(Relaxed) + bytes > WORD_SHAPE_MEMO_BYTES {
            // Past the budget this face starts over (its words come back as they recur).
            WORD_BYTES.fetch_sub(f.bytes, Relaxed);
            f.words.clear();
            f.bytes = 0;
        }
        if f.words.insert(word.into(), run.clone()).is_none() {
            f.bytes += bytes;
            WORD_BYTES.fetch_add(bytes, Relaxed);
        }
        Ok(run)
    }

    /// Whether this font shapes word by word: `word_probe` (every word-shapeable character between
    /// spaces) shaped whole and composed from words and boundary pairs agree glyph for glyph, i.e.
    /// its kerning with a space is a pair's. Probed once per face, after it has shaped
    /// `WORD_SHAPE_WARMUP_CHARS` characters whole (`warm`; tests probe at once): once for the
    /// process for a system face, once per web-font generation on its thread for a web font.
    #[allow(clippy::too_many_arguments)]
    fn word_safe(
        &self,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
        text_chars: usize,
        warm: bool,
    ) -> Result<bool, TextError> {
        // Whether kerning across a space is a pair's is the face's, not the size's: one probe per
        // family list and style, at the first size asked. A list that resolves to no web font on
        // this thread is a system face, the same on every thread: its answer is kept for the
        // process (until process-wide face state resets).
        let key = shaped_key("", font_chain, weight, style, stretch, 0.0);
        let italic = style == FontStyle::Italic;
        let system = font_chain
            .all_families()
            .all(|f| rustkit_text::webfonts::face_id(f, weight.0, italic) == 0);
        let (generation, epoch) = (rustkit_text::webfonts::generation(), rustkit_text::webfonts::epoch());
        // The state for this face, updated by `f`, in the process map or this thread's.
        let with_state = |f: &mut dyn FnMut(&mut WordFace) -> Option<bool>| -> Option<bool> {
            if system {
                let mut w = WORD_SAFE_SYSTEM.lock().unwrap_or_else(|e| e.into_inner());
                if w.0 != epoch {
                    *w = (epoch, HashMap::new());
                }
                f(w.1.entry(key.clone()).or_insert(WordFace::Warming(0)))
            } else {
                WORD_SAFE.with(|w| {
                    let mut w = w.borrow_mut();
                    if w.0 != generation {
                        *w = (generation, HashMap::new());
                    }
                    f(w.1.entry(key.clone()).or_insert(WordFace::Warming(0)))
                })
            }
        };
        // A face is shaped whole while it warms up (`WORD_SHAPE_WARMUP_CHARS`), then probed off
        // this thread, so no layout waits on the probe: a system face once for the process, a web
        // face on a thread given this thread's web-font set, once per set. Tests (`warm` false)
        // and WORD_PROBE_INLINE probe here at once.
        let inline = !warm || WORD_PROBE_INLINE.with(|c| c.get());
        let mut start: Option<std::sync::Arc<std::sync::atomic::AtomicU8>> = None;
        let mut await_cell: Option<std::sync::Arc<std::sync::atomic::AtomicU8>> = None;
        let mut warmed = 0usize;
        let known = with_state(&mut |state: &mut WordFace| match state {
            WordFace::Safe => Some(true),
            WordFace::Unsafe => Some(false),
            WordFace::Probing(cell) => match cell.load(std::sync::atomic::Ordering::Acquire) {
                0 if inline => {
                    // Inline (tests): another thread's probe of this face is running; wait for it.
                    await_cell = Some(cell.clone());
                    None
                }
                0 => Some(false),
                answer => {
                    *state = if answer == 1 { WordFace::Safe } else { WordFace::Unsafe };
                    Some(answer == 1)
                }
            },
            WordFace::Warming(n) if !inline && *n + text_chars < WORD_SHAPE_WARMUP_CHARS => {
                *n += text_chars;
                Some(false)
            }
            WordFace::Warming(_) if !inline => {
                let cell = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
                start = Some(cell.clone());
                *state = WordFace::Probing(cell);
                Some(false)
            }
            WordFace::Warming(n) => {
                warmed = *n;
                None
            }
        });
        if let Some(cell) = await_cell {
            let started = std::time::Instant::now();
            let answer = loop {
                match cell.load(std::sync::atomic::Ordering::Acquire) {
                    0 if started.elapsed().as_secs() < 10 => std::thread::sleep(std::time::Duration::from_millis(1)),
                    answer => break answer,
                }
            };
            return Ok(answer == 1);
        }
        if let Some(cell) = start {
            let chain = font_chain.clone();
            let set = (!system).then(rustkit_text::webfonts::current);
            let spawned = std::thread::Builder::new().name("word-shape-probe".into()).spawn(move || {
                if let Some(set) = &set {
                    rustkit_text::webfonts::install_set(set);
                }
                let safe = TextShaper::new()
                    .probe_face(&chain, weight, style, stretch, size, system, WORD_SHAPE_WARMUP_CHARS)
                    .unwrap_or(false);
                cell.store(if safe { 1 } else { 2 }, std::sync::atomic::Ordering::Release);
            });
            if spawned.is_err() {
                // No thread: this face stays whole.
                with_state(&mut |state: &mut WordFace| {
                    *state = WordFace::Unsafe;
                    None
                });
            }
            return Ok(false);
        }
        if let Some(safe) = known {
            return Ok(safe);
        }
        let safe = self.probe_face(font_chain, weight, style, stretch, size, system, warmed)?;
        with_state(&mut |state: &mut WordFace| {
            *state = if safe { WordFace::Safe } else { WordFace::Unsafe };
            None
        });
        Ok(safe)
    }

    /// The probe behind `word_safe`: `word_probe` shaped whole and composed from words and boundary
    /// pairs, compared glyph by glyph.
    #[allow(clippy::too_many_arguments)]
    fn probe_face(
        &self,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
        system: bool,
        warmed: usize,
    ) -> Result<bool, TextError> {
        let probe = word_probe();
        let started = std::time::Instant::now();
        let whole = self.shape_uncached(probe, font_chain, weight, style, stretch, size)?;
        // Glyph by glyph (a character this font lacks takes a fallback face in both alike; what
        // can differ is kerning that is not a pair's).
        let composed: Vec<(u16, u32, GlyphFace)> =
            match self.compose_from_words(probe, font_chain, weight, style, stretch, size)? {
                Some((run, _)) => run
                    .glyphs
                    .iter()
                    .map(|g| (g.glyph_id, g.advance.to_bits(), g.face))
                    .collect(),
                None => Vec::new(),
            };
        let shaped: Vec<(u16, u32, GlyphFace)> =
            whole.glyphs.iter().map(|g| (g.glyph_id, g.advance.to_bits(), g.face)).collect();
        let safe = composed == shaped;
        // RUST_LOG=rustkit_layout=debug: each probe, its cost, where it ran and what it found.
        tracing::debug!(
            family = %font_chain.primary, weight = weight.0, system, warmed,
            thread = std::thread::current().name().unwrap_or("?"),
            ms = started.elapsed().as_secs_f64() * 1000.0, safe, "word shaper probe"
        );
        Ok(safe)
    }

    /// Test-only: `text` shaped whole by the platform shaper, no memo (the reference).
    #[cfg(test)]
    pub(crate) fn shape_whole_for_test(
        &self,
        text: &str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
    ) -> Result<ShapedRun, TextError> {
        self.shape_uncached(text, font_chain, weight, style, stretch, size)
    }

    /// Test-only: `text` composed from words, if it is shaped word by word.
    #[cfg(test)]
    pub(crate) fn shape_by_words_for_test(
        &self,
        text: &str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        size: f32,
    ) -> Option<ShapedRun> {
        self.shape_by_words(text, font_chain, weight, style, FontStretch::Normal, size, false)
            .ok()
            .flatten()
    }

    /// Test-only: `text` composed from words as a layout asks (a system face probed off this
    /// thread), if it is shaped word by word yet.
    #[cfg(test)]
    pub(crate) fn shape_by_words_warm_for_test(
        &self,
        text: &str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        size: f32,
    ) -> Option<ShapedRun> {
        self.shape_by_words(text, font_chain, weight, style, FontStretch::Normal, size, true)
            .ok()
            .flatten()
    }

    /// Test-only: whether this font shapes word by word.
    #[cfg(test)]
    pub(crate) fn word_safe_for_test(
        &self,
        font_chain: &FontFamilyChain,
        size: f32,
    ) -> bool {
        self.word_safe(font_chain, FontWeight(400), FontStyle::Normal, FontStretch::Normal, size, 0, false)
            .unwrap_or(false)
    }

    /// Shape text using Core Text on macOS (uncached; see `shape`).
    #[cfg(target_os = "macos")]
    fn shape_uncached(
        &self,
        text: &str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
    ) -> Result<ShapedRun, TextError> {
        // The face is chosen for the text's first non-space character (R1 HOLD 6292996167, #1738).
        let _probe = rustkit_text::webfonts::ProbeScope::for_text(text);
        #[cfg(test)]
        font_resolve_tests::SHAPES.with(|n| n.set(n.get() + 1));
        #[cfg(test)]
        PLATFORM_CHARS.with(|c| c.set(c.get() + text.chars().count()));

        if text.is_empty() {
            return Ok(ShapedRun {
                text: String::new(),
                glyphs: Vec::new(),
                font_family: font_chain.primary.clone(),
                font_weight: weight,
                font_style: style,
                font_stretch: stretch,
                font_size: size,
                metrics: TextMetrics::with_font_size(size),
                direction: TextDirection::Ltr,
                face: None,
            });
        }

        // Try to find a font from the chain
        let mut ct_font_opt: Option<core_text::font::CTFont> = None;
        let mut used_family = font_chain.primary.clone();

        for family in font_chain.all_families() {
            // Try to create font with traits
            if let Ok(font) =
                Self::create_ct_font_with_traits(family, size, weight.0, style == FontStyle::Italic)
            {
                ct_font_opt = Some(font);
                used_family = family.to_string();
                break;
            }
        }

        // Fallback to system font if nothing found
        let resolved_from_chain = ct_font_opt.is_some();
        let ct_font = ct_font_opt.unwrap_or_else(|| {
            ct_font::new_from_name("Helvetica", size as f64).unwrap_or_else(|_| {
                ct_font::new_from_name(".AppleSystemUIFont", size as f64).unwrap()
            })
        });

        // Name the face the glyph ids below belong to, and keep the font, so
        // paint can draw this run with it instead of resolving the family
        // list a second time (see `FaceIdentity`).
        let italic = style == FontStyle::Italic;
        let web_face = if resolved_from_chain {
            rustkit_text::webfonts::face_id(&used_family, weight.0, italic)
        } else {
            0
        };
        let (face_id, postscript_name) =
            rustkit_text::macos::intern_face(&ct_font, size, web_face, weight.0, italic);
        let face = FaceIdentity {
            id: face_id,
            postscript_name,
            face_index: 0,
        };

        // Convert text to UTF-16 for Core Text
        let utf16_chars: Vec<u16> = text.encode_utf16().collect();
        let char_count = utf16_chars.len();

        // Get glyph IDs
        let mut glyph_ids: Vec<u16> = vec![0; char_count];

        unsafe {
            extern "C" {
                fn CTFontGetGlyphsForCharacters(
                    font: core_text::font::CTFontRef,
                    characters: *const u16,
                    glyphs: *mut u16,
                    count: isize,
                ) -> bool;

                fn CTFontGetAdvancesForGlyphs(
                    font: core_text::font::CTFontRef,
                    orientation: u32,
                    glyphs: *const u16,
                    advances: *mut CGSize,
                    count: isize,
                ) -> f64;
            }

            let _success = CTFontGetGlyphsForCharacters(
                ct_font.as_concrete_TypeRef(),
                utf16_chars.as_ptr(),
                glyph_ids.as_mut_ptr(),
                char_count as isize,
            );

            // Get advances for each glyph
            let mut glyph_advances: Vec<CGSize> = vec![CGSize::new(0.0, 0.0); char_count];
            let _total_advance = CTFontGetAdvancesForGlyphs(
                ct_font.as_concrete_TypeRef(),
                0, // kCTFontOrientationHorizontal
                glyph_ids.as_ptr(),
                glyph_advances.as_mut_ptr(),
                char_count as isize,
            );

            // Pair kerning, which CTFontGetAdvancesForGlyphs leaves out.
            let kern = Self::kerning_deltas(&ct_font, text, &glyph_advances, size);

            // Build positioned glyphs
            let text_chars: Vec<char> = text.chars().collect();
            let mut glyphs = Vec::with_capacity(text_chars.len());
            let mut x_offset: f32 = 0.0;

            // Handle surrogate pairs - UTF-16 index to char index mapping
            let mut char_idx = 0;
            let mut utf16_idx = 0;

            // The union of the extents (ascent, descent, leading) of the
            // fallback faces this run actually used.
            let mut used_fallback_extents: Option<(f32, f32, f32)> = None;

            // EM1: characters still to fold into the emoji sequence glyph
            // the previous head started (Chrome shapes a ZWJ family, a
            // skin-toned emoji, a flag, a keycap as ONE cluster with one
            // advance). They are recorded `Ignorable`: no advance, nothing
            // drawn of their own; paint draws the sequence at the head.
            let mut fold_left = 0usize;
            let primary_emoji_advance = rustkit_text::macos::apple_emoji_advance(&ct_font);

            while utf16_idx < char_count && char_idx < text_chars.len() {
                let c = text_chars[char_idx];
                if fold_left > 0 {
                    fold_left -= 1;
                    glyphs.push(PositionedGlyph {
                        glyph_id: glyph_ids[utf16_idx],
                        x: x_offset,
                        y: 0.0,
                        advance: 0.0,
                        character: c,
                        cluster: char_idx as u32,
                        face: GlyphFace::Ignorable,
                    });
                    utf16_idx += c.len_utf16();
                    char_idx += 1;
                    continue;
                }
                let advance = glyph_advances[utf16_idx].width as f32;

                // A character the chosen face has no glyph for is shaped by
                // the SAME fallback face paint will draw it with (rustkit-text
                // `fallback_face_for`): its real advance, and its face's
                // extents folded into the run's — Blink unites every used
                // fallback face into the line box under `line-height: normal`
                // (NGInlineBoxState::AccumulateUsedFonts). Before: the
                // primary face's .notdef advance and extents, so "☕ coffee"
                // drew the emoji over the "c" and the line stayed 18px
                // (Chrome 26). Glyph 0 is .notdef and CARRIES an advance —
                // 15.69px on SF at 16px — so the miss is the id, never a
                // zero advance.
                let notdef_advance = if advance == 0.0 { size * 0.5 } else { advance };
                let primary_has_glyph = glyph_ids[utf16_idx] != 0;
                let primary_advance = advance + kern.get(utf16_idx).copied().unwrap_or(0.0);
                // THE face decision (rustkit_text::macos::select_face), made
                // here and recorded on the glyph: paint reads it from the
                // display list and never decides again. The next character
                // takes part: U+FE0F asks for the emoji face even when this
                // face has the glyph (`©️`), U+FE0E for a text face.
                let next = text_chars.get(char_idx + 1).copied();
                let face = if c.is_whitespace() || c.is_control() {
                    GlyphFace::Primary
                } else {
                    rustkit_text::macos::select_face(
                        &ct_font,
                        c,
                        rustkit_text::Variation::after(next),
                        primary_has_glyph,
                    )
                };
                // The head of an emoji sequence its emoji face forms as one
                // glyph takes the rest of its grapheme cluster with it.
                // So does the head of a run whose own face is an Apple
                // emoji face (`font-family: "Apple Color Emoji"`).
                let primary_emoji_head =
                    face == GlyphFace::Primary && primary_has_glyph && primary_emoji_advance.is_some();
                if face == (GlyphFace::Fallback { emoji: true }) || primary_emoji_head {
                    let n = rustkit_text::macos::emoji_cluster_len(&text_chars[char_idx..]);
                    if n > 1 {
                        let cluster: String = text_chars[char_idx..char_idx + n].iter().collect();
                        let formed = if primary_emoji_head {
                            rustkit_text::macos::emoji_cluster_glyph(&ct_font, &cluster)
                        } else {
                            rustkit_text::macos::fallback_face_for_presentation(&ct_font, c, true)
                                .and_then(|(face, _)| rustkit_text::macos::emoji_cluster_glyph(&face, &cluster))
                        };
                        if let Some((_, covered)) = formed {
                            fold_left = covered - 1;
                        }
                    }
                }
                let final_advance = match face {
                    // A primary Apple emoji face advances as it does when
                    // reached by fallback (#1072 R1 nit 4).
                    GlyphFace::Primary if primary_has_glyph => {
                        primary_emoji_advance.unwrap_or(primary_advance)
                    }
                    GlyphFace::Primary => notdef_advance,
                    // Variation selectors / joiners are zero-width
                    // wherever they land (they modify a neighbour).
                    GlyphFace::Ignorable => 0.0,
                    GlyphFace::Fallback { emoji } => {
                        match Self::fallback_glyph_advance(c, emoji, &ct_font) {
                            Some((adv, asc, desc, lead)) => {
                                used_fallback_extents = Some(match used_fallback_extents {
                                    Some((a, d, l)) => (a.max(asc), d.max(desc), l.max(lead)),
                                    None => (asc, desc, lead),
                                });
                                adv
                            }
                            None => notdef_advance, // tofu
                        }
                    }
                };

                glyphs.push(PositionedGlyph {
                    glyph_id: glyph_ids[utf16_idx],
                    x: x_offset,
                    y: 0.0,
                    advance: final_advance,
                    character: c,
                    cluster: char_idx as u32,
                    face,
                });

                x_offset += final_advance;

                // Advance UTF-16 index (handle surrogate pairs)
                utf16_idx += c.len_utf16();
                char_idx += 1;
            }

            // Get font metrics from Core Text — united with the fallback
            // faces this run used (see `final_advance` above).
            // Blink's ascent: Times, Helvetica and Courier carry its macOS
            // adjustment (see `blink_ascent`).
            let mut ascent = rustkit_text::macos::blink_ascent(&ct_font);
            let mut descent = ct_font.descent() as f32;
            let mut leading = ct_font.leading() as f32;
            if let Some(fallback) = used_fallback_extents {
                // Blink's union, shared with the other platform shapers: each face its own
                // half-leading, the run then no gap (see `unite_fallback_extents`).
                (ascent, descent, leading) =
                    unite_fallback_extents((ascent, descent, leading), fallback);
            }
            let underline_position = ct_font.underline_position() as f32;
            let underline_thickness = ct_font.underline_thickness() as f32;

            // Calculate strikethrough position (approximately middle of x-height)
            let x_height = ct_font.x_height() as f32;
            let strikethrough_offset = x_height * 0.5;

            let metrics = TextMetrics {
                width: x_offset,
                height: ascent + descent + leading,
                ascent,
                descent,
                leading,
                underline_offset: underline_position,
                underline_thickness,
                strikethrough_offset,
                strikethrough_thickness: underline_thickness,
                overline_offset: -ascent,
            };

            Ok(ShapedRun {
                text: text.to_string(),
                glyphs,
                font_family: used_family,
                font_weight: weight,
                font_style: style,
                font_stretch: stretch,
                font_size: size,
                metrics,
                direction: TextDirection::Ltr,
                face: Some(face),
            })
        }
    }

    /// Per-character pair kerning for `text` in the first face of `font_chain` that resolves
    /// (as `shape` picks it): the `kerning_deltas` page text is shaped with, summed over each
    /// character's UTF-16 units. Text controls add it to their per-character raster advances
    /// (INPUT-PAIR-KERNING): Chrome kerns an input's value as it kerns page text.
    #[cfg(target_os = "macos")]
    pub fn pair_kerning(&self, text: &str, font_chain: &FontFamilyChain, weight: FontWeight, size: f32) -> Vec<f32> {
        extern "C" {
            fn CTFontGetGlyphsForCharacters(
                font: core_text::font::CTFontRef,
                characters: *const u16,
                glyphs: *mut u16,
                count: isize,
            ) -> bool;
            fn CTFontGetAdvancesForGlyphs(
                font: core_text::font::CTFontRef,
                orientation: u32,
                glyphs: *const u16,
                advances: *mut CGSize,
                count: isize,
            ) -> f64;
        }
        let chars: Vec<char> = text.chars().collect();
        if chars.len() < 2 || size <= 0.0 {
            return vec![0.0; chars.len()];
        }
        let Some(ct_font) = font_chain
            .all_families()
            .find_map(|family| Self::create_ct_font_with_traits(family, size, weight.0, false).ok())
        else {
            return vec![0.0; chars.len()];
        };
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut glyphs = vec![0u16; units.len()];
        let mut nominal = vec![CGSize::new(0.0, 0.0); units.len()];
        unsafe {
            CTFontGetGlyphsForCharacters(ct_font.as_concrete_TypeRef(), units.as_ptr(), glyphs.as_mut_ptr(), units.len() as isize);
            CTFontGetAdvancesForGlyphs(ct_font.as_concrete_TypeRef(), 0, glyphs.as_ptr(), nominal.as_mut_ptr(), units.len() as isize);
        }
        let deltas = Self::kerning_deltas(&ct_font, text, &nominal, size);
        let mut unit = 0;
        chars
            .iter()
            .enumerate()
            .map(|(i, &c)| {
                let n = c.len_utf16();
                // Only a character the first face draws is kerned, as page
                // text gates it (`GlyphFace::Primary if primary_has_glyph` in
                // `shape`): for one it lacks, the delta is measured against
                // its .notdef and is not kerning (#1750 HOLD: system-ui CJK
                // +0.19 / -0.50 px a character). The same `select_face`
                // decides, so FE0F/FE0E and ignorables match too.
                let primary_has_glyph = glyphs[unit] != 0;
                let primary = primary_has_glyph
                    && (c.is_whitespace()
                        || c.is_control()
                        || rustkit_text::macos::select_face(
                            &ct_font,
                            c,
                            rustkit_text::Variation::after(chars.get(i + 1).copied()),
                            true,
                        ) == rustkit_text::GlyphFace::Primary);
                let d = if primary { deltas[unit..unit + n].iter().sum() } else { 0.0 };
                unit += n;
                d
            })
            .collect()
    }

    /// Per-UTF-16-unit kerning adjustments for `text` in `font`.
    ///
    /// `CTFontGetAdvancesForGlyphs` returns each glyph's nominal advance, so
    /// runs were measured (and, through the advance contract, painted) with
    /// no pair kerning. Chrome kerns. "CSS Specificity Test" at 32px bold is
    /// 303.70px of nominal advances against 300.03px kerned, and every micro
    /// case's h1 drifted right by that much toward its last word.
    ///
    /// A CTLine of the same string in the same font, with ligatures off so
    /// glyphs stay one per unit, gives each unit's pen position. The delta
    /// for unit i is `pos(next unit) − pos(i) − nominal advance(i)`. A delta
    /// larger than a fifth of the size is not kerning (Core Text shaped that
    /// unit in another face), so it is dropped.
    #[cfg(target_os = "macos")]
    fn kerning_deltas(
        font: &core_text::font::CTFont,
        text: &str,
        nominal: &[CGSize],
        size: f32,
    ) -> Vec<f32> {
        use core_foundation::attributed_string::CFMutableAttributedString;
        use core_foundation::base::{CFRange, TCFType};
        use core_foundation::number::CFNumber;
        use core_foundation::string::CFString;
        use core_text::line::CTLine;
        use core_text::string_attributes::{kCTFontAttributeName, kCTLigatureAttributeName};

        let n = nominal.len();
        let mut deltas = vec![0.0f32; n];
        if n < 2 {
            return deltas;
        }
        let cf_text = CFString::new(text);
        let mut astr = CFMutableAttributedString::new();
        astr.replace_str(&cf_text, CFRange::init(0, 0));
        let len = astr.char_len();
        if len as usize != n {
            return deltas;
        }
        let range = CFRange::init(0, len);
        unsafe {
            astr.set_attribute(range, kCTFontAttributeName, font);
            astr.set_attribute(range, kCTLigatureAttributeName, &CFNumber::from(0i32));
        }
        let line = CTLine::new_with_attributed_string(astr.as_concrete_TypeRef());

        let mut pos: Vec<Option<f64>> = vec![None; n];
        for run in line.glyph_runs().iter() {
            let positions = run.positions();
            let indices = run.string_indices();
            for (p, &i) in positions.iter().zip(indices.iter()) {
                if let Some(slot) = pos.get_mut(i as usize) {
                    if slot.is_none() {
                        *slot = Some(p.x);
                    }
                }
            }
        }

        let limit = size * 0.2;
        let mut i = 0;
        while i < n {
            let Some(here) = pos[i] else {
                i += 1;
                continue;
            };
            let next = (i + 1..n).find(|&j| pos[j].is_some());
            if let Some(j) = next {
                let d = (pos[j].unwrap() - here - nominal[i].width) as f32;
                if d.abs() <= limit {
                    deltas[i] = d;
                }
                i = j;
            } else {
                break;
            }
        }
        deltas
    }

    /// Advance and face extents for a character measured in a fallback face
    /// (`GlyphFace::Fallback { emoji }`, from `select_face`), from the face
    /// rustkit-text's `fallback_face_for_presentation` gives: the one paint
    /// draws the character from, by the same record. Returns `(advance,
    /// ascent, descent, leading)`.
    #[cfg(target_os = "macos")]
    fn fallback_glyph_advance(
        c: char,
        emoji: bool,
        primary: &core_text::font::CTFont,
    ) -> Option<(f32, f32, f32, f32)> {
        let (font, glyph) = rustkit_text::macos::fallback_face_for_presentation(primary, c, emoji)?;
        Some((
            rustkit_text::macos::glyph_advance(&font, glyph),
            rustkit_text::macos::blink_ascent(&font),
            font.descent() as f32,
            font.leading() as f32,
        ))
    }

    /// Create a Core Text font with specific traits, memoized.
    ///
    /// Every `shape` and `get_metrics` call resolves its font here, once per
    /// family in the chain until one hits. Resolution is Core Text
    /// descriptor matching plus up to eight name guesses for a family that
    /// doesn't exist, and nothing cached it: a text-heavy page (wikipedia,
    /// facebook) spent 6-10s per relayout re-resolving the same handful of
    /// fonts. The answer depends only on the arguments and on which
    /// `@font-face` set is installed, so results (misses too) are kept per
    /// thread and dropped whenever the installed set changes.
    #[cfg(target_os = "macos")]
    fn create_ct_font_with_traits(
        family: &str,
        size: f32,
        weight: u16,
        italic: bool,
    ) -> Result<core_text::font::CTFont, TextError> {
        use std::cell::RefCell;

        type Key = (String, u32, u16, bool, char);
        struct Resolved {
            generation: u64,
            fonts: HashMap<Key, Option<core_text::font::CTFont>>,
        }
        // Bounds memory on a page with unusually many sizes; refilling is
        // cheap next to resolving on every call.
        const MAX_ENTRIES: usize = 4096;
        thread_local! {
            static RESOLVED: RefCell<Resolved> = RefCell::new(Resolved {
                generation: 0,
                fonts: HashMap::new(),
            });
        }

        let generation = rustkit_text::webfonts::generation();
        let key: Key = (family.to_string(), size.to_bits(), weight, italic, rustkit_text::webfonts::probe_char());
        let cached = RESOLVED.with(|r| {
            let mut r = r.borrow_mut();
            if r.generation != generation {
                r.fonts.clear();
                r.generation = generation;
            }
            r.fonts.get(&key).cloned()
        });
        let font = match cached {
            Some(font) => font,
            None => {
                let font = Self::resolve_ct_font_with_traits(family, size, weight, italic).ok();
                RESOLVED.with(|r| {
                    let mut r = r.borrow_mut();
                    if r.fonts.len() >= MAX_ENTRIES {
                        r.fonts.clear();
                    }
                    r.fonts.insert(key, font.clone());
                });
                font
            }
        };
        font.ok_or_else(|| TextError::FontNotFound(family.to_string()))
    }

    /// Resolve a Core Text font with specific traits (uncached; see
    /// `create_ct_font_with_traits`).
    #[cfg(target_os = "macos")]
    fn resolve_ct_font_with_traits(
        family: &str,
        size: f32,
        weight: u16,
        italic: bool,
    ) -> Result<core_text::font::CTFont, TextError> {
        #[cfg(test)]
        font_resolve_tests::RESOLUTIONS.with(|n| n.set(n.get() + 1));

        // A face the document registered via @font-face outranks every
        // platform lookup — the family may exist nowhere else. The engine
        // installs the current view's faces before each layout.
        if let Some(cg) = rustkit_text::webfonts::lookup(family, weight, italic) {
            return Ok(ct_font::new_from_CGFont(&cg, size as f64));
        }

        // The macOS system font has no by-name trait variants
        // (".AppleSystemUIFont-Bold" does not exist), so bold system-ui text
        // silently shaped with the REGULAR face — every bold heading
        // measured ~6% narrower than Chrome and re-centered off Chrome's x
        // (gradient-no-radius h1: ours 493.5px vs Chrome 529).
        //
        // The UI-font API alone exposes only TWO faces, so the original
        // `weight >= 600` gate merely moved the error: 100..500 all shaped as
        // .SFNS-Regular and 600..900 all as .SFNS-Bold. Chrome/Skia instead
        // apply kCTFontWeightTrait to the descriptor and get the real face.
        // `about`'s .tagline (font-weight:300, 20px) measured 670.0px as
        // Regular and wrapped inside its 672px block; Light is 659.1px and
        // fits on one line, as it does in Chrome.
        if family == ".AppleSystemUIFont" && !italic {
            return Ok(rustkit_text::macos::create_system_font_with_weight(
                size as f64,
                weight,
            ));
        }

        // The family's own face for this weight/style, chosen the way paint
        // (`GlyphRasterizer::with_style`) chooses it — ONE resolver for
        // measure and draw. Until n50 the list below led with the BARE
        // family name, so `named_font("Georgia")` answered first and every
        // `font-weight: 700` run on a named family was measured with the
        // regular face while paint drew Georgia-Bold at those advances:
        // article-typography's h1 read 443px of overlapping bold ink where
        // Chrome has 508 (every bold heading on every page using a named
        // family; italic went the same way through `-Italic`).
        if let Some(font) = rustkit_text::macos::family_face(family, size as f64, weight, italic) {
            return Ok(font);
        }

        // Name guesses for PostScript-name inputs the family lookup cannot
        // see ("HelveticaNeue-Light"): styled variants BEFORE the bare name.
        let mut variants_to_try = Vec::new();

        if weight >= 700 {
            variants_to_try.push(format!("{}-Bold", family));
            variants_to_try.push(format!("{}Bold", family));
            if italic {
                variants_to_try.push(format!("{}-BoldItalic", family));
                variants_to_try.push(format!("{}-BoldOblique", family));
            }
        }

        if italic {
            variants_to_try.push(format!("{}-Italic", family));
            variants_to_try.push(format!("{}-Oblique", family));
            variants_to_try.push(format!("{}Italic", family));
        }
        variants_to_try.push(family.to_string());

        // `CTFontCreateWithName` never fails: an uninstalled name comes back
        // as a substitute (Helvetica), so trusting `Ok` here stopped the
        // chain walk at the first MISSING family and MEASURED the substitute
        // while paint (which already walked, via `named_font`) drew the next
        // real family. Same accept/reject as paint: the face must be the
        // one asked for, or this family is a miss and the caller walks on.
        for variant in &variants_to_try {
            if let Some(font) = rustkit_text::macos::named_font(variant, size as f64) {
                return Ok(font);
            }
        }

        Err(TextError::FontNotFound(family.to_string()))
    }

    /// Simplified shaping fallback for non-Windows, non-macOS platforms
    /// (uncached; see `shape`).
    #[cfg(all(not(windows), not(target_os = "macos")))]
    fn shape_uncached(
        &self,
        text: &str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
    ) -> Result<ShapedRun, TextError> {
        // Simplified shaping for other platforms
        let avg_char_width = size * 0.5;
        let mut glyphs = Vec::with_capacity(text.len());
        let mut x_offset: f32 = 0.0;

        for (i, c) in text.chars().enumerate() {
            let advance = if c.is_ascii() {
                avg_char_width
            } else {
                size // CJK characters are typically wider
            };

            glyphs.push(PositionedGlyph {
                glyph_id: c as u16,
                x: x_offset,
                y: 0.0,
                advance,
                character: c,
                cluster: i as u32,
                face: GlyphFace::Primary,
            });

            x_offset += advance;
        }

        let metrics = TextMetrics {
            width: x_offset,
            ..TextMetrics::with_font_size(size)
        };

        Ok(ShapedRun {
            text: text.to_string(),
            glyphs,
            font_family: font_chain.primary.clone(),
            font_weight: weight,
            font_style: style,
            font_stretch: stretch,
            font_size: size,
            metrics,
            direction: TextDirection::Ltr,
            face: None,
        })
    }

    /// Measure text without full shaping (faster for layout).
    pub fn measure(
        &self,
        text: &str,
        font_family: &str,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
    ) -> Result<TextMetrics, TextError> {
        let chain = FontFamilyChain::from_css_value(font_family);
        let run = self.shape_shared(text, &chain, weight, style, stretch, size)?;
        Ok(run.metrics.clone())
    }

    /// Shape text with bidirectional text support.
    ///
    /// This function analyzes the text for bidirectional content (mixed LTR/RTL)
    /// using the Unicode Bidirectional Algorithm (UAX #9) and produces separate
    /// shaped runs for each directional segment in visual order.
    ///
    /// # Arguments
    /// * `text` - The text to shape
    /// * `font_chain` - Font family chain with fallbacks
    /// * `weight` - Font weight
    /// * `style` - Font style (normal, italic, oblique)
    /// * `stretch` - Font stretch
    /// * `size` - Font size in pixels
    /// * `base_direction` - Base paragraph direction (from CSS `direction` property)
    ///
    /// # Returns
    /// A vector of `ShapedRun`s in visual (display) order, each with its own direction.
    /// For pure LTR or RTL text, this returns a single run.
    pub fn shape_with_bidi(
        &self,
        text: &str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
        base_direction: Option<TextDirection>,
    ) -> Result<Vec<ShapedRun>, TextError> {
        if text.is_empty() {
            return Ok(vec![]);
        }

        // Convert to bidi direction for analysis
        let bidi_base = base_direction.map(|d| d.to_bidi());

        // Analyze bidirectional text
        let bidi_info = BidiInfo::with_base_direction(text, bidi_base);

        // Fast path: pure LTR or RTL text with single run
        let visual_runs = bidi_info.visual_runs();
        if visual_runs.len() == 1 && bidi_info.is_pure_ltr() {
            // Simple case: just shape the whole text as LTR
            let mut run = self.shape(text, font_chain, weight, style, stretch, size)?;
            run.direction = TextDirection::Ltr;
            return Ok(vec![run]);
        }

        // Handle mixed-direction text
        let mut shaped_runs = Vec::with_capacity(visual_runs.len());

        for bidi_run in visual_runs {
            let run_text = bidi_run.text(text);
            if run_text.is_empty() {
                continue;
            }

            // Shape this run
            let mut shaped = self.shape(run_text, font_chain, weight, style, stretch, size)?;
            shaped.direction = TextDirection::from_bidi(bidi_run.direction);

            // For RTL runs, we may need to reverse the glyph order
            // (depending on whether the underlying shaper already did this)
            // Note: Core Text and DirectWrite handle RTL internally,
            // so we typically don't need to reverse here.

            shaped_runs.push(shaped);
        }

        Ok(shaped_runs)
    }

    /// Shape text with bidirectional support using CSS direction property.
    ///
    /// Convenience wrapper around `shape_with_bidi` that takes a CSS direction value.
    pub fn shape_with_css_direction(
        &self,
        text: &str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
        css_direction: CssDirection,
    ) -> Result<Vec<ShapedRun>, TextError> {
        self.shape_with_bidi(
            text,
            font_chain,
            weight,
            style,
            stretch,
            size,
            Some(TextDirection::from_css(css_direction)),
        )
    }

    /// Slack for "does this text fit on the line", in CSS px.
    ///
    /// A shrink-to-fit box is sized from the text's max-content width, and
    /// that width comes back to the line breaker after a trip through
    /// `(width + padding) - padding` and the flex/grid sizing arithmetic in
    /// f32, where it can land a bit below the value the shaper measured. An
    /// exact `<=` then wraps text that was measured to fit its own box:
    /// gradient-no-radius's "to right Pink-Blue" label broke at the hyphen
    /// with the box 129.068 wide and the text 129.068 wide. Chrome never
    /// sees this because LayoutUnit quantises every length to 1/64 px, so
    /// that is the slack used here.
    const FIT_EPSILON: f32 = 1.0 / 64.0;

    /// Wrap text into lines that fit within the specified width.
    ///
    /// This function shapes text and breaks it into multiple lines based on:
    /// - Available width
    /// - CSS word-break property
    /// - UAX #14 line breaking rules
    ///
    /// # Arguments
    /// * `text` - The text to wrap
    /// * `font_chain` - Font family chain with fallbacks
    /// * `weight` - Font weight
    /// * `style` - Font style
    /// * `stretch` - Font stretch
    /// * `size` - Font size in pixels
    /// * `max_width` - Maximum line width in pixels
    /// * `word_break` - CSS word-break property value
    /// * `overflow_wrap` - CSS overflow-wrap value (`line-break: anywhere`
    ///   also arrives here; see `rustkit_css::OverflowWrap`)
    ///
    /// # Returns
    /// A vector of `WrappedLine` structs, each containing shaped runs for one line.
    #[allow(clippy::too_many_arguments)]
    pub fn wrap_text(
        &self,
        text: &str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
        max_width: f32,
        word_break: CssWordBreak,
        overflow_wrap: CssOverflowWrap,
    ) -> Result<Vec<WrappedLine>, TextError> {
        self.wrap_text_with_first_line(
            text,
            font_chain,
            weight,
            style,
            stretch,
            size,
            max_width,
            max_width,
            word_break,
            overflow_wrap,
        )
    }

    /// Wrap text where the FIRST line has a different available width than
    /// the rest — the inline-formatting-context case: a run starting
    /// mid-line fills the remaining space of the current line box, then
    /// continues at the containing block's full width.
    ///
    /// If nothing fits on a narrower first line, the first line comes back
    /// EMPTY (the run starts on the next line box) instead of overflowing at
    /// the tail of a partially-filled line — css-text-3 §5.2 overflow only
    /// applies when a whole line box cannot take the word.
    #[allow(clippy::too_many_arguments)]
    pub fn wrap_text_with_first_line(
        &self,
        text: &str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
        first_line_max_width: f32,
        max_width: f32,
        word_break: CssWordBreak,
        overflow_wrap: CssOverflowWrap,
    ) -> Result<Vec<WrappedLine>, TextError> {
        // Legacy proxy: a narrower first line IS the mid-line signal here.
        self.wrap_text_lines(
            text,
            font_chain,
            weight,
            style,
            stretch,
            size,
            first_line_max_width,
            max_width,
            word_break,
            overflow_wrap,
            first_line_max_width < max_width,
            WhiteSpace::Normal,
        )
    }

    /// `wrap_text` for a run whose `white-space` is known. The wrapper's
    /// legacy entries assume collapsible white space: a space at a soft
    /// break is DROPPED so the next line starts on ink. Under
    /// `white-space: break-spaces` (css-text-3 §4.1.1) preserved spaces are
    /// content — they take up space, never hang, and a break before one
    /// leaves it at the START of the next line. Dropping it re-flowed every
    /// later line (WPT line-break-anywhere-005: `X XX` / ` XX ` / `X XX` /
    /// ` X` came out `X XX` / `XX X` / `XX X`).
    #[allow(clippy::too_many_arguments)]
    pub fn wrap_text_white_space(
        &self,
        text: &str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
        max_width: f32,
        word_break: CssWordBreak,
        overflow_wrap: CssOverflowWrap,
        white_space: WhiteSpace,
    ) -> Result<Vec<WrappedLine>, TextError> {
        self.wrap_text_lines(
            text,
            font_chain,
            weight,
            style,
            stretch,
            size,
            max_width,
            max_width,
            word_break,
            overflow_wrap,
            false,
            white_space,
        )
    }

    /// `wrap_text_mid_line` with the run's `white-space` (see
    /// `wrap_text_white_space`).
    #[allow(clippy::too_many_arguments)]
    pub fn wrap_text_mid_line_white_space(
        &self,
        text: &str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
        first_line_max_width: f32,
        max_width: f32,
        word_break: CssWordBreak,
        overflow_wrap: CssOverflowWrap,
        white_space: WhiteSpace,
    ) -> Result<Vec<WrappedLine>, TextError> {
        self.wrap_text_lines(
            text,
            font_chain,
            weight,
            style,
            stretch,
            size,
            first_line_max_width,
            max_width,
            word_break,
            overflow_wrap,
            true,
            white_space,
        )
    }

    /// `wrap_text_with_first_line` for a run that is KNOWN to start mid-line.
    ///
    /// The legacy entry infers "starts mid-line" from `first < max`, which is
    /// blind when the container is zero-wide: `first == max == 0`, so a run
    /// that cannot fit the remainder of a line it is not alone on used to
    /// glue its first grapheme onto that line (`xyz` + `d` on WPT
    /// break-boundary-2-chars-001) instead of starting on the next line box.
    /// Callers that know the cursor is past the line start say so explicitly.
    #[allow(clippy::too_many_arguments)]
    pub fn wrap_text_mid_line(
        &self,
        text: &str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
        first_line_max_width: f32,
        max_width: f32,
        word_break: CssWordBreak,
        overflow_wrap: CssOverflowWrap,
    ) -> Result<Vec<WrappedLine>, TextError> {
        self.wrap_text_lines(
            text,
            font_chain,
            weight,
            style,
            stretch,
            size,
            first_line_max_width,
            max_width,
            word_break,
            overflow_wrap,
            true,
            WhiteSpace::Normal,
        )
    }

    /// `wrap_text_lines_uncached`, kept between layout passes (PASS-MEMO, TEXT-RELAYOUT): the
    /// wrap is a function of these arguments, the shaper's letter/word-spacing and the web-font
    /// generation, so text a relayout did not change is not shaped again. The key is compared in
    /// full; a failed wrap is not kept.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn wrap_text_lines(
        &self,
        text: &str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
        first_line_max_width: f32,
        max_width: f32,
        word_break: CssWordBreak,
        overflow_wrap: CssOverflowWrap,
        starts_mid_line: bool,
        white_space: WhiteSpace,
    ) -> Result<Vec<WrappedLine>, TextError> {
        if text.is_empty() || !pass_memo_on() {
            return self.wrap_text_lines_uncached(text, font_chain, weight, style, stretch, size,
                first_line_max_width, max_width, word_break, overflow_wrap, starts_mid_line, white_space);
        }
        use std::hash::{Hash, Hasher};
        let generation = rustkit_text::webfonts::generation();
        let (letter_spacing, word_spacing) = (self.spacing.0.to_bits(), self.spacing.1.to_bits());
        let mut h = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut h);
        font_chain.primary.hash(&mut h);
        font_chain.fallbacks.hash(&mut h);
        weight.0.hash(&mut h);
        std::mem::discriminant(&style).hash(&mut h);
        std::mem::discriminant(&stretch).hash(&mut h);
        size.to_bits().hash(&mut h);
        first_line_max_width.to_bits().hash(&mut h);
        max_width.to_bits().hash(&mut h);
        std::mem::discriminant(&word_break).hash(&mut h);
        std::mem::discriminant(&overflow_wrap).hash(&mut h);
        starts_mid_line.hash(&mut h);
        std::mem::discriminant(&white_space).hash(&mut h);
        letter_spacing.hash(&mut h);
        word_spacing.hash(&mut h);
        generation.hash(&mut h);
        let hash = h.finish();
        let matches = |k: &PassWrapKey| {
            k.text == text
                && k.primary == font_chain.primary
                && k.fallbacks == font_chain.fallbacks
                && k.weight == weight.0
                && k.style == style
                && k.stretch == stretch
                && k.size == size.to_bits()
                && k.first_line_max_width == first_line_max_width.to_bits()
                && k.max_width == max_width.to_bits()
                && k.word_break == word_break
                && k.overflow_wrap == overflow_wrap
                && k.starts_mid_line == starts_mid_line
                && k.white_space == white_space
                && k.letter_spacing == letter_spacing
                && k.word_spacing == word_spacing
                && k.generation == generation
        };
        if let Some(lines) = PASS_WRAP_MEMO.with(|m| m.borrow_mut().get(hash, matches)) {
            if pass_memo_mode() == PassMemoMode::Verify {
                match self.wrap_text_lines_uncached(text, font_chain, weight, style, stretch,
                    size, first_line_max_width, max_width, word_break, overflow_wrap,
                    starts_mid_line, white_space)
                {
                    Ok(fresh) => verify_pass_memo_hit("wrap", text, &lines, &fresh),
                    // A mismatch like any other: the memo answered where the wrap fails.
                    Err(e) => panic!(
                        "PASS-MEMO verify: the wrap memo answered {text:?} but the uncached wrap \
                         failed: {e}"
                    ),
                }
            }
            return Ok(lines);
        }
        let lines = self.wrap_text_lines_uncached(text, font_chain, weight, style, stretch, size,
            first_line_max_width, max_width, word_break, overflow_wrap, starts_mid_line, white_space)?;
        // A wrap whose fonts changed under it is not kept under the generation it started with.
        if rustkit_text::webfonts::generation() == generation {
            let bytes = wrapped_lines_bytes(text, &lines);
            let key = PassWrapKey {
                text: text.to_owned(),
                primary: font_chain.primary.clone(),
                fallbacks: font_chain.fallbacks.clone(),
                weight: weight.0,
                style,
                stretch,
                size: size.to_bits(),
                first_line_max_width: first_line_max_width.to_bits(),
                max_width: max_width.to_bits(),
                word_break,
                overflow_wrap,
                starts_mid_line,
                white_space,
                letter_spacing,
                word_spacing,
                generation,
            };
            if pass_memo_room(bytes) {
                PASS_WRAP_MEMO.with(|m| m.borrow_mut().insert(hash, key, lines.clone(), bytes));
            }
        }
        Ok(lines)
    }

    #[allow(clippy::too_many_arguments)]
    fn wrap_text_lines_uncached(
        &self,
        text: &str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
        first_line_max_width: f32,
        max_width: f32,
        word_break: CssWordBreak,
        overflow_wrap: CssOverflowWrap,
        starts_mid_line: bool,
        white_space: WhiteSpace,
    ) -> Result<Vec<WrappedLine>, TextError> {
        if text.is_empty() {
            return Ok(vec![]);
        }
        // Only break-spaces keeps a space that lands at a soft break: under
        // pre-wrap the trailing spaces HANG off the previous line (§4.1.3),
        // which dropping them from the next line already approximates.
        let preserve_spaces = matches!(white_space, WhiteSpace::BreakSpaces);

        // Convert CSS word-break to our line breaking enum
        let lb_word_break = match word_break {
            CssWordBreak::Normal => LineBreakWordBreak::Normal,
            CssWordBreak::BreakAll => LineBreakWordBreak::BreakAll,
            CssWordBreak::KeepAll => LineBreakWordBreak::KeepAll,
            CssWordBreak::BreakWord => LineBreakWordBreak::BreakWord,
        };
        // Was hardcoded to Normal: the breaker's break-word/anywhere arms
        // could never be reached from CSS.
        let lb_overflow_wrap = match overflow_wrap {
            CssOverflowWrap::Normal => OverflowWrap::Normal,
            CssOverflowWrap::BreakWord => OverflowWrap::BreakWord,
            CssOverflowWrap::Anywhere => OverflowWrap::Anywhere,
        };

        let breaker = LineBreaker::new(lb_word_break, lb_overflow_wrap);
        let mut lines = Vec::new();

        // First, handle mandatory line breaks
        for segment in rustkit_text::line_break::break_into_lines(text) {
            let segment_text = segment.text_without_break();
            if segment_text.is_empty() {
                // Empty line (just a line break)
                lines.push(WrappedLine {
                    runs: vec![],
                    width: 0.0,
                    start_offset: segment.start,
                    end_offset: segment.end,
                });
                continue;
            }

            // The narrower first-line width applies only to the very first
            // rendered line of the whole run.
            let seg_first_max = if lines.is_empty() {
                first_line_max_width
            } else {
                max_width
            };

            // Now wrap this segment within max_width
            let segment_lines = self.wrap_segment(
                segment_text,
                font_chain,
                weight,
                style,
                stretch,
                size,
                seg_first_max,
                max_width,
                &breaker,
                segment.start,
                starts_mid_line && lines.is_empty(),
                preserve_spaces,
            )?;

            lines.extend(segment_lines);
        }

        // Handle case where text has no mandatory breaks
        if lines.is_empty() && !text.is_empty() {
            lines = self.wrap_segment(
                text,
                font_chain,
                weight,
                style,
                stretch,
                size,
                first_line_max_width,
                max_width,
                &breaker,
                0,
                starts_mid_line,
                preserve_spaces,
            )?;
        }

        Ok(lines)
    }

    /// Internal helper to wrap a single segment (no mandatory breaks).
    /// `starts_mid_line`: the segment's first line begins at an inline
    /// cursor past the line start, so "nothing fits" means "start on the
    /// next line box", never "overflow the partially-filled line".
    #[allow(clippy::too_many_arguments)]
    fn wrap_segment(
        &self,
        text: &str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
        first_line_max_width: f32,
        max_width: f32,
        breaker: &LineBreaker,
        base_offset: usize,
        starts_mid_line: bool,
        preserve_spaces: bool,
    ) -> Result<Vec<WrappedLine>, TextError> {
        if text.is_empty() {
            return Ok(vec![]);
        }

        let mut lines = Vec::new();
        // Short strings already fit cheaply through the shape memo. Long paragraphs often
        // repeat at identical widths in successive intrinsic and final layout passes.
        let cacheable = (512..WRAP_MEMO_BYTES).contains(&text.len());
        #[cfg(test)]
        let cacheable = cacheable && !WRAP_WINDOW_OFF.with(|off| off.get());
        let key = cacheable.then(|| WrapKey {
            shape: shaped_key(text, font_chain, weight, style, stretch, size),
            first_width: first_line_max_width.to_bits(),
            width: max_width.to_bits(),
            word_break: breaker.word_break as u8,
            overflow_wrap: breaker.overflow_wrap as u8,
            starts_mid_line,
            preserve_spaces,
            letter_spacing: self.spacing.0.to_bits(),
            word_spacing: self.spacing.1.to_bits(),
        });
        if let Some(key) = &key {
            let spans = WRAP_MEMO.with(|memo| {
                let mut memo = memo.borrow_mut();
                memo.sync_generation(rustkit_text::webfonts::generation());
                memo.get(key)
            });
            if let Some(spans) = spans {
                lines.reserve_exact(spans.len());
                for span in spans.iter() {
                    let runs = if span.start == span.end {
                        Vec::new() // Empty first line when the run begins mid-line.
                    } else {
                        vec![self.shape(&text[span.start..span.end], font_chain, weight,
                            style, stretch, size)?]
                    };
                    lines.push(WrappedLine {
                        runs, width: span.width,
                        start_offset: base_offset + span.start,
                        end_offset: base_offset + span.end,
                    });
                }
                return Ok(lines);
            }
        }
        let mut line_start = 0;
        // Collapsible white space at a break point is consumed by the
        // break; a PRESERVED space (break-spaces) is content on the next
        // line and stays.
        let skip_break_spaces = |line_start: &mut usize| {
            if preserve_spaces {
                return;
            }
            while *line_start < text.len() && text[*line_start..].starts_with(is_collapsible_space)
            {
                *line_start += text[*line_start..]
                    .chars()
                    .next()
                    .map(|c| c.len_utf8())
                    .unwrap_or(1);
            }
        };

        while line_start < text.len() {
            // The first rendered line may have a narrower budget (a run
            // starting mid-line fills the current line box's remainder).
            let cur_max = if lines.is_empty() {
                first_line_max_width
            } else {
                max_width
            };

            // Shape the remaining text to find where we need to break: a window of it that is
            // sure to overflow the line (WRAP-WINDOW), or all of it when it is shorter.
            let remaining = &text[line_start..];
            let (window, shaped) = self.overflowing_window(remaining, font_chain, weight, style, stretch, size, cur_max)?;

            if window.len() == remaining.len() && self.fit_width(&shaped) <= cur_max + Self::FIT_EPSILON {
                // Entire remaining text fits on one line
                let width = shaped.metrics.width;
                lines.push(WrappedLine {
                    runs: vec![shaped],
                    width,
                    start_offset: base_offset + line_start,
                    end_offset: base_offset + text.len(),
                });
                break;
            }

            // Need to find a break point. Within the window: a break past it cannot fit, since
            // the window alone overflows the line.
            let break_offset = self.find_line_break(
                window,
                font_chain,
                weight,
                style,
                stretch,
                size,
                cur_max,
                breaker,
                !preserve_spaces,
                window.len() < remaining.len(),
            )?;

            if break_offset == 0 {
                // Nothing fits on a first line that begins MID-LINE: start
                // the run on the next (full-width) line box instead of
                // overflowing a partially-filled line. `starts_mid_line`, not
                // `first < max`: at container width 0 both budgets are 0 and
                // the proxy went blind (WPT break-boundary-2-chars-001).
                if lines.is_empty() && starts_mid_line {
                    lines.push(WrappedLine {
                        runs: vec![],
                        width: 0.0,
                        start_offset: base_offset + line_start,
                        end_offset: base_offset + line_start,
                    });
                    continue;
                }
                // No break opportunity fits within max_width.
                let may_break_mid_word = breaker.allows_emergency_breaks()
                    || matches!(
                        breaker.word_break,
                        LineBreakWordBreak::BreakAll | LineBreakWordBreak::BreakWord
                    );
                let line_end = if may_break_mid_word {
                    // overflow-wrap: anywhere/break-word or word-break:
                    // break-all — emergency-break the word, taking as many
                    // graphemes as FIT the line (Chrome fills the line; it
                    // does not break after the first character). Minimum one
                    // grapheme so the loop always advances.
                    let boundaries =
                        rustkit_text::segmentation::grapheme_boundaries(window);
                    let mut fitted = 0usize;
                    for &offset in boundaries.iter().skip(1) {
                        let shaped_prefix = self.shape_shared(
                            &remaining[..offset],
                            font_chain,
                            weight,
                            style,
                            stretch,
                            size,
                        )?;
                        if self.fit_width(&shaped_prefix) <= cur_max + Self::FIT_EPSILON {
                            fitted = offset;
                        } else {
                            break;
                        }
                    }
                    if fitted > 0 {
                        fitted
                    } else {
                        boundaries.get(1).copied().unwrap_or(remaining.len())
                    }
                } else {
                    // css-text-3 §5.2: when no break opportunity exists on the
                    // line, the unbreakable unit stays on it and OVERFLOWS —
                    // it is never broken mid-word. (Chrome behavior for
                    // word-break: normal/keep-all.) Take everything up to the
                    // next break opportunity as this line.
                    breaker
                        .find_break_after(remaining, 1)
                        .filter(|&o| o > 0)
                        .unwrap_or(remaining.len())
                        .min(remaining.len())
                };

                let line_text = &remaining[..line_end];
                let shaped_line =
                    self.shape(line_text, font_chain, weight, style, stretch, size)?;

                lines.push(WrappedLine {
                    width: line_ink_width(&shaped_line, !preserve_spaces),
                    runs: vec![shaped_line],
                    start_offset: base_offset + line_start,
                    end_offset: base_offset + line_start + line_end,
                });

                line_start += line_end;
                skip_break_spaces(&mut line_start);
            } else {
                let line_text = &remaining[..break_offset];
                let shaped_line =
                    self.shape(line_text, font_chain, weight, style, stretch, size)?;

                // A line closed by a soft break reports its INK width: the
                // collapsible space at the break point stays in the text
                // (paint skips it) but hangs off the line (§4.1.3), so it is
                // not part of the line's width — right/center alignment
                // and justification measure against the ink. The LAST line
                // (the fits-entirely arm above) keeps its trailing space:
                // it is live content between this run and the next sibling.
                lines.push(WrappedLine {
                    width: line_ink_width(&shaped_line, !preserve_spaces),
                    runs: vec![shaped_line],
                    start_offset: base_offset + line_start,
                    end_offset: base_offset + line_start + break_offset,
                });

                line_start += break_offset;
                skip_break_spaces(&mut line_start);
            }
        }

        if let Some(key) = key {
            if lines.len() > 1 && lines.len() <= WRAP_MEMO_BYTES / std::mem::size_of::<LineSpan>() {
                let spans = lines.iter().map(|line| LineSpan {
                    start: line.start_offset - base_offset,
                    end: line.end_offset - base_offset,
                    width: line.width,
                }).collect();
                WRAP_MEMO.with(|memo| memo.borrow_mut().insert(key, spans));
            }
        }
        Ok(lines)
    }

    /// Find the best line break point within max_width.
    /// WRAP-WINDOW: the start of `remaining` that a line of `max_width` cannot hold, shaped:
    /// grown (512 characters, doubling) until its width passes twice the line plus four ems, or
    /// all of `remaining` when that is shorter. Shaping the whole rest of a paragraph for every
    /// line made wrapping it cost the square of its length (Speedometer Editor-TipTap's 270 KB
    /// document: ~2.6 s a layout). The margin keeps the answers the whole text would give: a
    /// break opportunity past the window cannot fit, and the line-break rules and the shaping
    /// around the cut look only a few characters ahead, well inside it.
    #[allow(clippy::too_many_arguments)]
    fn overflowing_window<'t>(
        &self,
        remaining: &'t str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
        max_width: f32,
    ) -> Result<(&'t str, ShapedRun), TextError> {
        let enough = 2.0 * max_width.max(0.0) + 4.0 * size.max(1.0);
        #[cfg(test)]
        if WRAP_WINDOW_OFF.with(|w| w.get()) {
            let shaped = self.shape(remaining, font_chain, weight, style, stretch, size)?;
            return Ok((remaining, shaped));
        }
        let mut chars = 512usize;
        loop {
            let end = remaining.char_indices().nth(chars).map_or(remaining.len(), |(i, _)| i);
            let window = &remaining[..end];
            let shaped = self.shape(window, font_chain, weight, style, stretch, size)?;
            if end == remaining.len() || self.fit_width(&shaped) > enough {
                return Ok((window, shaped));
            }
            chars *= 2;
        }
    }

    fn find_line_break(
        &self,
        text: &str,
        font_chain: &FontFamilyChain,
        weight: FontWeight,
        style: FontStyle,
        stretch: FontStretch,
        size: f32,
        max_width: f32,
        breaker: &LineBreaker,
        hang_trailing_spaces: bool,
        truncated: bool,
    ) -> Result<usize, TextError> {
        // Find the last break that fits
        let mut best_break = 0;

        for opportunity in breaker.break_opportunities(text) {
            let offset = opportunity.offset;
            if offset == 0 {
                continue;
            }
            // WRAP-WINDOW (Prometheus's R1 nit): the end of a truncated window is not a break
            // opportunity of the whole text; inside a run of preserved spaces it would close the
            // line mid-run.
            if truncated && offset >= text.len() {
                break;
            }

            // css-text-3 §4.1.3: collapsible spaces at the end of a line are
            // removed before the line is measured — they HANG past the edge
            // and never decide the break. Measuring the prefix with its
            // break-point space made every line whose ink fits but whose
            // ink + space does not break one word early (n49: a 300px Georgia
            // line "…and the official" wrapped "official" where Chrome fits
            // it), and the trailing-space width was silently added to the
            // slack of every justified line. `break-spaces` is the one value
            // whose spaces never hang (§4.1.3): they are measured.
            let prefix = if hang_trailing_spaces {
                text[..offset].trim_end_matches(is_collapsible_space)
            } else {
                &text[..offset]
            };
            // A space-only prefix is a line of hanging spaces: zero ink, it
            // always fits (pre-wrap " XXXXX" in 5ch breaks after the leading
            // space — WPT overflow-wrap-anywhere-004/005 — the space-only
            // first line is the break, not a skipped opportunity).
            let fits = if prefix.is_empty() {
                true
            } else {
                self.fit_width(&*self.shape_shared(prefix, font_chain, weight, style, stretch, size)?)
                    <= max_width + Self::FIT_EPSILON
            };

            if fits {
                best_break = offset;
            } else {
                break;
            }
        }

        Ok(best_break)
    }
}

/// The width of a closed line's ink: the run's width minus the advances of
/// the collapsible spaces that hang off its end (css-text-3 §4.1.3). With
/// `hang == false` (break-spaces) every space is measured.
fn line_ink_width(run: &ShapedRun, hang: bool) -> f32 {
    if !hang {
        return run.metrics.width;
    }
    let hanging: f32 = run
        .glyphs
        .iter()
        .rev()
        .take_while(|g| is_collapsible_space(g.character))
        .map(|g| g.advance)
        .sum();
    (run.metrics.width - hanging).max(0.0)
}

/// css-text-3 §4.1: the white space that COLLAPSES (and is removed at a
/// line's edges) is document white space — space, tab, and the line-ending
/// characters. `char::is_whitespace` also says yes to U+00A0 NO-BREAK SPACE,
/// which is a rendered, non-collapsible character: skipping it at a break
/// point deleted it from the next line (WPT line-break-anywhere-006:
/// "XXXX&nbsp;XXXX X X" lost its nbsp and re-flowed every later line).
fn is_collapsible_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

/// Default-ignorable code points that modify a neighbouring character and
/// take no space of their own when no face maps them: variation selectors
/// (U+FE00–FE0F, U+E0100–E01EF), ZWSP/ZWNJ/ZWJ, word joiner, BOM.
/// A wrapped line of text.
#[derive(Debug, Clone)]
pub struct WrappedLine {
    /// Shaped runs for this line.
    pub runs: Vec<ShapedRun>,
    /// Total width of this line.
    pub width: f32,
    /// Start byte offset in the original text.
    pub start_offset: usize,
    /// End byte offset in the original text.
    pub end_offset: usize,
}

impl WrappedLine {
    /// Get the height of this line (max height of all runs).
    pub fn height(&self) -> f32 {
        self.runs
            .iter()
            .map(|r| r.metrics.height)
            .fold(0.0f32, f32::max)
    }

    /// Get the ascent of this line (max ascent of all runs).
    pub fn ascent(&self) -> f32 {
        self.runs
            .iter()
            .map(|r| r.metrics.ascent)
            .fold(0.0f32, f32::max)
    }

    /// Get the descent of this line (max descent of all runs).
    pub fn descent(&self) -> f32 {
        self.runs
            .iter()
            .map(|r| r.metrics.descent)
            .fold(0.0f32, f32::max)
    }

    /// Check if this line is empty.
    pub fn is_empty(&self) -> bool {
        self.runs.is_empty() || self.runs.iter().all(|r| r.glyphs.is_empty())
    }

    /// Get the text content of this line.
    pub fn text(&self) -> String {
        self.runs.iter().map(|r| r.text.as_str()).collect()
    }
}

impl Default for TextShaper {
    fn default() -> Self {
        Self::new()
    }
}

/// @font-face rule representation.
#[derive(Debug, Clone)]
pub struct FontFaceRule {
    /// Font family name to register.
    pub family: String,
    /// Font source URL.
    pub src: String,
    /// Font weight (defaults to normal).
    pub weight: FontWeight,
    /// Font style (defaults to normal).
    pub style: FontStyle,
    /// Font stretch (defaults to normal).
    pub stretch: FontStretch,
    /// Unicode range to support.
    pub unicode_range: Option<String>,
    /// Font display strategy.
    pub display: FontDisplay,
}

/// Font display strategies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FontDisplay {
    /// Block period: 3s, swap period: infinite.
    #[default]
    Auto,
    /// Block period: short, swap period: infinite.
    Block,
    /// Block period: none, swap period: infinite.
    Swap,
    /// Block period: very short, swap period: short.
    Fallback,
    /// Block period: very short, swap period: none.
    Optional,
}

/// Font loader for @font-face rules.
/// The cache partition a font load belongs to.
///
/// PRIVACY PIN (Prometheus, 2026-08-08): the font cache is partitioned by
/// top-level site FROM DAY ONE. A shared font cache is a known cross-site
/// timing side channel -- site B can detect that site A loaded a font by
/// timing its own load -- and Chromium, Safari and Firefox all partition for
/// this reason. For a browser whose pitch is privacy-first, an unpartitioned
/// cache would be a privacy regression sold as a performance win.
///
/// DEVIATION FROM THE PIN, STATED: the pin says eTLD+1. Deriving eTLD+1
/// correctly needs the Public Suffix List, which is not a dependency of this
/// workspace, and adding one was not authorized by the pin. This type keys on
/// the HOST instead, which is STRICTLY MORE RESTRICTIVE: `a.example.com` and
/// `b.example.com` get separate partitions where eTLD+1 would share one. That
/// direction is the safe one to be wrong in -- loosening later is a
/// deliberate, reviewable change, whereas tightening later would mean shipping
/// a leak in the interim. Upgrade path: swap the body of `from_host` for a PSL
/// lookup; every call site already passes the context.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TopLevelSite(String);

impl TopLevelSite {
    /// Build a partition key from the top-level document's host.
    ///
    /// Hosts are compared case-insensitively (DNS is case-insensitive, and
    /// `EXAMPLE.com` must not get its own partition -- that would be a cache
    /// miss, not a security boundary).
    pub fn from_host(host: &str) -> Self {
        Self(host.trim().to_ascii_lowercase())
    }

    /// The partition used when no top-level document is available (about:
    /// pages, the built-in UI). Deliberately its own bucket rather than a
    /// shared default, so built-in pages can never be used as a cross-site
    /// oracle.
    pub fn opaque() -> Self {
        Self(String::from("\u{0}opaque"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Identity of a cached font face WITHIN a partition.
///
/// Face identity is the full (family, weight, style, stretch, src) tuple, not
/// just the family: one family routinely ships as many files, and keying on
/// family alone would serve the regular weight where bold was asked for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FontCacheKey {
    pub partition: TopLevelSite,
    pub family: String,
    pub weight: u16,
    /// Style/stretch stored as their debug discriminant strings: the CSS enums
    /// are not `Hash` in their own crate, and widening a shared type to satisfy
    /// one struct's derive is the wrong direction of change.
    pub style: String,
    pub stretch: String,
    pub src: String,
    /// The rule's `unicode-range` as written: two rules for one file with
    /// different ranges are two faces (WEBFONT-UNICODE-RANGE).
    pub unicode_range: String,
}

impl FontCacheKey {
    pub fn new(partition: TopLevelSite, rule: &FontFaceRule) -> Self {
        Self {
            partition,
            family: rule.family.clone(),
            weight: rule.weight.0,
            style: format!("{:?}", rule.style),
            stretch: format!("{:?}", rule.stretch),
            src: rule.src.clone(),
            unicode_range: rule.unicode_range.clone().unwrap_or_default(),
        }
    }
}

pub struct FontLoader {
    /// Loaded font faces, keyed by (partition, face identity).
    loaded: RwLock<HashMap<FontCacheKey, LoadedFont>>,
    /// Faces whose source could not be fetched or read. Remembered so a
    /// relayout does not retry (and re-log) the same dead URL every frame.
    failed: RwLock<std::collections::HashSet<FontCacheKey>>,
    /// Queued loads, each carrying the partition it was requested in.
    pending: RwLock<Vec<(FontCacheKey, FontFaceRule)>>,
}

/// The bytes of one fetched face plus the descriptors its rule declared.
/// The bytes are shared, not copied, into the platform registry on install.
struct LoadedFont {
    family: String,
    weight: u16,
    italic: bool,
    data: std::sync::Arc<Vec<u8>>,
    unicode_range: Vec<(u32, u32)>,
}

impl FontLoader {
    /// Create a new font loader.
    pub fn new() -> Self {
        Self {
            loaded: RwLock::new(HashMap::new()),
            failed: RwLock::new(std::collections::HashSet::new()),
            pending: RwLock::new(Vec::new()),
        }
    }

    /// Queue a `@font-face` rule for loading in a given partition.
    ///
    /// The partition is taken HERE, at queue time, rather than being resolved
    /// later: the pin requires partition context on every queue/load/lookup
    /// from day one, precisely so that no call site can be written without it
    /// and then need retrofitting once callers exist.
    pub fn queue_font_face(&self, partition: TopLevelSite, rule: FontFaceRule) {
        let key = FontCacheKey::new(partition, &rule);
        let mut pending = self.pending.write().unwrap();
        pending.push((key, rule));
    }

    /// Number of queued loads. Test/observability surface.
    pub fn pending_count(&self) -> usize {
        self.pending.read().unwrap().len()
    }

    /// Hand the queued rules to whoever owns the network. The loader has no
    /// fetch path of its own — the engine resolves and fetches, then calls
    /// [`insert_loaded`](Self::insert_loaded) with the bytes.
    pub fn take_pending(&self) -> Vec<(FontCacheKey, FontFaceRule)> {
        let mut pending = self.pending.write().unwrap();
        std::mem::take(&mut *pending)
    }

    /// Record a fetched face. The family/weight/style come from the key, so
    /// the bytes can never be filed under a different identity than the rule
    /// that asked for them.
    pub fn insert_loaded(&self, key: FontCacheKey, data: Vec<u8>) {
        let entry = LoadedFont {
            family: key.family.clone(),
            weight: key.weight,
            italic: key.style != "Normal",
            data: std::sync::Arc::new(data),
            unicode_range: rustkit_text::webfonts::parse_unicode_range(&key.unicode_range),
        };
        self.failed.write().unwrap().remove(&key);
        self.loaded.write().unwrap().insert(key, entry);
    }

    /// Record that this face's source is dead, so relayouts stop retrying it.
    pub fn mark_failed(&self, key: FontCacheKey) {
        self.failed.write().unwrap().insert(key);
    }

    pub fn is_failed(&self, key: &FontCacheKey) -> bool {
        self.failed.read().unwrap().contains(key)
    }

    /// Is this exact face (partition + identity) loaded?
    pub fn is_loaded_key(&self, key: &FontCacheKey) -> bool {
        self.loaded.read().unwrap().contains_key(key)
    }

    /// Every loaded face of ONE partition, in a deterministic order, ready
    /// for the platform registry. Only the requested partition's faces are
    /// ever returned — this is the slice the engine installs before laying
    /// out a view of that site, and it is the only way faces leave here.
    pub fn faces_for(&self, partition: &TopLevelSite) -> Vec<rustkit_text::webfonts::WebFontFace> {
        let loaded = self.loaded.read().unwrap();
        let mut faces: Vec<(&FontCacheKey, &LoadedFont)> = loaded
            .iter()
            .filter(|(k, _)| k.partition == *partition)
            .collect();
        // HashMap order is arbitrary; a stable order keeps the installed set
        // (and its identity tag) the same across relayouts.
        faces.sort_by(|(a, _), (b, _)| {
            (&a.family, a.weight, &a.style, &a.stretch, &a.src, &a.unicode_range)
                .cmp(&(&b.family, b.weight, &b.style, &b.stretch, &b.src, &b.unicode_range))
        });
        faces
            .into_iter()
            .map(|(_, f)| rustkit_text::webfonts::WebFontFace {
                family: f.family.clone(),
                weight: f.weight,
                italic: f.italic,
                data: f.data.clone(),
                unicode_range: f.unicode_range.clone(),
            })
            .collect()
    }

    /// Is this face loaded IN THIS PARTITION?
    ///
    /// The partition parameter is not optional and there is no unpartitioned
    /// variant, deliberately: a lookup that omits the partition IS the
    /// cross-site oracle this design exists to prevent, so the type system
    /// refuses to express one.
    pub fn is_loaded(&self, partition: &TopLevelSite, family: &str) -> bool {
        let loaded = self.loaded.read().unwrap();
        loaded
            .keys()
            .any(|k| k.partition == *partition && k.family == family)
    }
}

impl Default for FontLoader {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WRAP-WINDOW (STRESS-SPEED, Speedometer Editor-TipTap): wrapping one long paragraph shaped
    /// the whole rest of it for every line (to ask whether it fits) and listed the break
    /// opportunities of the whole rest too, so its cost grew with the square of its length (on
    /// Windows, one paragraph's full layout: 5k chars 26.6 ms, 10k 76.5, 20k 237, 40k 732;
    /// docs/diagnostics/2026-11-24/STRESS-SPEED-editor-tiptap.md). A line needs only a window of
    /// text that is sure to overflow it.
    /// WRAP-WINDOW (Prometheus's R1 nit 2): the window changes how much is shaped, not where the
    /// lines break. Each case is wrapped against the window and against the whole rest of the
    /// paragraph (`WRAP_WINDOW_OFF`, the code before WRAP-WINDOW), and the lines must be the same:
    /// prose, pre-wrap with long runs of spaces (a window can end inside one), break-spaces, one
    /// word longer than the window under break-all and under overflow-wrap: anywhere, and a narrow
    /// first line.
    #[test]
    fn wrapping_against_the_window_breaks_where_the_whole_text_does() {
        let prose: String = (0..2400).map(|i| ["Longtemps,", "je", "me", "suis", "couché", "de", "bonne", "heure."][i % 8]).collect::<Vec<_>>().join(" ");
        let spaced: String = (0..60).map(|i| format!("word{i}{}", " ".repeat(40 + (i * 37) % 1200))).collect();
        let long_word = format!("{} b c {} d", "a".repeat(3000), "e".repeat(900));
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::from_css_value("Arial, sans-serif");
        // (label, text, first line width, white-space, word-break, overflow-wrap)
        let cases: Vec<(&str, &str, f32, WhiteSpace, CssWordBreak, CssOverflowWrap)> = vec![
            ("prose", &prose, 780.0, WhiteSpace::Normal, CssWordBreak::Normal, CssOverflowWrap::Normal),
            ("pre-wrap space runs", &spaced, 780.0, WhiteSpace::PreWrap, CssWordBreak::Normal, CssOverflowWrap::Normal),
            ("break-spaces space runs", &spaced, 780.0, WhiteSpace::BreakSpaces, CssWordBreak::Normal, CssOverflowWrap::Normal),
            ("a long word, break-all", &long_word, 780.0, WhiteSpace::Normal, CssWordBreak::BreakAll, CssOverflowWrap::Normal),
            ("a long word, anywhere", &long_word, 780.0, WhiteSpace::Normal, CssWordBreak::Normal, CssOverflowWrap::Anywhere),
            ("a long word, normal", &long_word, 780.0, WhiteSpace::Normal, CssWordBreak::Normal, CssOverflowWrap::Normal),
            ("a narrow first line", &prose, 90.0, WhiteSpace::Normal, CssWordBreak::Normal, CssOverflowWrap::Normal),
        ];
        let wrap = |text: &str, first: f32, ws: WhiteSpace, wb: CssWordBreak, ow: CssOverflowWrap, off: bool| {
            WRAP_WINDOW_OFF.with(|w| w.set(off));
            let lines = shaper
                .wrap_text_mid_line_white_space(
                    text,
                    &chain,
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                    FontStretch::Normal,
                    13.0,
                    first,
                    780.0,
                    wb,
                    ow,
                    ws,
                )
                .expect("wrap");
            WRAP_WINDOW_OFF.with(|w| w.set(false));
            lines.iter().map(|l| (l.start_offset, l.end_offset, (l.width * 64.0).round() as i64)).collect::<Vec<_>>()
        };
        for (label, text, first, ws, wb, ow) in cases {
            let windowed = wrap(text, first, ws, wb, ow, false);
            let repeated = wrap(text, first, ws, wb, ow, false);
            let whole = wrap(text, first, ws, wb, ow, true);
            assert!(windowed.len() > 3, "{label}: {} lines", windowed.len());
            assert_eq!(windowed, whole, "{label}: the window breaks where the whole text does");
            assert_eq!(repeated, whole, "{label}: reused breaks agree with the whole text");
        }
    }

    /// LETTER-SPACING-BREAK and the wrap memo (#1487): a paragraph's breaks depend on its
    /// letter-spacing and word-spacing, so the same paragraph wrapped at another spacing must not
    /// reuse the breaks of the first. Each spaced wrap follows an unspaced wrap of the same text
    /// (which fills the memo) and must break where an uncached wrap (`WRAP_WINDOW_OFF`) does.
    #[test]
    fn a_paragraph_at_another_spacing_does_not_reuse_its_breaks() {
        let text = "1 2 3 4 5 6 7 8 9 ".repeat(40);
        let chain = FontFamilyChain::from_css_value("Arial, sans-serif");
        let wrap = |shaper: &TextShaper, uncached: bool| {
            WRAP_WINDOW_OFF.with(|w| w.set(uncached));
            let lines = shaper
                .wrap_text_mid_line_white_space(
                    &text,
                    &chain,
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                    FontStretch::Normal,
                    20.0,
                    300.0,
                    300.0,
                    CssWordBreak::Normal,
                    CssOverflowWrap::Normal,
                    WhiteSpace::Normal,
                )
                .expect("wrap");
            WRAP_WINDOW_OFF.with(|w| w.set(false));
            lines.iter().map(|l| (l.start_offset, l.end_offset)).collect::<Vec<_>>()
        };
        for (label, letter, word) in [("letter-spacing 20px", 20.0, 0.0), ("word-spacing 30px", 0.0, 30.0)] {
            let unspaced = wrap(&TextShaper::new(), false);
            let spaced = TextShaper::new().with_spacing(letter, word);
            let after_unspaced = wrap(&spaced, false);
            let uncached = wrap(&spaced, true);
            assert!(uncached.len() > unspaced.len(), "{label}: spacing should add lines");
            assert_eq!(after_unspaced, uncached, "{label}: the spaced wrap reused the unspaced breaks");
        }
    }

    #[test]
    fn repeated_paragraph_wrap_only_shapes_emitted_lines() {
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::from_css_value("Arial, sans-serif");
        let text = "Une fenêtre ouverte sur le jardin. ".repeat(40);
        let breaker = LineBreaker::default_rules();
        let wrap = |base, width| shaper.wrap_segment(
            &text, &chain, FontWeight::NORMAL, FontStyle::Normal, FontStretch::Normal,
            16.0, 1.0, width, &breaker, base, true, false,
        ).unwrap();

        let cold = wrap(0, 180.0);
        assert!(cold[0].runs.is_empty());
        let before = shaped_chars();
        let warm = wrap(31, 180.0);
        let emitted_chars: usize = cold.iter().flat_map(|line| &line.runs)
            .map(|run| run.text.chars().count()).sum();
        assert_eq!(shaped_chars() - before, emitted_chars);
        assert_eq!(cold.len(), warm.len());
        for (first, second) in cold.iter().zip(&warm) {
            assert_eq!(second.start_offset, first.start_offset + 31);
            assert_eq!(second.end_offset, first.end_offset + 31);
            assert_eq!(second.width.to_bits(), first.width.to_bits());
            assert_eq!(second.runs.len(), first.runs.len());
            if let Some(run) = second.runs.first() {
                assert_eq!(run.text, first.runs[0].text);
                assert_eq!(run.glyphs.len(), first.runs[0].glyphs.len());
            }
        }
        assert!(wrap(0, 75.0).len() > cold.len());
        #[cfg(any(target_os = "macos", target_os = "linux", windows))]
        {
            rustkit_text::webfonts::install("wrap-memo-generation-test", &[]);
            let before = shaped_chars();
            let _ = wrap(0, 180.0);
            assert!(shaped_chars() - before > emitted_chars, "new faces require new breaks");
        }
    }

    #[test]
    #[ignore = "manual release timing"]
    fn time_repeated_paragraph_wrap() {
        use std::hint::black_box;
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::from_css_value("Arial, sans-serif");
        let text = "Une fenêtre ouverte sur le jardin. ".repeat(80);
        let breaker = LineBreaker::default_rules();
        let start = std::time::Instant::now();
        for _ in 0..200 {
            black_box(shaper.wrap_segment(black_box(&text), &chain, FontWeight::NORMAL,
                FontStyle::Normal, FontStretch::Normal, 16.0, 400.0, 400.0,
                &breaker, 0, false, false).unwrap());
        }
        eprintln!("200 paragraph wraps: {:.3} ms", start.elapsed().as_secs_f64() * 1000.0);
    }

    #[test]
    fn wrapping_a_long_paragraph_shapes_each_part_of_it_a_bounded_number_of_times() {
        let words = ["Longtemps,", "je", "me", "suis", "couché", "de", "bonne", "heure.", "Parfois,", "à",
            "peine", "ma", "bougie", "éteinte,", "mes", "yeux", "se", "fermaient", "si", "vite"];
        let mut text = String::new();
        let mut i = 0;
        while text.chars().count() < 20_000 {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(words[(i * 7 + i / 3) % words.len()]);
            i += 1;
        }
        let n = text.chars().count();
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::from_css_value("Arial, sans-serif");
        let before = shaped_chars();
        let lines = shaper
            .wrap_text_white_space(
                &text,
                &chain,
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontStretch::Normal,
                13.0,
                780.0,
                CssWordBreak::Normal,
                CssOverflowWrap::Normal,
                WhiteSpace::Normal,
            )
            .expect("wrap");
        let shaped = shaped_chars() - before;
        assert!(lines.len() > 50, "{} lines", lines.len());
        assert!(lines.iter().all(|l| l.width <= 780.0 + 0.5), "every line fits");
        assert!(
            shaped < 30 * n,
            "wrapping {n} characters into {} lines shaped {shaped} characters ({}x)",
            lines.len(),
            shaped / n
        );
    }

    #[test]
    fn a_fallback_face_taller_than_the_line_sets_both_extents() {
        // The arithmetic behind Chrome 148 on Linux's 24px line for Arial 14px with the shield
        // drawn from Noto Sans Symbols2. The inputs are those faces' whole-pixel extents as
        // RustKit's Linux backend rounds them (Liberation Sans 13 + 3, Symbols2 15 + 9), not raw
        // font metrics.
        assert_eq!(
            unite_fallback_extents((13.0, 3.0, 0.0), (15.0, 9.0, 0.0)),
            (15.0, 9.0, 0.0)
        );
    }

    #[test]
    fn the_primary_faces_gap_does_not_ride_on_a_taller_fallback_face() {
        // Chrome on macOS: Arial 16px (14.48 + 3.39, gap 0.52) with an emoji (20 + 6.25, gap 0) is
        // max(14.48 + 0.5, 20) + max(3.39 + 0.5, 6.25) = 26 rounded, not 27.
        assert_eq!(
            unite_fallback_extents((14.48, 3.39, 0.52), (20.0, 6.25, 0.0)),
            (20.0, 6.25, 0.0)
        );
    }

    #[test]
    fn several_fallback_faces_fold_one_at_a_time_each_with_its_own_gap() {
        // f1 is tall with no gap, f2 short with a gap of 4: the line is max(13, 16, 12 + 2) above
        // and max(3, 3, 3 + 2) below. Folding the raw extents first, (16, 3, 4), would give 18 + 5.
        let primary = (13.0, 3.0, 0.0);
        let (f1, f2) = ((16.0, 3.0, 0.0), (12.0, 3.0, 4.0));
        let folded = unite_fallback_extents(unite_fallback_extents(primary, f1), f2);
        assert_eq!(folded, (16.0, 5.0, 0.0));
        assert_eq!(folded, unite_fallback_extents(unite_fallback_extents(primary, f2), f1));
    }

    #[test]
    fn a_shorter_fallback_face_leaves_the_primary_line_with_its_gap_split_into_the_extents() {
        // The primary face's rounded gap 2 becomes 1 above and 1 below; the run keeps no gap.
        assert_eq!(
            unite_fallback_extents((13.0, 3.0, 2.0), (12.0, 3.0, 0.0)),
            (14.0, 4.0, 0.0)
        );
    }

    #[test]
    fn test_font_family_chain() {
        let chain = FontFamilyChain::new("Arial")
            .with_fallback("Helvetica")
            .with_fallback("sans-serif");

        let families: Vec<_> = chain.all_families().collect();
        assert_eq!(families, vec!["Arial", "Helvetica", "sans-serif"]);
    }

    #[test]
    fn test_font_family_chain_from_css() {
        let chain = FontFamilyChain::from_css_value("\"Roboto\", Arial, sans-serif");
        assert_eq!(chain.primary, "Roboto");
        assert!(chain.fallbacks.contains(&"Arial".to_string()));
    }

    #[test]
    fn test_generic_font_families() {
        let sans = FontFamilyChain::from_css_value("sans-serif");
        #[cfg(target_os = "macos")]
        assert_eq!(sans.primary, "Helvetica");
        #[cfg(windows)]
        assert_eq!(sans.primary, "Arial");
        #[cfg(not(any(target_os = "macos", windows)))]
        assert_eq!(sans.primary, "Segoe UI");

        let mono = FontFamilyChain::from_css_value("monospace");
        #[cfg(target_os = "macos")]
        assert_eq!(mono.primary, "Courier");
        #[cfg(windows)]
        assert_eq!(mono.primary, "Consolas");
        #[cfg(not(any(target_os = "macos", windows)))]
        assert_eq!(mono.primary, "Cascadia Code");

        // Test system-ui and vendor-prefixed variants
        let system = FontFamilyChain::from_css_value("system-ui");
        #[cfg(target_os = "macos")]
        assert_eq!(system.primary, ".AppleSystemUIFont");
        #[cfg(not(target_os = "macos"))]
        assert_eq!(system.primary, "Segoe UI");

        let blink = FontFamilyChain::from_css_value("BlinkMacSystemFont");
        #[cfg(not(windows))]
        assert_eq!(blink.primary, system.primary);
        // Chrome on Windows does not know `BlinkMacSystemFont`: alone it is the default serif.
        #[cfg(windows)]
        assert_eq!(blink.primary, FontFamilyChain::serif().primary);
    }

    /// `BlinkMacSystemFont` is macOS's name for the system font; Chrome on
    /// Windows does not know it, so it is skipped like any missing family.
    /// Chrome for Testing 148.0.7778.216 win64, "Hello world" at 14px:
    /// `BlinkMacSystemFont` alone 67.27 (the default serif's), `-apple-system,
    /// BlinkMacSystemFont, sans-serif` and `BlinkMacSystemFont, sans-serif` 69.25
    /// (Arial's), `system-ui, sans-serif` 70.91 (Segoe UI's). At 32px bold the
    /// report page's stack measures "0000" 71.19 (Arial), not Segoe UI's 73.63.
    #[cfg(windows)]
    #[test]
    fn macos_only_aliases_fall_through_on_windows() {
        let c = FontFamilyChain::from_css_value("-apple-system, BlinkMacSystemFont, sans-serif");
        assert_eq!(c.primary, "Arial");
        let c = FontFamilyChain::from_css_value("BlinkMacSystemFont, sans-serif");
        assert_eq!(c.primary, "Arial");
        // A real family after the aliases still wins.
        let c = FontFamilyChain::from_css_value("-apple-system, 'Segoe UI', sans-serif");
        assert_eq!(c.primary, "Segoe UI");
        // system-ui is not one of them: it stays Segoe UI.
        let c = FontFamilyChain::from_css_value("system-ui, sans-serif");
        assert_eq!(c.primary, "Segoe UI");
    }

    /// `-apple-system` is WebKit's name for the system font. Chrome has never
    /// supported it: it is an unknown family, skipped in the stack like any
    /// font that is not installed (CB7b). Chrome for Testing 148 on macOS,
    /// `getBoundingClientRect` of "Hello world" at 14px: `-apple-system`
    /// alone is 67.27, as the default serif (Times) is, where the system
    /// font is 72.34; `-apple-system, BlinkMacSystemFont` is the system
    /// font; `-apple-system, "Segoe UI", Helvetica` is Helvetica (69.25).
    #[test]
    fn apple_system_is_an_unknown_family_as_in_chrome() {
        let serif = FontFamilyChain::serif();
        let alone = FontFamilyChain::from_css_value("-apple-system");
        assert_eq!(alone.primary, serif.primary, "-apple-system alone is the default serif");
        let system = FontFamilyChain::from_css_value("system-ui");
        let then_blink = FontFamilyChain::from_css_value("-apple-system, BlinkMacSystemFont");
        #[cfg(not(windows))]
        assert_eq!(then_blink.primary, system.primary, "the next family, the system font");
        #[cfg(windows)]
        assert_eq!(then_blink.primary, serif.primary, "on Windows both are unknown: the default serif");
        let stack = FontFamilyChain::from_css_value("-apple-system, \"Segoe UI\", Helvetica");
        let mut walk = std::iter::once(stack.primary.as_str())
            .chain(stack.fallbacks.iter().map(String::as_str));
        assert!(
            // Windows: Segoe UI is the system font and a family this stack names (Chrome for
            // Testing 148 win64 resolves the stack to it), so only -apple-system is checked there.
            !walk.any(|f| (f == system.primary && !cfg!(windows)) || f.eq_ignore_ascii_case("-apple-system")),
            "no system font ahead of Helvetica: {} {:?}",
            stack.primary,
            stack.fallbacks
        );
        assert_eq!(stack.primary, "Segoe UI");
        assert_eq!(stack.fallbacks.first().map(String::as_str), Some("Helvetica"));
    }

    /// A generic keyword after families that are not installed resolves
    /// like the keyword alone. Chrome 148 on a 28-character line at 16px:
    /// `X, monospace` 268.84 and `X, serif` 199.52, where the system font
    /// (what the walk used to fall through to) is 220.78.
    #[test]
    #[cfg(target_os = "macos")]
    fn a_generic_after_missing_families_resolves_as_the_generic() {
        let width = |family: &str| {
            TextShaper::new()
                .shape(
                    "Handgloves quick wizard 0123",
                    &FontFamilyChain::from_css_value(family),
                    FontWeight(400),
                    FontStyle::Normal,
                    FontStretch::Normal,
                    16.0,
                )
                .expect("shape")
                .width()
        };
        let system = width("system-ui");
        for generic in ["monospace", "serif"] {
            let alone = width(generic);
            let after_missing = width(&format!("\"No Such Family 9f2c\", {generic}"));
            assert_eq!(after_missing, alone, "{generic}");
            assert!((alone - system).abs() > 1.0, "{generic} is not the system font");
        }
        // A fixed-pitch face: every advance is the same.
        let mono = TextShaper::new()
            .shape(
                "iW",
                &FontFamilyChain::from_css_value("Consolas 9f2c, monospace"),
                FontWeight(400),
                FontStyle::Normal,
                FontStretch::Normal,
                16.0,
            )
            .expect("shape");
        assert_eq!(mono.glyphs[0].advance, mono.glyphs[1].advance);
        // An installed family ahead of the generic still wins.
        assert_eq!(width("Georgia, serif"), width("Georgia"));
    }

    /// The generic families and the default font are Chrome's on macOS.
    /// Chrome 148, "Handgloves quick wizard 0123" at 16px: `sans-serif`
    /// 217.02 (Helvetica), `serif` and no usable family 199.52 (Times),
    /// `monospace` 268.84 (Courier). `sans-serif` and the default were the
    /// system font (220.78) and `monospace` was Menlo (269.72).
    #[test]
    #[cfg(target_os = "macos")]
    fn generic_families_and_the_default_are_chromes_faces() {
        let shape = |family: &str| {
            TextShaper::new()
                .shape(
                    "Handgloves quick wizard 0123",
                    &FontFamilyChain::from_css_value(family),
                    FontWeight(400),
                    FontStyle::Normal,
                    FontStretch::Normal,
                    16.0,
                )
                .expect("shape")
        };
        let face = |family: &str| shape(family).face.expect("face").postscript_name;
        let near = |family: &str, chrome: f32| {
            let w = shape(family).width();
            assert!((w - chrome).abs() < 0.05, "{family}: {w}, Chrome {chrome}");
        };
        for (family, chrome_width, postscript) in [
            ("sans-serif", 217.02, "Helvetica"),
            ("\"No Such Family 9f2c\", sans-serif", 217.02, "Helvetica"),
            ("serif", 199.52, "Times-Roman"),
            ("\"No Such Family 9f2c\"", 199.52, "Times-Roman"),
            (rustkit_css::INITIAL_FONT_FAMILY, 199.52, "Times-Roman"),
            ("", 199.52, "Times-Roman"),
            ("monospace", 268.84, "Courier"),
            ("\"No Such Family 9f2c\", monospace", 268.84, "Courier"),
            ("cursive", 200.45, "Apple-Chancery"),
            ("fantasy", 208.02, "Papyrus"),
        ] {
            near(family, chrome_width);
            assert_eq!(face(family), postscript, "{family}");
        }
        // `system-ui` is still the system font, and it is a different face.
        near("system-ui", 220.78);
    }

    /// Windows: Chrome's default font is Times New Roman, as on macOS it is
    /// Times. Chrome for Testing 148.0.7778.216 win64, "Handgloves quick wizard
    /// 0123" at 16px with no `font-family`: 199.52 in Times New Roman
    /// (CSS.getPlatformFontsForNode), the same as `serif`; `sans-serif` (Arial)
    /// is 217.02. RustKit's initial family was `sans-serif` there, so every page
    /// that sets no font was laid out in Arial (replaced_float_avoid_tests'
    /// "inline img with clear beside a float" placed the image at 130.23, Chrome
    /// at 128: "text " is 30.23 in Arial, 28 in Times New Roman).
    ///
    /// Linux: the same numbers. Chrome for Testing 148.0.7778.216 on Linux,
    /// the same string with no `font-family`: 199.52 in Liberation Serif (its
    /// standard font, Times New Roman, through fontconfig), as `serif`;
    /// `sans-serif` (Liberation Sans) 217.02 (measured 2026-11-21, with the CI
    /// runner's fonts and the board's alike). On Linux this runs in
    /// hiwave-linux, which carries the Linux shaper.
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn the_initial_family_is_chromes_default_font() {
        let width = |family: &str| {
            TextShaper::new()
                .shape(
                    "Handgloves quick wizard 0123",
                    &FontFamilyChain::from_css_value(family),
                    FontWeight(400),
                    FontStyle::Normal,
                    FontStretch::Normal,
                    16.0,
                )
                .expect("shape")
                .metrics
                .width
        };
        for (family, chrome) in [
            (rustkit_css::INITIAL_FONT_FAMILY, 199.52),
            ("serif", 199.52),
            ("sans-serif", 217.02),
        ] {
            let w = width(family);
            assert!((w - chrome).abs() < 0.05, "{family}: {w}, Chrome {chrome}");
        }
    }

    /// Chrome's line box for a 16px line of Times, Helvetica or Courier on
    /// macOS is 18px: Blink adds 15% of the rounded ascent + descent to the
    /// ascent of exactly those three families. The font's own extents give
    /// 16. Times New Roman is 18 without the adjustment and must stay 18.
    #[test]
    #[cfg(target_os = "macos")]
    fn times_helvetica_and_courier_get_blinks_ascent_adjustment() {
        let line = |family: &str, size: f32| {
            let m = TextShaper::new()
                .shape(
                    "Handgloves",
                    &FontFamilyChain::from_css_value(family),
                    FontWeight(400),
                    FontStyle::Normal,
                    FontStretch::Normal,
                    size,
                )
                .expect("shape")
                .metrics;
            m.ascent.round() + m.descent.round() + m.leading.round()
        };
        for family in [
            "Times",
            "Helvetica",
            "Courier",
            "serif",
            "sans-serif",
            "monospace",
            "\"No Such Family 9f2c\"",
            "Times New Roman",
        ] {
            assert_eq!(line(family, 16.0), 18.0, "{family}");
        }
        // Menlo is 19 in Chrome and is not one of the three.
        assert_eq!(line("Menlo", 16.0), 19.0);
    }

    #[test]
    fn test_text_transform() {
        assert_eq!(
            apply_text_transform("hello world", TextTransform::Uppercase),
            "HELLO WORLD"
        );
        assert_eq!(
            apply_text_transform("HELLO WORLD", TextTransform::Lowercase),
            "hello world"
        );
        assert_eq!(
            apply_text_transform("hello world", TextTransform::Capitalize),
            "Hello World"
        );
        assert_eq!(
            apply_text_transform("hello world", TextTransform::None),
            "hello world"
        );
    }

    #[test]
    fn test_collapse_whitespace() {
        assert_eq!(
            collapse_whitespace("hello   world", WhiteSpace::Normal),
            "hello world"
        );
        assert_eq!(
            collapse_whitespace("hello   world", WhiteSpace::Pre),
            "hello   world"
        );
        assert_eq!(
            collapse_whitespace("hello\n\nworld", WhiteSpace::PreLine),
            "hello\n\nworld"
        );
    }

    #[test]
    fn test_line_height() {
        let metrics = TextMetrics::with_font_size(16.0);

        let normal = LineHeight::Normal;
        assert_eq!(normal.compute(16.0, &metrics), metrics.height);

        let number = LineHeight::Number(1.5);
        assert_eq!(number.compute(16.0, &metrics), 24.0);

        let length = LineHeight::Length(20.0);
        assert_eq!(length.compute(16.0, &metrics), 20.0);
    }

    #[test]
    fn test_text_metrics() {
        let metrics = TextMetrics::with_font_size(16.0);
        assert!(metrics.ascent > 0.0);
        assert!(metrics.descent > 0.0);
        assert!(metrics.height > 0.0);
        assert!(metrics.underline_thickness > 0.0);
    }

    #[test]
    fn test_text_decoration() {
        let decoration = TextDecoration::from_style(
            TextDecorationLine::UNDERLINE,
            Some(Color::from_rgb(255, 0, 0)),
            TextDecorationStyle::Solid,
            Length::Auto,
            16.0,
        );

        assert!(decoration.has_decorations());
        assert!(decoration.lines.underline);
        assert!(!decoration.lines.line_through);
    }

    /// Layout must MEASURE with the face paint draws. T-RED before n50:
    /// the resolver tried the bare family before "-Bold", so a 700 run on
    /// Georgia shaped with the regular face (same width as 400) while paint
    /// drew Georgia-Bold — the probe's h1 read 443px of overlapping ink vs
    /// Chrome's 508 for the bold row and 440 for the regular one.
    #[cfg(target_os = "macos")]
    #[test]
    fn bold_named_family_shapes_with_its_bold_face() {
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::from_css_value("Georgia, 'Times New Roman', serif");
        let width = |w: FontWeight, s: FontStyle| {
            shaper
                .shape(
                    "The Art of Typography",
                    &chain,
                    w,
                    s,
                    FontStretch::Normal,
                    44.0,
                )
                .unwrap()
                .metrics
                .width
        };
        let regular = width(FontWeight::NORMAL, FontStyle::Normal);
        let bold = width(FontWeight::BOLD, FontStyle::Normal);
        let italic = width(FontWeight::NORMAL, FontStyle::Italic);
        assert!(
            bold > regular * 1.10,
            "bold {bold} must be the wider face, regular {regular}"
        );
        assert!(
            (italic - regular).abs() > 0.5,
            "italic {italic} must be its own face, regular {regular}"
        );
        // The chain's face, not a substitute, on both sides.
        let font = TextShaper::create_ct_font_with_traits("Georgia", 44.0, 700, false).unwrap();
        assert_eq!(font.postscript_name(), "Georgia-Bold");
    }

    #[test]
    fn test_text_shaper_creation() {
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::sans_serif();
        let result = shaper.shape(
            "Hello",
            &chain,
            FontWeight::NORMAL,
            FontStyle::Normal,
            FontStretch::Normal,
            16.0,
        );
        assert!(result.is_ok());
        let run = result.unwrap();
        assert_eq!(run.text, "Hello");
        assert!(!run.glyphs.is_empty());
    }

    #[test]
    fn nbsp_survives_a_break_point() {
        // U+00A0 is White_Space to `char::is_whitespace` but NOT collapsible
        // document white space (css-text §4.1): the break-point skip must not
        // eat it. WPT line-break-anywhere-006 wraps "XXXX&nbsp;XXXX X X" in a
        // 4ch box as "XXXX" / "&nbsp;XXX" / ...; skipping the nbsp gave
        // "XXXX" / "XXXX" and re-flowed every later line.
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::new("monospace");
        let cell = |s: &str| {
            shaper
                .shape(s, &chain, FontWeight::NORMAL, FontStyle::Normal, FontStretch::Normal, 16.0)
                .unwrap()
                .metrics
                .width
        };
        let four = cell("XXXX");
        assert!(four > 0.0 && cell("XXXX\u{a0}") > four + 0.5, "monospace nbsp has an advance");
        let lines = shaper
            .wrap_text(
                "XXXX\u{a0}XXXX X X",
                &chain,
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontStretch::Normal,
                16.0,
                four + 0.5,
                CssWordBreak::BreakAll,
                CssOverflowWrap::Normal,
            )
            .unwrap();
        let texts: Vec<String> = lines
            .iter()
            .map(|l| l.runs.iter().map(|r| r.text.as_str()).collect::<String>())
            .collect();
        assert_eq!(texts.first().map(String::as_str), Some("XXXX"), "{texts:?}");
        assert!(
            texts.get(1).is_some_and(|t| t.starts_with('\u{a0}')),
            "the nbsp must start line 2, not vanish at the break: {texts:?}"
        );
    }

    fn face(family: &str, src: &str) -> FontFaceRule {
        FontFaceRule {
            family: family.to_string(),
            src: src.to_string(),
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            stretch: FontStretch::Normal,
            unicode_range: None,
            display: FontDisplay::Swap,
        }
    }

    #[test]
    fn test_font_loader() {
        let loader = FontLoader::new();
        let site = TopLevelSite::from_host("example.com");
        assert!(!loader.is_loaded(&site, "TestFont"));
        loader.queue_font_face(site, face("TestFont", "url(test.woff2)"));
        assert_eq!(loader.pending_count(), 1);
        assert_eq!(loader.take_pending().len(), 1);
        assert_eq!(loader.pending_count(), 0, "take_pending drains the queue");
    }

    #[test]
    fn a_loaded_face_is_visible_only_in_its_own_partition() {
        // THE PRIVACY PROPERTY on the read side: the slice handed to the
        // platform registry for site A must never carry a face site B loaded.
        let loader = FontLoader::new();
        let a = TopLevelSite::from_host("a.test");
        let b = TopLevelSite::from_host("b.test");
        let key = FontCacheKey::new(a.clone(), &face("Inter", "/i.woff2"));
        assert!(!loader.is_loaded_key(&key));
        loader.insert_loaded(key.clone(), vec![1, 2, 3]);
        assert!(loader.is_loaded_key(&key));
        assert!(loader.is_loaded(&a, "Inter"));
        assert!(!loader.is_loaded(&b, "Inter"));
        let faces_a = loader.faces_for(&a);
        assert_eq!(faces_a.len(), 1);
        assert_eq!(faces_a[0].family, "Inter");
        assert_eq!(faces_a[0].weight, 400);
        assert!(!faces_a[0].italic);
        assert_eq!(*faces_a[0].data, vec![1, 2, 3]);
        assert!(loader.faces_for(&b).is_empty());
    }

    #[test]
    fn a_failed_face_stays_failed_until_it_loads() {
        let loader = FontLoader::new();
        let site = TopLevelSite::from_host("example.com");
        let key = FontCacheKey::new(site, &face("Dead", "/dead.ttf"));
        assert!(!loader.is_failed(&key));
        loader.mark_failed(key.clone());
        assert!(loader.is_failed(&key), "a dead source is remembered, not retried every relayout");
        loader.insert_loaded(key.clone(), vec![0]);
        assert!(!loader.is_failed(&key), "a later successful load clears the failure");
    }

    #[test]
    fn faces_for_is_deterministically_ordered() {
        // The engine tags the installed set by partition + count; if the
        // order wandered between calls the registry would re-parse every
        // font file on every relayout.
        let loader = FontLoader::new();
        let site = TopLevelSite::from_host("example.com");
        for name in ["Zeta", "Alpha", "Mid"] {
            loader.insert_loaded(FontCacheKey::new(site.clone(), &face(name, "/x.ttf")), vec![]);
        }
        let names: Vec<String> = loader.faces_for(&site).into_iter().map(|f| f.family).collect();
        assert_eq!(names, vec!["Alpha", "Mid", "Zeta"]);
    }

    #[test]
    fn the_same_face_queued_from_two_sites_is_two_entries() {
        // THE PRIVACY PROPERTY. If these collapsed to one entry, site B could
        // time its own load to learn that site A had already fetched the font
        // -- the cross-site oracle this partitioning exists to prevent.
        let loader = FontLoader::new();
        loader.queue_font_face(TopLevelSite::from_host("a.test"), face("Inter", "/i.woff2"));
        loader.queue_font_face(TopLevelSite::from_host("b.test"), face("Inter", "/i.woff2"));
        assert_eq!(
            loader.pending_count(),
            2,
            "identical faces from different sites must not share a cache slot"
        );
    }

    #[test]
    fn a_partition_key_is_host_case_insensitive() {
        // DNS is case-insensitive, so EXAMPLE.com is the SAME site. Treating
        // it as a separate partition would be a cache miss wearing the costume
        // of a security boundary.
        assert_eq!(
            TopLevelSite::from_host("EXAMPLE.com"),
            TopLevelSite::from_host("example.com")
        );
    }

    #[test]
    fn subdomains_get_separate_partitions() {
        // Documents the DEVIATION from the eTLD+1 pin: host-keying is STRICTLY
        // TIGHTER. When this upgrades to a Public Suffix List lookup, THIS test
        // is the one that must change, and changing it is a deliberate
        // loosening rather than an accident.
        assert_ne!(
            TopLevelSite::from_host("a.example.com"),
            TopLevelSite::from_host("b.example.com")
        );
    }

    #[test]
    fn the_opaque_partition_is_nobody_elses() {
        // Built-in pages must never be usable as a cross-site oracle, so they
        // get their own bucket rather than a shared default.
        let opaque = TopLevelSite::opaque();
        assert_ne!(opaque, TopLevelSite::from_host(""));
        assert_ne!(opaque, TopLevelSite::from_host("opaque"));
    }

    #[test]
    fn face_identity_includes_more_than_the_family() {
        // One family ships as many files. Keying on family alone would serve
        // the regular weight where bold was asked for.
        let site = TopLevelSite::from_host("example.com");
        let regular = face("Inter", "/inter-regular.woff2");
        let mut bold = face("Inter", "/inter-bold.woff2");
        bold.weight = FontWeight::BOLD;
        assert_ne!(
            FontCacheKey::new(site.clone(), &regular),
            FontCacheKey::new(site, &bold)
        );
    }

    #[test]
    fn test_empty_text_shaping() {
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::sans_serif();
        let result = shaper.shape(
            "",
            &chain,
            FontWeight::NORMAL,
            FontStyle::Normal,
            FontStretch::Normal,
            16.0,
        );
        assert!(result.is_ok());
        let run = result.unwrap();
        assert!(run.glyphs.is_empty());
    }

    #[test]
    fn test_text_direction_conversions() {
        use rustkit_css::Direction as CssDirection;
        use rustkit_text::bidi::Direction as BidiDirection;

        // From CSS
        assert_eq!(
            TextDirection::from_css(CssDirection::Ltr),
            TextDirection::Ltr
        );
        assert_eq!(
            TextDirection::from_css(CssDirection::Rtl),
            TextDirection::Rtl
        );

        // From bidi
        assert_eq!(
            TextDirection::from_bidi(BidiDirection::Ltr),
            TextDirection::Ltr
        );
        assert_eq!(
            TextDirection::from_bidi(BidiDirection::Rtl),
            TextDirection::Rtl
        );

        // To bidi
        assert_eq!(TextDirection::Ltr.to_bidi(), BidiDirection::Ltr);
        assert_eq!(TextDirection::Rtl.to_bidi(), BidiDirection::Rtl);

        // Helper methods
        assert!(TextDirection::Ltr.is_ltr());
        assert!(!TextDirection::Ltr.is_rtl());
        assert!(TextDirection::Rtl.is_rtl());
        assert!(!TextDirection::Rtl.is_ltr());

        // Default
        assert_eq!(TextDirection::default(), TextDirection::Ltr);
    }

    #[test]
    fn test_shape_with_bidi_empty() {
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::sans_serif();
        let result = shaper.shape_with_bidi(
            "",
            &chain,
            FontWeight::NORMAL,
            FontStyle::Normal,
            FontStretch::Normal,
            16.0,
            None,
        );
        assert!(result.is_ok());
        assert!(result.unwrap().is_empty());
    }

    #[test]
    fn test_shape_with_bidi_ltr() {
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::sans_serif();
        let result = shaper.shape_with_bidi(
            "Hello, world!",
            &chain,
            FontWeight::NORMAL,
            FontStyle::Normal,
            FontStretch::Normal,
            16.0,
            None,
        );
        assert!(result.is_ok());
        let runs = result.unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].direction, TextDirection::Ltr);
        assert_eq!(runs[0].text, "Hello, world!");
    }

    #[test]
    fn test_shape_with_bidi_rtl() {
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::sans_serif();
        // Hebrew: "shalom" (שלום)
        let result = shaper.shape_with_bidi(
            "\u{05E9}\u{05DC}\u{05D5}\u{05DD}",
            &chain,
            FontWeight::NORMAL,
            FontStyle::Normal,
            FontStretch::Normal,
            16.0,
            None,
        );
        assert!(result.is_ok());
        let runs = result.unwrap();
        // Pure RTL text should produce a single RTL run
        assert!(!runs.is_empty());
    }

    #[test]
    fn test_shape_with_bidi_mixed() {
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::sans_serif();
        // Mixed: "Hello שלום world"
        let result = shaper.shape_with_bidi(
            "Hello \u{05E9}\u{05DC}\u{05D5}\u{05DD} world",
            &chain,
            FontWeight::NORMAL,
            FontStyle::Normal,
            FontStretch::Normal,
            16.0,
            None,
        );
        assert!(result.is_ok());
        let runs = result.unwrap();
        // Mixed text should produce multiple runs
        assert!(
            runs.len() >= 2,
            "Expected multiple runs for mixed text, got {}",
            runs.len()
        );
    }

    #[test]
    fn test_shape_with_css_direction() {
        use rustkit_css::Direction as CssDirection;

        let shaper = TextShaper::new();
        let chain = FontFamilyChain::sans_serif();
        let result = shaper.shape_with_css_direction(
            "Hello",
            &chain,
            FontWeight::NORMAL,
            FontStyle::Normal,
            FontStretch::Normal,
            16.0,
            CssDirection::Ltr,
        );
        assert!(result.is_ok());
        let runs = result.unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].direction, TextDirection::Ltr);
    }

    #[test]
    fn test_shaped_run_direction_field() {
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::sans_serif();
        let result = shaper.shape(
            "Test",
            &chain,
            FontWeight::NORMAL,
            FontStyle::Normal,
            FontStretch::Normal,
            16.0,
        );
        assert!(result.is_ok());
        let run = result.unwrap();
        // Default shape() should produce LTR direction
        assert_eq!(run.direction, TextDirection::Ltr);
    }

    #[test]
    fn test_wrap_text_empty() {
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::sans_serif();
        let result = shaper.wrap_text(
            "",
            &chain,
            FontWeight::NORMAL,
            FontStyle::Normal,
            FontStretch::Normal,
            16.0,
            200.0,
            CssWordBreak::Normal,
            CssOverflowWrap::Normal,
        );
        assert!(result.is_ok());
        assert!(result.unwrap().is_empty());
    }

    /// WPT line-break-anywhere-005: under `white-space: break-spaces` a
    /// preserved space at a soft break starts the next line (`X XX` /
    /// ` XX ` / `X XX` / ` X`); the collapsible-white-space rule that eats
    /// it re-flows every later line (`X XX` / `XX X` / `XX X`). Monospace so
    /// every 4-character line has the same advance; `break-all` stands in
    /// for `line-break: anywhere` (the layout crate maps it the same way).
    #[test]
    fn pre_wrap_leading_space_is_a_break_and_hangs_on_its_own_line() {
        // WPT overflow-wrap-anywhere-004: ` XXXXX ` in a 5ch pre-wrap box —
        // the leading space is a soft break opportunity and the word must
        // not be broken: line 1 is the space alone, line 2 is the word.
        // (n49's hanging-space fit test first skipped the space-only prefix
        // as "nothing to measure" and broke the word instead.)
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::monospace();
        let five = shaper
            .shape(
                "XXXXX",
                &chain,
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontStretch::Normal,
                20.0,
            )
            .expect("shape")
            .metrics
            .width;
        let lines: Vec<String> = shaper
            .wrap_text_white_space(
                " XXXXX ",
                &chain,
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontStretch::Normal,
                20.0,
                five * 1.01,
                CssWordBreak::Normal,
                CssOverflowWrap::Anywhere,
                rustkit_css::WhiteSpace::PreWrap,
            )
            .expect("wrap")
            .iter()
            .map(|l| l.text())
            .collect();
        assert_eq!(lines.len(), 2, "space line + word line, got {lines:?}");
        assert_eq!(
            lines[0].trim_end(),
            "",
            "line 1 is the hanging leading space: {lines:?}"
        );
        assert!(
            lines[1].starts_with("XXXXX"),
            "line 2 is the unbroken word: {lines:?}"
        );
    }

    #[test]
    fn test_wrap_break_spaces_keeps_the_space_at_a_soft_break() {
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::monospace();
        let four_chars = shaper
            .shape(
                "X XX",
                &chain,
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontStretch::Normal,
                20.0,
            )
            .expect("shape")
            .metrics
            .width;
        let wrap = |white_space: rustkit_css::WhiteSpace| -> Vec<String> {
            shaper
                .wrap_text_white_space(
                    "X XX XX X XX X",
                    &chain,
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                    FontStretch::Normal,
                    20.0,
                    four_chars * 1.01,
                    CssWordBreak::BreakAll,
                    CssOverflowWrap::Normal,
                    white_space,
                )
                .expect("wrap")
                .iter()
                .map(|l| l.text())
                .collect()
        };
        assert_eq!(
            wrap(rustkit_css::WhiteSpace::BreakSpaces),
            ["X XX", " XX ", "X XX", " X"]
        );
        // The collapsible default HANGS the space at the break (§4.1.3):
        // it stays in the line's text (paint skips it, consumers trim it)
        // but never decides the fit — the line's width is its ink. Before
        // n49 the fit test measured the space, so the break landed before
        // it and every line was one word short whenever ink fit and ink +
        // space did not.
        let normal = wrap(rustkit_css::WhiteSpace::Normal);
        assert_eq!(normal, ["X XX ", "XX X ", "XX X"]);
        let widths: Vec<f32> = shaper
            .wrap_text_white_space(
                "X XX XX X XX X",
                &chain,
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontStretch::Normal,
                20.0,
                four_chars * 1.01,
                CssWordBreak::BreakAll,
                CssOverflowWrap::Normal,
                rustkit_css::WhiteSpace::Normal,
            )
            .expect("wrap")
            .iter()
            .map(|l| l.width)
            .collect();
        for (t, w) in normal.iter().zip(&widths) {
            assert!(
                *w <= four_chars * 1.01 + 0.01,
                "line {t:?} width {w} must be its ink (four chars = {four_chars})"
            );
        }
    }

    #[test]
    fn test_wrap_text_single_line() {
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::sans_serif();
        let result = shaper.wrap_text(
            "Hello",
            &chain,
            FontWeight::NORMAL,
            FontStyle::Normal,
            FontStretch::Normal,
            16.0,
            1000.0, // Very wide, should fit on one line
            CssWordBreak::Normal,
            CssOverflowWrap::Normal,
        );
        assert!(result.is_ok());
        let lines = result.unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text(), "Hello");
    }

    /// A line whose measured width comes back a few ulps under its own
    /// max-content width (f32 round trips through padding and flex sizing)
    /// must not wrap. Chrome's LayoutUnit hides this; FIT_EPSILON does here.
    #[test]
    fn text_that_measures_its_own_width_does_not_wrap_on_an_ulp() {
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::sans_serif();
        let text = "to right Pink-Blue";
        let measured = shaper
            .shape(text, &chain, FontWeight::NORMAL, FontStyle::Normal, FontStretch::Normal, 16.0)
            .unwrap()
            .metrics
            .width;
        // Two ulps below: what `(w + 24.0) - 24.0` can hand back for w in
        // [64, 128) when the sum crosses 128.
        let a_hair_under = measured - 2.0 * f32::EPSILON * measured;
        assert!(a_hair_under < measured);
        let lines = shaper
            .wrap_text(
                text,
                &chain,
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontStretch::Normal,
                16.0,
                a_hair_under,
                CssWordBreak::Normal,
                CssOverflowWrap::Normal,
            )
            .unwrap();
        assert_eq!(lines.len(), 1, "wrapped on an ulp: {:?}", lines.iter().map(|l| l.width).collect::<Vec<_>>());
        // And a real shortfall still wraps.
        let lines = shaper
            .wrap_text(
                text,
                &chain,
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontStretch::Normal,
                16.0,
                measured - 1.0,
                CssWordBreak::Normal,
                CssOverflowWrap::Normal,
            )
            .unwrap();
        assert_eq!(lines.len(), 2);
    }

    /// The primary face has no emoji glyph; the advance must be the one
    /// Chrome uses (Segoe UI Emoji's), and a variation selector takes no
    /// space. Otherwise the renderer paints the emoji from Segoe UI Emoji
    /// centred on the wrong width.
    ///
    /// Chrome for Testing 148.0.7778.216 win64 at 48px sans-serif
    /// (CSS.getPlatformFontsForNode + the span's width): U+1F3D4 alone and
    /// with U+FE0E is Segoe UI Symbol, 48.00 (no Emoji_Presentation); with
    /// U+FE0F it is Segoe UI Emoji, 65.906, as are U+1F305 and U+1F30A; and
    /// `a` + U+FE0F is `a` (26.703). This test used to expect the bare
    /// mountain in Segoe UI Emoji too.
    #[cfg(windows)]
    #[test]
    fn emoji_take_the_emoji_faces_advance_and_selectors_take_none() {
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::sans_serif();
        let w = |t: &str| {
            shaper
                .shape(t, &chain, FontWeight::NORMAL, FontStyle::Normal, FontStretch::Normal, 48.0)
                .unwrap()
                .metrics
                .width
        };
        let close = |got: f32, chrome: f32, what: &str| {
            assert!((got - chrome).abs() < 0.02, "{what}: RustKit {got}, Chrome {chrome}");
        };
        close(w("\u{1F3D4}"), 48.0, "mountain, text presentation");
        close(w("\u{1F3D4}\u{FE0E}"), 48.0, "mountain + FE0E");
        close(w("\u{1F3D4}\u{FE0F}"), 65.906, "mountain + FE0F");
        close(w("\u{1F305}"), 65.906, "sunrise");
        assert_eq!(w("\u{1F3D4}\u{FE0F}"), w("\u{1F305}"), "FE0F adds nothing to the emoji's advance");
        assert_eq!(w("a\u{FE0F}"), w("a"));
        assert_eq!(w("\u{1F305}"), w("\u{1F30A}"), "emoji share the face's advance");
    }

    /// A symbol WITHOUT Emoji_Presentation that the primary face lacks is drawn
    /// from a TEXT face, as Chrome's DirectWrite fallback does (Segoe UI
    /// Symbol), and only an Emoji_Presentation character (or one U+FE0F turns
    /// into an emoji) takes Segoe UI Emoji. Chrome for Testing 148.0.7778.216
    /// win64, the chrome board's icons at 14px (CSS.getPlatformFontsForNode +
    /// the span's width): U+1F6E1 Segoe UI Symbol 14.00, U+2699 Segoe UI Symbol
    /// 11.81, U+2B07 Segoe UI Symbol 7.66, U+1F50D Segoe UI Emoji 19.23.
    /// RustKit gave all four Segoe UI Emoji's 19.22.
    #[cfg(windows)]
    #[test]
    fn a_text_presentation_symbol_takes_a_text_face_not_segoe_ui_emoji() {
        use rustkit_text::GlyphFace;
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::new("Arial");
        let one = |t: &str| {
            let run = shaper
                .shape(t, &chain, FontWeight::NORMAL, FontStyle::Normal, FontStretch::Normal, 14.0)
                .unwrap();
            (run.metrics.width, run.glyphs[0].face)
        };
        for (text, chrome, emoji) in [
            ("\u{1F6E1}", 14.00, false),
            ("\u{2699}", 11.8125, false),
            ("\u{2B07}", 7.65625, false),
            ("\u{1F50D}", 19.234375, true),
        ] {
            let (width, face) = one(text);
            assert!((width - chrome).abs() < 0.02, "{text:?}: RustKit {width}, Chrome {chrome}");
            assert_eq!(face, GlyphFace::Fallback { emoji }, "{text:?}");
        }
        // U+FE0F asks for the emoji presentation of a character that has one.
        let (_, gear_emoji) = one("\u{2699}\u{FE0F}");
        assert_eq!(gear_emoji, GlyphFace::Fallback { emoji: true });
    }

    /// A run that draws characters from a fallback face unites that face's
    /// extents into its line (`unite_fallback_extents`), as Chrome does on
    /// Windows. Chrome for Testing 148.0.7778.216 win64, a `<div>` of the
    /// text (CSS.getPlatformFontsForNode names the faces): Arial 14px "Plain
    /// text" 16; with U+1F6E1 (Segoe UI Symbol) or U+1F50D (Segoe UI Emoji)
    /// 19; Arial 12px with U+2B07 16 (plain 14); Arial 16px with U+1F4F1 21
    /// (plain 18). The Segoe faces' ascent and descent rounded, united with
    /// Arial's. RustKit kept Arial's line (16 / 14 / 18).
    #[cfg(windows)]
    #[test]
    fn a_run_drawn_partly_from_a_fallback_face_unites_its_extents() {
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::new("Arial");
        // The run's `normal` line: ascent + descent + its line gap (a united
        // run carries none), rounded, as Chrome's line box is (Arial 16px
        // plain: 14.48 + 3.39 + 0.52 = 18.4, Chrome 18).
        let line = |t: &str, size: f32| {
            let m = shaper
                .shape(t, &chain, FontWeight::NORMAL, FontStyle::Normal, FontStretch::Normal, size)
                .unwrap()
                .metrics;
            (m.ascent + m.descent + m.leading).round()
        };
        for (text, size, chrome) in [
            ("Plain text", 14.0, 16.0),
            ("\u{1F6E1} Shield", 14.0, 19.0),
            ("\u{2699} Gear", 14.0, 19.0),
            ("\u{1F50D} Search", 14.0, 19.0),
            ("Plain text", 12.0, 14.0),
            ("\u{2B07} Down", 12.0, 16.0),
            ("Plain text", 16.0, 18.0),
            ("\u{1F4F1} Share", 16.0, 21.0),
        ] {
            assert_eq!(line(text, size), chrome, "{text:?} at {size}px");
        }
    }

    /// A character the primary face lacks and the emoji path does not take is
    /// drawn from the face DirectWrite's system font fallback maps it to, as
    /// Chrome does: Chrome for Testing 148.0.7778.216 win64 draws U+25BE / U+25B8
    /// / U+21BB (the chrome page's workspace expander and reload) from Cambria
    /// Math (CSS.getPlatformFontsForNode). Under a Segoe UI primary its advance
    /// is 10.00 at 12px, 8.36 at 10px, 13.00 at 16px (RustKit took Segoe UI's
    /// .notdef: 7.75, 6.46, 10.33), and its rounded typo extents (USE_TYPO_METRICS)
    /// lift the `normal` line: 12px 16 -> 17, 10px 14 -> 14, 16px 21 -> 23.
    #[cfg(windows)]
    #[test]
    fn a_missing_glyph_outside_the_emoji_path_takes_the_system_fallback_face() {
        use rustkit_text::GlyphFace;
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::new("Segoe UI");
        let run = |t: &str, size: f32| {
            shaper
                .shape(t, &chain, FontWeight::NORMAL, FontStyle::Normal, FontStretch::Normal, size)
                .unwrap()
        };
        for (text, size, width, line) in [
            ("\u{25BE}", 12.0, 10.0, 17.0),
            ("\u{25B8}", 12.0, 10.0, 17.0),
            ("\u{25BE}", 10.0, 8.36, 14.0),
            ("\u{21BB}", 16.0, 13.0, 23.0),
        ] {
            let shaped = run(text, size);
            let w = shaped.metrics.width;
            assert!((w - width).abs() < 0.02, "{text:?} at {size}px: RustKit {w}, Chrome {width}");
            assert_eq!(shaped.glyphs[0].face, GlyphFace::Fallback { emoji: false }, "{text:?}");
            let m = &shaped.metrics;
            let got = (m.ascent + m.descent + m.leading).round();
            assert_eq!(got, line, "{text:?} at {size}px line");
        }
    }

    /// Windows runs are kerned as Chrome kerns them: HarfBuzz applies the
    /// face's GPOS `kern` pairs. Chrome for Testing 148 win64, canvas
    /// `measureText` (the DOM agrees to a LayoutUnit): "Tools" in 13px Segoe UI
    /// Semibold is 30.437 (its nominal advances sum to 31.700; RustKit gave
    /// that, and the chrome board's right-sidebar title came out 1.26px wide),
    /// Times New Roman "AVAWAY" at 16px is 64.227 (72.875 nominal). Regular
    /// Segoe UI's GPOS pairs are not its legacy `kern` table's ("Tools" 29.440;
    /// the table gives 29.371). Consolas has no kerning, and Chrome's widths
    /// show no ligature changing an advance ("office fifty").
    #[cfg(windows)]
    #[test]
    fn windows_runs_are_kerned_as_chrome_kerns_them() {
        let shaper = TextShaper::new();
        for (family, weight, size, text, chrome) in [
            ("Segoe UI", 600, 13.0, "Tools", 30.437),
            ("Segoe UI", 400, 13.0, "Tools", 29.440),
            ("Segoe UI", 400, 11.0, "Recent Downloads", 89.993),
            ("Arial", 700, 11.0, "HiWave", 39.327),
            ("Arial", 400, 16.0, "AVAWAY", 63.711),
            ("Times New Roman", 400, 16.0, "AVAWAY", 64.227),
            ("Consolas", 400, 16.0, "AVAWAY", 52.781),
            ("Segoe UI", 400, 16.0, "office fifty", 70.461),
        ] {
            let chain = FontFamilyChain::new(family);
            let run = shaper
                .shape(text, &chain, FontWeight(weight), FontStyle::Normal, FontStretch::Normal, size)
                .unwrap();
            let w = run.metrics.width;
            assert!(
                (w - chrome).abs() < 0.01,
                "{family} {weight} {size}px {text:?}: RustKit {w}, Chrome {chrome}"
            );
            let sum: f32 = run.glyphs.iter().map(|g| g.advance).sum();
            assert!((sum - w).abs() < 0.001, "{text:?}: the glyph advances carry the kerning");
        }
    }

    #[test]
    fn test_wrap_text_multiple_lines() {
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::sans_serif();
        let result = shaper.wrap_text(
            "Hello world this is a test",
            &chain,
            FontWeight::NORMAL,
            FontStyle::Normal,
            FontStretch::Normal,
            16.0,
            80.0, // Narrow width to force wrapping
            CssWordBreak::Normal,
            CssOverflowWrap::Normal,
        );
        assert!(result.is_ok());
        let lines = result.unwrap();
        // Should have multiple lines due to narrow width
        assert!(
            lines.len() > 1,
            "Expected multiple lines, got {}",
            lines.len()
        );
    }

    #[test]
    fn test_wrap_text_with_newlines() {
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::sans_serif();
        let result = shaper.wrap_text(
            "Line1\nLine2",
            &chain,
            FontWeight::NORMAL,
            FontStyle::Normal,
            FontStretch::Normal,
            16.0,
            1000.0,
            CssWordBreak::Normal,
            CssOverflowWrap::Normal,
        );
        assert!(result.is_ok());
        let lines = result.unwrap();
        // Should have at least 2 lines due to newline
        assert!(
            lines.len() >= 2,
            "Expected at least 2 lines for text with newline"
        );
    }

    #[test]
    fn test_wrap_text_break_all() {
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::sans_serif();
        // With break-all, should be able to break mid-word
        let result = shaper.wrap_text(
            "Supercalifragilisticexpialidocious",
            &chain,
            FontWeight::NORMAL,
            FontStyle::Normal,
            FontStretch::Normal,
            16.0,
            50.0, // Very narrow
            CssWordBreak::BreakAll,
            CssOverflowWrap::Normal,
        );
        assert!(result.is_ok());
        let lines = result.unwrap();
        // Should break the long word
        assert!(lines.len() > 1, "Expected word to be broken with break-all");
    }

    #[test]
    fn test_wrapped_line_properties() {
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::sans_serif();
        let result = shaper.wrap_text(
            "Test",
            &chain,
            FontWeight::NORMAL,
            FontStyle::Normal,
            FontStretch::Normal,
            16.0,
            1000.0,
            CssWordBreak::Normal,
            CssOverflowWrap::Normal,
        );
        assert!(result.is_ok());
        let lines = result.unwrap();
        assert_eq!(lines.len(), 1);

        let line = &lines[0];
        assert!(line.width > 0.0);
        assert!(line.height() > 0.0);
        assert!(line.ascent() > 0.0);
        assert!(!line.is_empty());
        assert_eq!(line.start_offset, 0);
        assert_eq!(line.end_offset, 4);
    }
}

/// LAT12: the shape memo and its `font-size: 0` guard are the same on every
/// platform (they used to wrap only the macOS shape). Nothing here is gated on
/// a platform.
#[cfg(test)]
mod shape_memo_tests {
    use super::*;

    fn shape(shaper: &TextShaper, text: &str, weight: u16, size: f32) -> ShapedRun {
        shaper
            .shape(
                text,
                &FontFamilyChain::from_css_value("sans-serif"),
                FontWeight(weight),
                FontStyle::Normal,
                FontStretch::Normal,
                size,
            )
            .expect("shape")
    }

    fn misses() -> usize {
        MISSES.with(|c| c.get())
    }

    #[test]
    fn font_size_zero_shapes_to_nothing() {
        let run = shape(&TextShaper::new(), "hidden", 400, 0.0);
        assert!(run.glyphs.is_empty());
        assert_eq!((run.font_size, run.width()), (0.0, 0.0));
        assert_eq!(run.text, "hidden");
    }

    #[test]
    fn a_repeat_is_a_hit_and_agrees_with_the_uncached_measure() {
        let shaper = TextShaper::new();
        // The web-font generation is process-wide and other tests install
        // sets on their own threads: only judge a hit when it held still.
        // Each attempt shapes its own text, so a retry can never be answered
        // by the entry an earlier (discarded) attempt left in the memo.
        let mut judged = None;
        for attempt in 0..20 {
            let text = format!("Handgloves quick wizard memo {attempt}");
            let text = text.as_str();
            let generation = rustkit_text::webfonts::generation();
            let first = shape(&shaper, text, 400, 16.0);
            let before = misses();
            let again = shape(&shaper, text, 400, 16.0);
            if rustkit_text::webfonts::generation() == generation {
                assert_eq!(misses(), before, "a repeat is served from the memo");
                assert_eq!(
                    (first.width().to_bits(), first.glyphs.len()),
                    (again.width().to_bits(), again.glyphs.len())
                );
                judged = Some(attempt);
                break;
            }
        }
        let attempt = judged.expect("the web-font generation never held still");
        let text = format!("Handgloves quick wizard memo {attempt}");
        let text = text.as_str();
        let uncached = shaper
            .shape_uncached(
                text,
                &FontFamilyChain::from_css_value("sans-serif"),
                FontWeight(400),
                FontStyle::Normal,
                FontStretch::Normal,
                16.0,
            )
            .expect("shape");
        assert_eq!(
            shape(&shaper, text, 400, 16.0).width().to_bits(),
            uncached.width().to_bits(),
            "the memo returns what the measure returns"
        );
        // A different size is its own entry, never answered from the 16px one.
        let before = misses();
        let big = shape(&shaper, text, 400, 32.0);
        assert!(misses() > before, "a new size is shaped");
        assert!(big.width() > uncached.width() * 1.5);
    }

    #[test]
    fn a_new_web_font_set_empties_the_memo() {
        let shaper = TextShaper::new();
        let text = "generation probe text";
        let _ = shape(&shaper, text, 400, 15.0);
        let before = misses();
        let generation = rustkit_text::webfonts::generation();
        // Bumps the generation where a web-font registry exists (macOS, Linux and
        // Windows); elsewhere it installs nothing and the generation holds still.
        rustkit_text::webfonts::install("lat12-shape-memo-probe", &[]);
        let changed = rustkit_text::webfonts::generation() != generation;
        let _ = shape(&shaper, text, 400, 15.0);
        if changed {
            assert!(misses() > before, "re-shaped after the set changed");
        } else {
            assert_eq!(misses(), before, "no change to the set: still a hit");
        }
        let has_registry = cfg!(any(target_os = "macos", target_os = "linux", windows));
        assert_eq!(changed, has_registry);
    }
}

/// The generic families resolve to Chrome's faces on Windows (Chrome 157 on Windows 11, by
/// width: sans-serif = Arial, serif = Times New Roman, monospace = Consolas, cursive = Comic Sans
/// MS, fantasy = Impact, system-ui = Segoe UI).
#[cfg(all(test, windows))]
mod windows_generic_family_tests {
    use super::*;

    #[test]
    fn generic_families_resolve_to_chromes_windows_faces() {
        for (css, postscript) in [
            ("sans-serif", "ArialMT"),
            ("serif", "TimesNewRomanPSMT"),
            ("monospace", "Consolas"),
            ("cursive", "ComicSansMS"),
            ("fantasy", "Impact"),
            ("system-ui", "SegoeUI"),
        ] {
            let chain = FontFamilyChain::from_css_value(css);
            let resolved = resolve_windows_face(&chain, FontWeight(400), FontStyle::Normal, FontStretch::Normal)
                .map(|(_, _, ps)| ps);
            assert_eq!(resolved.as_deref(), Some(postscript), "`{css}` resolves to {resolved:?} (chain {chain:?})");
        }
    }
}

#[cfg(test)]
mod mid_line_zero_width_tests {
    use super::*;

    fn wrap(mid_line: bool) -> Vec<String> {
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::sans_serif();
        let f = if mid_line {
            TextShaper::wrap_text_mid_line
        } else {
            TextShaper::wrap_text_with_first_line
        };
        f(
            &shaper,
            "def",
            &chain,
            FontWeight::NORMAL,
            FontStyle::Normal,
            FontStretch::Normal,
            32.0,
            0.0,
            0.0,
            CssWordBreak::BreakAll,
            CssOverflowWrap::Normal,
        )
        .expect("wraps")
        .iter()
        .map(|l| l.text())
        .collect()
    }

    #[test]
    fn a_mid_line_run_with_no_room_starts_on_the_next_line_box() {
        // WPT break-boundary-2-chars-001: `def` follows a `pre` span on a
        // zero-wide line. Nothing fits the remainder, so the run's first line
        // is EMPTY (closes the open line) and the graphemes go one per line.
        // The old `first < max` proxy saw 0 < 0 == false and glued `d` onto
        // the span's line.
        assert_eq!(wrap(true), ["", "d", "e", "f"]);
    }

    #[test]
    fn the_legacy_entry_keeps_its_first_lt_max_proxy() {
        // Callers that do not know the cursor position keep the old reading:
        // equal budgets mean "not mid-line", so no empty leading line.
        assert_eq!(wrap(false), ["d", "e", "f"]);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod measure_side_font_chain_tests {
    use super::*;

    fn width(chain_css: &str) -> f32 {
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::from_css_value(chain_css);
        shaper
            .shape("0000", &chain, FontWeight::NORMAL, FontStyle::Normal, FontStretch::Normal, 16.0)
            .expect("shapes")
            .metrics
            .width
    }

    /// Core Text hands back a substitute for a name it does not have. Paint
    /// (`named_font`, #164) walks past it; MEASURE must too, or a page
    /// naming a missing family ahead of Menlo lays text out at Helvetica's
    /// advances and paints it in Menlo. T-RED: with `new_from_name` trusted
    /// as installed, the first width is Helvetica's "0000" (≈35.6px), not
    /// Menlo's (≈38.5px).
    #[test]
    fn measure_walks_past_an_uninstalled_family_like_paint_does() {
        let walked = width("No Such Face n34, Menlo");
        let menlo = width("Menlo");
        let helvetica = width("Helvetica");
        assert_ne!(menlo, helvetica, "probe fonts must differ for this test to discriminate");
        assert_eq!(walked, menlo, "missing family must be skipped at measure time");
    }

    /// Pair kerning reaches the advances. Chrome's h1 "CSS Specificity Test"
    /// (32px bold system-ui) is 300.03px kerned. The nominal advances sum to
    /// 303.70, which was every micro case's h1 drift before n64.
    #[test]
    fn runs_are_kerned_like_a_core_text_line() {
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::from_css_value("system-ui");
        let shape = |t: &str| {
            shaper
                .shape(t, &chain, FontWeight::BOLD, FontStyle::Normal, FontStretch::Normal, 32.0)
                .expect("shapes")
        };
        let run = shape("CSS Specificity Test");
        let nominal: f32 = "CSS Specificity Test"
            .chars()
            .map(|c| shape(&c.to_string()).metrics.width)
            .sum();
        assert!(
            (run.metrics.width - 300.03).abs() < 0.5,
            "kerned run {} (nominal {nominal})",
            run.metrics.width
        );
        assert!(nominal - run.metrics.width > 3.0);
        // Advances still sum to the run width, one per char (advance contract).
        let sum: f32 = run.glyphs.iter().map(|g| g.advance).sum();
        assert!((sum - run.metrics.width).abs() < 0.01);
        assert_eq!(run.glyphs.len(), "CSS Specificity Test".chars().count());
    }
}

#[cfg(all(test, target_os = "macos"))]
mod font_resolve_tests {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        /// Uncached font resolutions on this thread.
        pub(super) static RESOLUTIONS: Cell<usize> = const { Cell::new(0) };
        /// Uncached shapes on this thread.
        pub(super) static SHAPES: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn rewrapping_the_same_text_shapes_nothing_new() {
        // Every flex measuring pass re-wraps its text. The second wrap of
        // the same paragraph at the same width must come from the memo and
        // give the same lines.
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::new("Helvetica");
        let text = (0..60).map(|i| format!("w{}rd", "o".repeat(i % 7))).collect::<Vec<_>>().join(" ");
        let wrap = || {
            shaper
                .wrap_text(
                    &text,
                    &chain,
                    FontWeight(400),
                    FontStyle::Normal,
                    FontStretch::Normal,
                    16.0,
                    300.0,
                    CssWordBreak::Normal,
                    CssOverflowWrap::Normal,
                )
                .unwrap()
        };
        let first = wrap();
        let before = SHAPES.with(Cell::get);
        let second = wrap();
        // 0; a few more if another test's web-font install bumps the
        // generation mid-wrap.
        let shaped = SHAPES.with(Cell::get) - before;
        assert!(shaped <= 8, "{shaped} new shapes re-wrapping the same text");
        assert!(first.len() > 3);
        let offsets = |lines: &[WrappedLine]| {
            lines
                .iter()
                .map(|l| (l.start_offset, l.end_offset, l.width.to_bits()))
                .collect::<Vec<_>>()
        };
        assert_eq!(offsets(&first), offsets(&second));
    }

    #[test]
    fn a_new_web_font_set_invalidates_shaped_runs() {
        // The shaped-text memo's rule. A word of a system face is the word store's, which another
        // family's set does not change (word_shape_cache_tests covers its rule).
        WORD_SHAPING_OFF.with(|off| off.set(true));
        let chain = FontFamilyChain::new("Helvetica");
        let shape = || {
            TextShaper::new()
                .shape("memo", &chain, FontWeight(400), FontStyle::Normal, FontStretch::Normal, 16.0)
                .unwrap()
        };
        // Other tests install web-font sets on their own threads, and the
        // generation is process-wide: only judge a hit when it held still.
        let mut judged = false;
        for _ in 0..20 {
            let generation = rustkit_text::webfonts::generation();
            shape();
            let before = SHAPES.with(Cell::get);
            shape();
            if rustkit_text::webfonts::generation() == generation {
                assert_eq!(SHAPES.with(Cell::get), before, "second shape is a hit");
                judged = true;
                break;
            }
        }
        assert!(judged, "the web-font generation never held still");
        let before = SHAPES.with(Cell::get);
        rustkit_text::webfonts::install(
            "shape-memo-test",
            &[rustkit_text::webfonts::WebFontFace {
                family: "ShapeMemoTestFace".into(),
                weight: 400,
                italic: false,
                data: std::sync::Arc::new(vec![0u8; 64]),
                unicode_range: Vec::new(),
            }],
        );
        shape();
        assert!(SHAPES.with(Cell::get) > before, "re-shaped after the set changed");
    }

    #[test]
    fn a_font_is_resolved_once_not_once_per_shape() {
        // A missing first family (every site's web-font name the platform
        // lacks) and a real fallback: 200 shapes, 2 resolutions.
        let shaper = TextShaper::new();
        let chain = FontFamilyChain::new("NoSuchFamilyForTheResolveCache").with_fallback("Helvetica");
        let before = RESOLUTIONS.with(Cell::get);
        let generation = rustkit_text::webfonts::generation();
        let mut widths = Vec::new();
        for _ in 0..200 {
            let run = shaper
                .shape("resolve me once", &chain, FontWeight(400), FontStyle::Normal, FontStretch::Normal, 16.0)
                .unwrap();
            widths.push(run.metrics.width);
        }
        // 2 per shape uncached (400). Cached: 2, plus 2 more each time
        // another test's install bumps the web-font generation mid-loop.
        // The generation is process-wide and several tests install, so
        // count the bumps instead of allowing for one.
        let bumps = (rustkit_text::webfonts::generation() - generation) as usize;
        let resolved = RESOLUTIONS.with(Cell::get) - before;
        assert!(
            resolved <= 2 + 2 * bumps,
            "{resolved} resolutions for 200 identical shapes across {bumps} generation bumps"
        );
        assert!(widths.iter().all(|w| *w == widths[0] && *w > 0.0), "{:?}", &widths[..3]);
        assert_eq!(
            shaper
                .shape("x", &chain, FontWeight(400), FontStyle::Normal, FontStretch::Normal, 16.0)
                .unwrap()
                .font_family,
            "Helvetica"
        );
    }

    #[test]
    fn a_new_web_font_set_invalidates_the_cache() {
        // The shaped-text memo's rule. A word of a system face is the word store's, which another
        // family's set does not change (word_shape_cache_tests covers its rule).
        WORD_SHAPING_OFF.with(|off| off.set(true));
        let chain = FontFamilyChain::new("Helvetica");
        let shape = || {
            TextShaper::new()
                .shape("x", &chain, FontWeight(400), FontStyle::Normal, FontStretch::Normal, 16.0)
                .unwrap()
        };
        // Other tests install web-font sets on their own threads, and the
        // generation is process-wide: only judge a hit when it held still
        // (as `a_new_web_font_set_invalidates_shaped_runs` does). Judging
        // it unconditionally failed about one parallel run in two.
        let mut judged = false;
        for _ in 0..20 {
            let generation = rustkit_text::webfonts::generation();
            shape();
            let before = RESOLUTIONS.with(Cell::get);
            shape();
            if rustkit_text::webfonts::generation() == generation {
                assert_eq!(RESOLUTIONS.with(Cell::get), before, "second shape is a cache hit");
                judged = true;
                break;
            }
        }
        assert!(judged, "the web-font generation never held still");
        let before = RESOLUTIONS.with(Cell::get);
        rustkit_text::webfonts::install(
            "font-resolve-cache-test",
            &[rustkit_text::webfonts::WebFontFace {
                family: "FontResolveCacheTestFace".into(),
                weight: 400,
                italic: false,
                // Rejected by Core Graphics (as in rustkit-text's own
                // garbage-bytes test); the set still changed.
                data: std::sync::Arc::new(vec![0u8; 64]),
                unicode_range: Vec::new(),
            }],
        );
        shape();
        assert_eq!(RESOLUTIONS.with(Cell::get), before + 1, "re-resolved after the set changed");
    }
}
