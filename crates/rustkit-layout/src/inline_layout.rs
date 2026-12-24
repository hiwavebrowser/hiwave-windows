use crate::{
    effective_word_break, incremental, is_inline_level_oof, is_zero_length,
    measure_text_with_spacing, run_line_height, style_spacing_px, BoxType, Dimensions,
    FloatContext, FontFamilyChain, InlineFlow, LayoutBox, Position, TextLine, TextMetrics,
    TextShaper,
};
use rustkit_css::{ComputedStyle, Float, Length, TextAlign};

/// One side of an inline seam: the edge character of a text run and the
/// font it is shaped in (`LayoutBox::seam_edge`).
#[derive(Debug, Clone)]
pub(crate) struct SeamEdge {
    ch: char,
    family: String,
    size: f32,
    weight: rustkit_css::FontWeight,
    style: rustkit_css::FontStyle,
    stretch: rustkit_css::FontStretch,
}

impl SeamEdge {
    fn new(ch: char, s: &ComputedStyle) -> Self {
        Self {
            ch,
            family: s.font_family.clone(),
            size: match s.font_size {
                Length::Px(px) => px,
                _ => 16.0,
            },
            weight: s.font_weight,
            style: s.font_style,
            stretch: s.font_stretch,
        }
    }

    fn same_font(&self, other: &SeamEdge) -> bool {
        self.family == other.family
            && self.size == other.size
            && self.weight == other.weight
            && self.style == other.style
            && self.stretch == other.stretch
    }
}

impl LayoutBox {
    /// Layout an inline box.
    pub(crate) fn layout_inline(&mut self, containing_block: &Dimensions) {
        // Calculate margins, padding, and borders for the inline box
        let d = &mut self.dimensions;
        let container_width = containing_block.content.width;

        d.margin.left = self.style.margin_left.to_px(16.0, rustkit_css::root_font_px(), container_width);
        d.margin.right = self.style.margin_right.to_px(16.0, rustkit_css::root_font_px(), container_width);
        // Vertical margins don't apply to inline elements
        d.margin.top = 0.0;
        d.margin.bottom = 0.0;

        d.padding.left = self.style.padding_left.to_px(16.0, rustkit_css::root_font_px(), container_width);
        d.padding.right = self.style.padding_right.to_px(16.0, rustkit_css::root_font_px(), container_width);
        d.padding.top = self.style.padding_top.to_px(16.0, rustkit_css::root_font_px(), container_width);
        d.padding.bottom = self.style.padding_bottom.to_px(16.0, rustkit_css::root_font_px(), container_width);

        d.border.left = self
            .style
            .border_left_width
            .to_px(16.0, rustkit_css::root_font_px(), container_width);
        d.border.right = self
            .style
            .border_right_width
            .to_px(16.0, rustkit_css::root_font_px(), container_width);
        d.border.top = self
            .style
            .border_top_width
            .to_px(16.0, rustkit_css::root_font_px(), container_width);
        d.border.bottom = self
            .style
            .border_bottom_width
            .to_px(16.0, rustkit_css::root_font_px(), container_width);

        // Position at containing block's content area
        d.content.x = containing_block.content.x + d.margin.left + d.border.left + d.padding.left;
        d.content.y = containing_block.content.y + containing_block.content.height;

        // `width` / `height` do not apply to a non-replaced inline (CSS 2
        // §10.3.1, §10.6.1): its box is its content, whatever they say
        // (Chrome 148; INLINE-SIZE-IGNORED). Only a box whose display IS
        // `inline` and is not replaced drops them: an atomic inline keeps
        // them, and so do the replaced elements built as inline boxes here
        // (`<iframe>` with nested contexts off, `<object>`, `<embed>`; #1444
        // R1: they kept their CSS size in Chrome and on develop).
        let replaced = self
            .identity
            .as_ref()
            .is_some_and(|i| matches!(i.tag.as_str(), "iframe" | "object" | "embed"));
        let sized = self.style.display != rustkit_css::Display::Inline || replaced;
        // Check for explicit CSS width first
        let explicit_width = if !sized {
            None
        } else {
            match self.style.width {
                Length::Px(px) if px > 0.0 => Some(px),
                Length::Percent(pct) if pct > 0.0 => Some(pct / 100.0 * container_width),
                Length::Em(em) if em > 0.0 => Some(em * self.font_size_px()),
                _ => None,
            }
        };

        // Check for explicit CSS height
        let explicit_height = if !sized {
            None
        } else {
            match self.style.height {
                Length::Px(px) if px > 0.0 => Some(px),
                Length::Percent(pct) if pct > 0.0 && containing_block.content.height > 0.0 => {
                    Some(pct / 100.0 * containing_block.content.height)
                }
                Length::Em(em) if em > 0.0 => Some(em * self.font_size_px()),
                _ => None,
            }
        };

        // Layout inline children sequentially
        // Use the containing block's width for child layout, not our own (which might be 0)
        let available_width = containing_block.content.width;
        let mut cursor_x = 0.0;
        let mut max_height = 0.0f32;
        let mut seam: Option<SeamEdge> = None;

        // INLINE-MID-LINE (CSS2 §9.4.2): laid out on a line the block's
        // inline loop described, the inline's text starts at the pen and
        // wraps at the line box's width, and what follows a wrapped run
        // starts where that run's last line ends. Without it a span that did
        // not fit the rest of the line was moved whole to the next line
        // (`<b>Lead</b> <span>long text</span>` one line taller than Chrome),
        // and a run after a wrapped child started every line at the cursor.
        let flow = self.inline_flow.take();
        self.inline_flow_end = None;
        let start_pen = flow.map_or(0.0, |f| self.dimensions.content.x - f.left);
        let mut pen = start_pen;
        let mut line_top = flow.map_or(0.0, |f| f.line_top);
        let mut spanned = 1usize;
        let mut last_lh = 0.0f32;
        let mut first_line_end: Option<f32> = None;

        for child in &mut self.children {
            // Cross-node shaping inside the inline (`seam_kern`).
            let kern = Self::seam_kern(seam.as_ref(), Self::seam_edge(child, false).as_ref());
            cursor_x += kern;
            seam = Self::seam_edge(child, true);
            if let Some(f) = flow {
                pen += kern;
                let mut cb = self.dimensions.clone();
                cb.content.x = f.left + pen;
                cb.content.y = line_top;
                cb.content.width = available_width;
                cb.content.height = 0.0;
                if Self::text_splits_inline(child, pen) && child.text_single_line_width() > f.width - pen + 0.01 {
                    let mut line_cb = cb.clone();
                    line_cb.content.x = f.left;
                    line_cb.content.width = f.width;
                    let (n, last_w) =
                        child.layout_text_in_flow(&line_cb, line_top, pen, &FloatContext::new(), (0.0, f.width));
                    if n > 1 {
                        let first = child.text_lines.as_ref().and_then(|l| l.first()).map_or(0.0, |l| l.width);
                        first_line_end.get_or_insert(pen + first);
                        let lh = child.get_line_height();
                        spanned += n - 1;
                        line_top += (n - 1) as f32 * lh;
                        last_lh = lh;
                        pen = last_w;
                    } else {
                        pen += last_w;
                    }
                    cursor_x = pen - start_pen;
                    continue;
                }
                if matches!(child.box_type, BoxType::Inline)
                    && child.style.display == rustkit_css::Display::Inline
                {
                    child.inline_flow = Some(InlineFlow { left: f.left, width: f.width, line_top, pen });
                }
                child.layout_with_definite_height(&cb, 0.0);
                if matches!(child.position, Position::Absolute | Position::Fixed) {
                    continue;
                }
                match child.inline_flow_end {
                    Some((n, end, lh)) => {
                        let d = &child.dimensions;
                        first_line_end.get_or_insert(d.content.x - f.left + d.content.width);
                        spanned += n - 1;
                        line_top += (n - 1) as f32 * lh;
                        last_lh = lh;
                        pen = end - f.left;
                    }
                    None => pen += child.dimensions.margin_box().width,
                }
                cursor_x = pen - start_pen;
                continue;
            }
            let mut cb = self.dimensions.clone();
            cb.content.x = self.dimensions.content.x + cursor_x;
            cb.content.width = available_width; // Pass parent's available width
            cb.content.height = 0.0;

            child.layout_with_definite_height(&cb, cb.content.height);

            // An out-of-flow child takes no room on the line: the inline
            // stays as wide as its in-flow content and what follows starts
            // where it would have (Chromium 148: `<a><ib 40px><abspos>`
            // gives the link width 40; CH2.B25b).
            if matches!(child.position, Position::Absolute | Position::Fixed) {
                continue;
            }
            cursor_x += child.dimensions.margin_box().width;
            max_height = max_height.max(child.dimensions.margin_box().height);
        }

        // Set content dimensions:
        // 1. Use explicit CSS width if specified
        // 2. Otherwise use computed width from children
        // 3. Ensure minimum width for padding/border contribution
        let wrapped_in_flow = flow.filter(|_| spanned > 1);
        if let Some(f) = wrapped_in_flow {
            let d = &self.dimensions;
            let right = d.padding.right + d.border.right + d.margin.right;
            self.inline_flow_end = Some((spanned, f.left + pen + right, last_lh));
        }
        let computed_width = if let Some(w) = explicit_width {
            w
        } else if let (Some(_), Some(end)) = (wrapped_in_flow, first_line_end) {
            // The box is its FIRST fragment, as the block-path text it
            // replaces was; `inline_fragment_union` adds the others.
            (end - start_pen).max(0.0)
        } else if cursor_x > 0.0 {
            cursor_x
        } else {
            // Inline box with no children and no explicit width:
            // Use horizontal padding + border as minimum (inline-block behavior)
            self.dimensions.padding.horizontal() + self.dimensions.border_with_gutter().horizontal()
        };
        self.dimensions.content.width = computed_width;

        // Height: explicit height, else the CONTENT AREA (font ascent +
        // descent, §10.6.1) — not line-height. The line box still advances
        // by line-height in the parent loops; only the reported rect
        // changes. See inline_content_area.
        let min_height = self.dimensions.padding.vertical() + self.dimensions.border_with_gutter().vertical();
        let (content_area_height, _) = self.inline_content_area();
        let line_height = content_area_height;

        // Height calculation for inline boxes:
        // Inline boxes should always have at least line-height to maintain proper vertical rhythm.
        // This is critical for flex containers where inline items need proper sizing.
        // A non-replaced inline's rect height is its CONTENT AREA even when
        // children are taller (a 50px <img> inside an <a> overflows the
        // anchor's box in Chrome; the anchor stays font-tall). Children
        // still drive WIDTH via the cursor above. `line_height` here is the
        // content-area height — see the assignment at the declaration.
        let _ = max_height; // width path consumed it; height deliberately does not
        let computed_height = if let Some(h) = explicit_height {
            h
        } else {
            line_height.max(min_height)
        };
        self.dimensions.content.height = computed_height;
    }

    /// Single-line measured width of a text box (no wrapping), used by the
    /// block child loop to decide whether a text run fits on the current
    /// line box. Uses the same measurement as layout_text's single-line path.
    pub(crate) fn text_single_line_width(&self) -> f32 {
        let BoxType::Text(ref text) = self.box_type else {
            return 0.0;
        };
        let font_size = self.font_size_px();
        let (letter_spacing, word_spacing) = style_spacing_px(&self.style, font_size);
        measure_text_with_spacing(
            text,
            &self.style.font_family,
            font_size,
            self.style.font_weight,
            self.style.font_style,
            letter_spacing,
            word_spacing,
        )
        .width
    }

    /// Layout a text box.
    pub(crate) fn layout_text(&mut self, text: String, containing_block: &Dimensions) {
        self.layout_text_with_zero_wrap(text, containing_block, false);
    }

    /// Block-path text layout. `container_is_definite_zero`: the containing
    /// block's used width is an AUTHOR `width: 0` (css-text-3 §5.1 — a
    /// resolved width, text wraps at every opportunity it has), as opposed
    /// to the bare `container_width == 0` this path otherwise reads as "no
    /// resolved width yet" (intrinsic sizing pass — never wrap against it).
    /// Only the container knows which zero it is, so the inline-flow loops
    /// pass it down (WPT break-boundary-2-chars-001: `abc` in a zero-wide
    /// `word-break: break-all` inline-block is `a` / `b` / `c`).
    pub(crate) fn layout_text_with_zero_wrap(
        &mut self,
        text: String,
        containing_block: &Dimensions,
        container_is_definite_zero: bool,
    ) {
        let font_size = self.font_size_px();
        // CSS "normal" keyword (Auto/Zero) maps to 0.0 via style_spacing_px
        let (letter_spacing, word_spacing) = style_spacing_px(&self.style, font_size);

        // Use proper text measurement for width with spacing
        let metrics = measure_text_with_spacing(
            &text,
            &self.style.font_family,
            font_size,
            self.style.font_weight,
            self.style.font_style,
            letter_spacing,
            word_spacing,
        );
        let text_width = metrics.width;

        let container_width = containing_block.content.width;
        self.text_lines = None;
        self.text_line_pitch = None;
        // Block-path text never starts mid-line; a box re-laid out here
        // (e.g. after a line wrap re-layout) must shed any stale phase-5
        // flow state from an earlier pass.
        self.text_flow_first_offset = None;

        // Wrap overflowing text into line boxes (CSS2 §9.4.2, css-text-3 §5).
        // container_width == 0 means the containing block has no resolved width
        // yet (intrinsic sizing pass) — never wrap against an unresolved width
        // — UNLESS the container said its zero is an author `width: 0`.
        let can_wrap = !matches!(
            self.style.white_space,
            rustkit_css::WhiteSpace::Nowrap | rustkit_css::WhiteSpace::Pre
        );
        let width_is_resolved = container_width > 0.0 || container_is_definite_zero;
        let overflows = can_wrap && width_is_resolved && text_width > container_width;
        // css-text-3 §4.1.1 / §5.1: under the pre family a preserved segment
        // break is a FORCED line break, whatever the width. The wrapper has
        // always split at mandatory breaks (`break_into_lines`), but nothing
        // reached it: the `white-space: pre` gate above never called it, and
        // the overflow test skipped it for any pre-wrap / pre-line run that
        // fit its container — so `<pre>` laid every source line on ONE line
        // box (article-typography's six-line code block: 65px vs 195).
        let has_segment_breaks = matches!(
            self.style.white_space,
            rustkit_css::WhiteSpace::Pre
                | rustkit_css::WhiteSpace::PreWrap
                | rustkit_css::WhiteSpace::PreLine
                | rustkit_css::WhiteSpace::BreakSpaces
        ) && text.contains(['\n', '\r']);
        if overflows || has_segment_breaks {
            // Soft wrapping off (`pre`) or no resolved width: each segment
            // is one line however wide it is — only the forced breaks split.
            let wrap_width = if can_wrap && width_is_resolved {
                container_width
            } else {
                f32::INFINITY
            };
            // Lines fit with their spacing (LETTER-SPACING-BREAK).
            let shaper = TextShaper::new().with_spacing(letter_spacing, word_spacing);
            let chain = FontFamilyChain::from_css_value(&self.style.font_family);
            if let Ok(lines) = shaper.wrap_text_white_space(
                &text,
                &chain,
                self.style.font_weight,
                self.style.font_style,
                self.style.font_stretch,
                font_size,
                wrap_width,
                effective_word_break(&self.style),
                self.style.overflow_wrap,
                self.style.white_space,
            ) {
                // A single-segment run with a trailing newline ("abc\n") is
                // still line-box text: the break character must not reach
                // the single-line path's measurement.
                if lines.len() > 1 || has_segment_breaks {
                    // IFC Slice A: alignment is a property of the LINE, owned
                    // by the parent's apply_text_align_offset — leaves never
                    // self-align (x_offset stays 0 here; the parent pass sets
                    // per-line offsets). Two alignment sources meant mixed
                    // runs double-shifted or half-shifted depending on which
                    // path a child happened to take.
                    // Each line's width is its spaced width, as on the in-flow path: it is
                    // what the parent's `text-align` pass aligns (LETTER-SPACING-BREAK).
                    let text_lines: Vec<TextLine> = lines
                        .iter()
                        .map(|l| TextLine {
                            text: l.text(),
                            width: shaper.spaced_width(l),
                            x_offset: 0.0,
                            justify_space: 0.0,
                        })
                        .collect();
                    let max_line_width = text_lines.iter().map(|l| l.width).fold(0.0f32, f32::max);
                    let line_count = text_lines.len();
                    self.text_lines = Some(text_lines);
                    self.dimensions.content.x = containing_block.content.x;
                    self.dimensions.content.y =
                        containing_block.content.y + containing_block.content.height;
                    // Same clamp as the single-line path: an unresolved
                    // (zero) container width must not zero the box.
                    self.dimensions.content.width = if container_width > 0.0 {
                        max_line_width.min(container_width)
                    } else {
                        max_line_width
                    };
                    self.dimensions.content.height =
                        line_count as f32 * run_line_height(&self.style, font_size, &metrics);
                    return;
                }
            }
        }

        // Single-line path (fits, nowrap/pre, or wrapping unavailable).
        // IFC Slice A: no leaf self-align — the flow cursor owns x here and
        // the PARENT's apply_text_align_offset shifts recorded lines as a
        // unit. (The old per-leaf offset centered each run against the full
        // block width independently, which is why mixed runs mis-centered.)
        self.dimensions.content.x = containing_block.content.x;
        self.dimensions.content.y = containing_block.content.y + containing_block.content.height;
        // Use text width, clamping to containing block only if it has a meaningful width
        // This prevents text from collapsing to 0 width in intrinsic sizing scenarios
        self.dimensions.content.width = if container_width > 0.0 {
            text_width.min(container_width)
        } else {
            text_width // Don't clamp if containing block has no width yet
        };
        self.dimensions.content.height = run_line_height(&self.style, font_size, &metrics);
    }

    /// SET2: give every wrapped text run in `b` (the run itself, or the
    /// text inside an inline) the pitch of a line box that unites the
    /// block's `strut` with the run's own box on the baseline, when that is
    /// more than the run's line-height. Returns the run's own extents above
    /// and below the baseline, its line-height and the pitch of the LAST
    /// wrapped run (the one whose last line stays open), or `None` when
    /// nothing in `b` wrapped.
    pub(crate) fn set_wrapped_pitch(b: &mut LayoutBox, strut: (f32, f32)) -> Option<((f32, f32), f32, f32)> {
        let mut out = None;
        if let (BoxType::Text(_), Some(n)) = (&b.box_type, b.text_lines.as_ref().map(|l| l.len())) {
            if n > 1 {
                let own = Self::text_line_box_extents(&b.style);
                // The run's own line height, from its height. This may be
                // the second visit to a run that was not laid out again
                // (a parent's inline loop over a kept child, a second
                // measure pass): its height then already holds the pitch,
                // which is taken back out, so the same answer is written
                // every time and the run does not grow on each pass.
                let lines = n as f32;
                let lh = match b.text_line_pitch {
                    Some(pitch) => b.dimensions.content.height - (lines - 1.0) * pitch,
                    None => b.dimensions.content.height / lines,
                };
                let union = own.0.max(strut.0) + own.1.max(strut.1);
                let pitch = if union > lh + 0.01 { union } else { lh };
                b.text_line_pitch = (pitch > lh).then_some(pitch);
                b.dimensions.content.height = lh + (lines - 1.0) * pitch;
                out = Some((own, lh, pitch));
            }
        }
        for c in &mut b.children {
            if let Some(found) = Self::set_wrapped_pitch(c, strut) {
                out = Some(found);
            }
        }
        out
    }

    /// A non-atomic inline child whose text wrapped onto several line boxes:
    /// `(line count, end x of the last line relative to the container's
    /// content left, that text's line height)`. `None` when every
    /// descendant sits on one line. The last wrapped text descendant wins
    /// (it is the one the flow continues after).
    pub(crate) fn inline_wrapped_tail(inline: &LayoutBox, container_left: f32) -> Option<(usize, f32, f32)> {
        fn walk(b: &LayoutBox, left: f32, out: &mut Option<(usize, f32, f32)>) {
            if let (BoxType::Text(_), Some(lines)) = (&b.box_type, b.text_lines.as_ref()) {
                if let Some(last) = lines.last().filter(|_| lines.len() > 1) {
                    let end = b.dimensions.content.x - left + last.x_offset + last.width;
                    *out = Some((
                        lines.len(),
                        end.max(0.0),
                        b.text_line_pitch.unwrap_or_else(|| b.get_line_height()),
                    ));
                }
            }
            for c in &b.children {
                walk(c, left, out);
            }
        }
        let mut out = None;
        walk(inline, container_left, &mut out);
        // Laid out in flow (INLINE-MID-LINE), the inline knows how many line
        // boxes it spans and where its last line ends, across ALL its wrapped
        // runs; the last run alone undercounts when two of them wrap. The
        // pitch still comes from the last run (SET2 writes it there).
        match inline.inline_flow_end {
            Some((n, end, lh)) => Some((n, (end - container_left).max(0.0), out.map_or(lh, |o| o.2))),
            None => out,
        }
    }

    /// PRE-WRAP-NEWLINE-AT-INLINE-END: whether `b`, a non-atomic inline in the flow, ends with a
    /// preserved newline (its last content is text whose `white-space` keeps newlines and which
    /// ends with one, at any depth). That newline ends the line, so the content after the inline
    /// starts the next line box, as after a `<br>` (Chrome 148:
    /// `1 2 3<span>\n4 5\n</span>6 7 8` under pre-wrap is 123 / 45 / 678). With nothing after it,
    /// it adds no line. PRE-WRAP-NEWLINE-BEFORE-INLINE: a text run in the flow that ends with one
    /// ends the line the same way (`1 2\n<span>4</span>6 7 8` under pre-wrap is 12 / 4678; the run
    /// kept the line open when it had room).
    pub(crate) fn inline_ends_with_preserved_newline(b: &LayoutBox) -> bool {
        fn ends(b: &LayoutBox) -> bool {
            match &b.box_type {
                BoxType::Text(text) => {
                    matches!(
                        b.style.white_space,
                        rustkit_css::WhiteSpace::Pre
                            | rustkit_css::WhiteSpace::PreWrap
                            | rustkit_css::WhiteSpace::PreLine
                            | rustkit_css::WhiteSpace::BreakSpaces
                    ) && text.ends_with('\n')
                }
                BoxType::Inline => b.children.last().is_some_and(ends),
                _ => false,
            }
        }
        let in_flow = match b.box_type {
            BoxType::Inline => b.style.display == rustkit_css::Display::Inline,
            BoxType::Text(_) => true,
            _ => false,
        };
        in_flow && !matches!(b.position, Position::Absolute | Position::Fixed) && ends(b)
    }

    /// Whether a text child that does NOT fit the remaining line space
    /// should split across line boxes (phase-5 IFC flow) rather than drop
    /// to its own block row. IFC Slice B2 opened the split to Center/Right:
    /// closed lines get per-visual-line alignment (`align_split_close`),
    /// so "a run spanning several line boxes cannot be shifted as one
    /// child" no longer forces the block path.
    ///
    /// n49: the split applies from the line START too. The old `cursor_x >
    /// 0` gate sent a paragraph's FIRST long run down the block path, which
    /// closes every line it makes — so `<p>long text… <span>x</span> more`
    /// put the span on a fresh line under the run instead of on the run's
    /// last line (article-typography's `.highlight`; every paragraph that
    /// opens with a long run and carries a link/em/strong later — most of
    /// them). The flow path at cursor 0 is the block path with the last
    /// line left open.
    pub(crate) fn text_splits_inline(child: &LayoutBox, _cursor_x: f32) -> bool {
        matches!(child.box_type, BoxType::Text(_))
            && !matches!(
                child.style.white_space,
                rustkit_css::WhiteSpace::Nowrap | rustkit_css::WhiteSpace::Pre
            )
    }

    /// The character at one edge of an inline-level box's text, with its
    /// font, when shaping would run straight across that edge: the box is a
    /// text run, or a non-atomic inline with no margin/border/padding on
    /// that side whose edge child is such a box (recursively). Whitespace
    /// edges and letter-spaced runs return None.
    pub(crate) fn seam_edge(b: &LayoutBox, last: bool) -> Option<SeamEdge> {
        match &b.box_type {
            BoxType::Text(text) => {
                if !is_zero_length(&b.style.letter_spacing) {
                    return None;
                }
                let c = if last { text.chars().next_back() } else { text.chars().next() }?;
                if c.is_whitespace() {
                    return None;
                }
                Some(SeamEdge::new(c, &b.style))
            }
            BoxType::Inline if b.style.display == rustkit_css::Display::Inline => {
                let s = &b.style;
                let (m, p, w, bs) = if last {
                    (&s.margin_right, &s.padding_right, &s.border_right_width, s.border_right_style)
                } else {
                    (&s.margin_left, &s.padding_left, &s.border_left_width, s.border_left_style)
                };
                let no_border = is_zero_length(w) || bs == rustkit_css::BorderStyle::None;
                if !(is_zero_length(m) && is_zero_length(p) && no_border) {
                    return None;
                }
                let child = if last { b.children.last() } else { b.children.first() }?;
                Self::seam_edge(child, last)
            }
            _ => None,
        }
    }

    /// The pair kern between the text left of an inline seam and the text
    /// right of it. Blink shapes a paragraph's text across element
    /// boundaries when the font is the same, so `abc<span>xyz</span>def`
    /// kerns `c|x` and `z|d` exactly as the one run `abcxyzdef` does;
    /// RustKit shapes per text node, so the seam pair is added here as a
    /// cursor offset (width("cx") - width("c") - width("x")).
    pub(crate) fn seam_kern(prev: Option<&SeamEdge>, next: Option<&SeamEdge>) -> f32 {
        let (Some(a), Some(b)) = (prev, next) else {
            return 0.0;
        };
        if !a.same_font(b) {
            return 0.0;
        }
        let measure = |s: &str| {
            measure_text_with_spacing(s, &a.family, a.size, a.weight, a.style, 0.0, 0.0).width
        };
        let pair: String = [a.ch, b.ch].iter().collect();
        let k = measure(&pair) - measure(&a.ch.to_string()) - measure(&b.ch.to_string());
        // Same bound as the shaper's own kerning deltas: anything larger is
        // not a pair adjustment (a fallback face, a ligature, a probe miss).
        if k.is_finite() && k.abs() <= a.size * 0.2 {
            k
        } else {
            0.0
        }
    }

    /// Lay out a text box that STARTS MID-LINE in an inline formatting
    /// context: the first line fills the remaining width of the current
    /// line box (container width minus `first_line_offset`), subsequent
    /// lines wrap at the container's full width (CSS2 §9.4.2).
    ///
    /// Positions the box at the top of the current line box (`line_top_y`);
    /// line 0 carries `x_offset = first_line_offset`. Returns
    /// `(line_count, last_line_width)` so the block child loop can continue
    /// the last line after this run. Only called for `BoxType::Text`
    /// children whose single-line width exceeds the remaining line space.
    ///
    /// `floats` are the floats of the container's formatting context, in
    /// its content coordinates, and `first_band` the `(left, width)` band
    /// the current line box has beside them (`FloatContext::line_band`).
    /// Every line beside a float is broken at its own shortened width and
    /// starts at the band's left edge (CSS 2.1 §9.5); a line too narrow for
    /// any content stays empty and the text moves down a line. With no
    /// floats this is the plain wrap at the container width.
    pub(crate) fn layout_text_in_flow(
        &mut self,
        containing_block: &Dimensions,
        line_top_y: f32,
        first_line_offset: f32,
        floats: &FloatContext,
        first_band: (f32, f32),
    ) -> (usize, f32) {
        incremental::count_visit();
        let BoxType::Text(ref text) = self.box_type else {
            return (0, 0.0);
        };
        let text = text.clone();
        let container_width = containing_block.content.width;
        let (first_left, first_band_width) = first_band;
        let first_line_width = (first_band_width - first_line_offset).max(0.0);
        let font_size = match self.style.font_size {
            Length::Px(px) => px,
            _ => 16.0,
        };

        // Lines fit with their spacing (LETTER-SPACING-BREAK).
        let (letter, word) = style_spacing_px(&self.style, font_size);
        let shaper = TextShaper::new().with_spacing(letter, word);
        let chain = FontFamilyChain::from_css_value(&self.style.font_family);
        // A run that starts at an inline cursor past the line start says so
        // explicitly: with a zero-wide container the first and full budgets
        // are both 0 and the shaper's `first < max` proxy cannot tell — it
        // glued the first grapheme onto the open line. A run at the line
        // START (n49: the flow path now takes those too) wraps as the block
        // path did — an unbreakable first word overflows its line instead
        // of leaving an empty line box above itself.
        let wrapped = if first_line_offset > 0.0 {
            shaper.wrap_text_mid_line_white_space(
                &text,
                &chain,
                self.style.font_weight,
                self.style.font_style,
                self.style.font_stretch,
                font_size,
                first_line_width,
                container_width,
                effective_word_break(&self.style),
                self.style.overflow_wrap,
                self.style.white_space,
            )
        } else {
            shaper.wrap_text_white_space(
                &text,
                &chain,
                self.style.font_weight,
                self.style.font_style,
                self.style.font_stretch,
                font_size,
                container_width,
                effective_word_break(&self.style),
                self.style.overflow_wrap,
                self.style.white_space,
            )
        };
        let lines = match wrapped {
            Ok(lines) if !lines.is_empty() => lines,
            _ => {
                // Shaping failed — fall back to the block path's layout.
                self.layout_text(text, containing_block);
                return (1, self.dimensions.content.width);
            }
        };

        // The run's extents across all its lines (fallback faces included),
        // so the line height matches what `render_text` derives from
        // measuring the same text.
        let mut run_metrics = TextMetrics::default();
        for line in &lines {
            run_metrics.ascent = run_metrics.ascent.max(line.ascent());
            run_metrics.descent = run_metrics.descent.max(line.descent());
            for run in &line.runs {
                run_metrics.leading = run_metrics.leading.max(run.metrics.leading);
            }
        }
        let line_height = run_line_height(&self.style, font_size, &run_metrics);

        // Lines beside floats: re-broken one line at a time, each at its
        // own band. Only collapsible white space (`normal`) takes this path;
        // preserved spaces and forced breaks keep the plain wrap.
        let rel_top = line_top_y - containing_block.content.y;
        let beside_floats = !floats.is_empty()
            && rel_top < floats.clear_all()
            && self.style.white_space == rustkit_css::WhiteSpace::Normal
            && !text.contains(['\n', '\r']);
        let banded = if beside_floats {
            self.wrap_beside_floats(
                &text,
                &shaper,
                &chain,
                font_size,
                line_height,
                rel_top,
                first_line_offset,
                first_band,
                floats,
                container_width,
            )
        } else {
            None
        };
        let text_lines: Vec<TextLine> = match banded {
            Some(banded) => banded
                .into_iter()
                .map(|(text, width, x_offset)| TextLine {
                    text,
                    width,
                    x_offset,
                    justify_space: 0.0,
                })
                .collect(),
            None => lines
                .iter()
                .enumerate()
                .map(|(i, l)| TextLine {
                    text: l.text(),
                    width: shaper.spaced_width(l),
                    x_offset: if i == 0 {
                        first_left + first_line_offset
                    } else {
                        0.0
                    },
                    justify_space: 0.0,
                })
                .collect(),
        };
        let line_count = text_lines.len();
        let last_width = text_lines.last().map(|l| l.width).unwrap_or(0.0);
        self.text_lines = Some(text_lines);
        self.text_line_pitch = None;
        self.text_flow_first_offset = Some(first_line_offset);
        self.dimensions.content.x = containing_block.content.x;
        self.dimensions.content.y = line_top_y;
        self.dimensions.content.width = container_width;
        self.dimensions.content.height = line_count as f32 * line_height;
        (line_count, last_width)
    }

    /// `layout_text_in_flow` beside floats: break `text` one line at a time,
    /// each line at the width its band leaves (CSS 2.1 §9.5), until the
    /// lines pass the last float; the rest wraps at the full width in one
    /// go. Returns `(text, width, x_offset)` per line, `x_offset` from the
    /// container's content left. A line where the band is narrowed and not
    /// even one word fits is left empty and the text moves down one line
    /// (§9.5.1: a shortened line box too narrow for its content moves
    /// down; Blink moves it to the next float edge, this moves it by line
    /// heights). `None` if shaping fails (the caller keeps the plain wrap).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn wrap_beside_floats(
        &self,
        text: &str,
        shaper: &TextShaper,
        chain: &FontFamilyChain,
        font_size: f32,
        line_height: f32,
        rel_top: f32,
        first_line_offset: f32,
        first_band: (f32, f32),
        floats: &FloatContext,
        container_width: f32,
    ) -> Option<Vec<(String, f32, f32)>> {
        let s = &self.style;
        let wrap = |rest: &str, first: f32, max: f32, mid_line: bool| {
            if mid_line {
                shaper.wrap_text_mid_line_white_space(
                    rest,
                    chain,
                    s.font_weight,
                    s.font_style,
                    s.font_stretch,
                    font_size,
                    first,
                    max,
                    effective_word_break(s),
                    s.overflow_wrap,
                    s.white_space,
                )
            } else {
                shaper.wrap_text_white_space(
                    rest,
                    chain,
                    s.font_weight,
                    s.font_style,
                    s.font_stretch,
                    font_size,
                    max,
                    effective_word_break(s),
                    s.overflow_wrap,
                    s.white_space,
                )
            }
        };
        let clear_y = floats.clear_all();
        let mut out: Vec<(String, f32, f32)> = Vec::new();
        let mut pos = 0usize;
        let mut k = 0usize;
        loop {
            if k > 0 {
                // Collapsible spaces at a soft break are consumed by it.
                let skip = text[pos..].len() - text[pos..].trim_start_matches(' ').len();
                pos += skip;
            }
            if pos >= text.len() || k > 10_000 {
                break;
            }
            let rest = &text[pos..];
            let y = rel_top + k as f32 * line_height;
            let first = k == 0;
            let offset = if first { first_line_offset } else { 0.0 };
            let mid_line = first && first_line_offset > 0.0;
            let (left, band_width) = if first {
                first_band
            } else {
                floats.line_band(y, line_height, container_width)
            };
            let width = (band_width - offset).max(0.0);
            if y >= clear_y {
                // Past every float: the rest wraps at the full width.
                let lines = wrap(rest, width, container_width, mid_line).ok()?;
                for (i, l) in lines.iter().enumerate() {
                    let x = if i == 0 { left + offset } else { 0.0 };
                    out.push((l.text(), l.width, x));
                }
                break;
            }
            let lines = wrap(rest, width, width, mid_line).ok()?;
            let Some(l0) = lines.first() else { break };
            let narrowed = band_width < container_width - 0.5;
            let empty = l0.end_offset <= l0.start_offset;
            if empty || (narrowed && l0.width > width + 0.5) {
                out.push((String::new(), 0.0, left + offset));
                k += 1;
                continue;
            }
            out.push((l0.text(), l0.width, left + offset));
            pos += l0.end_offset;
            k += 1;
        }
        Some(out)
    }

    /// IFC Slice C (CSS2 §10.8 subset): align line members VERTICALLY about
    /// the line's alphabetic baseline. Layout owns Y (same contract as
    /// Slice A owns X): text boxes place so their baseline (content top +
    /// half-leading + ascent, matching the paint emission math exactly)
    /// sits on the line baseline; bottom-edge boxes (images, empty atomic
    /// inlines) put their margin-bottom edge on it (`vertical-align:
    /// baseline`) or center on baseline − x-height/2 (`middle`); atomic
    /// inlines with `text-top|text-bottom` hang from the container's content
    /// area (text_edge_extents). Other vertical-align values intentionally
    /// fall through to baseline (Slice C subset). Text-only lines of one font shift by ZERO by
    /// construction — the pass only moves members when a taller neighbor
    /// raises the line's ascent (a 32px img next to 16px text: Chrome puts
    /// the text baseline at the img bottom; we top-aligned both and the
    /// text floated 17px high).
    pub(crate) fn apply_vertical_align(children: &mut [LayoutBox], container_font: &ComputedStyle) {
        let members: Vec<usize> = (0..children.len())
            .filter(|&i| {
                let c = &children[i];
                // A float sits in a line's index range but is not on it.
                !matches!(c.position, Position::Absolute | Position::Fixed)
                    && c.float == Float::None
                    && c.style.display != rustkit_css::Display::None
            })
            .collect();
        if members.is_empty() {
            return;
        }

        let font_px = |s: &ComputedStyle| match s.font_size {
            Length::Px(px) => px,
            _ => 16.0,
        };
        // Above/below-baseline extents for a text-carrying style, matching
        // the paint emission: glyph top = content_y + half_leading,
        // baseline = glyph top + ascent.
        //
        // Whole-pixel, as paint seats a run (`blink_baseline_offset`) and as
        // the line box is sized: on the fractional split a member dropped to
        // a neighbour's baseline landed between rows and painted one off.
        let text_extents = Self::text_line_box_extents;

        // A member's top on THIS line. A mid-line split run reaches the
        // recorded line only through its LAST visual line (the open one its
        // followers share); its box top is the top of its FIRST line, and
        // reading that as the line top hoisted every follower up to the
        // run's first line (n49: `<p>long run… <span>x</span>` put the span
        // on line 1 of a 4-line run).
        let member_top = |c: &LayoutBox| -> f32 {
            let d = &c.dimensions;
            let box_top = d.content.y - d.margin.top - d.border.top - d.padding.top;
            // A non-atomic inline's rect is its content area, a half-leading
            // below the line slot its text sits in; the slot is the member.
            // One whose text wrapped reaches this line through its last line
            // box, like a split run.
            if matches!(c.box_type, BoxType::Inline) {
                let slot_top = box_top - c.inline_content_area().1;
                return match Self::inline_wrapped_tail(c, 0.0) {
                    Some((n, _, lh)) => slot_top + (n as f32 - 1.0) * lh,
                    None => slot_top,
                };
            }
            match (&c.text_flow_first_offset, &c.text_lines) {
                (Some(_), Some(tls)) if tls.len() > 1 => {
                    box_top + (tls.len() as f32 - 1.0) * c.text_line_pitch.unwrap_or_else(|| c.get_line_height())
                }
                _ => box_top,
            }
        };
        // An inline-block's inner baseline in whole pixels, exactly as
        // line_member_baseline_extents sizes the line from it.
        let atomic_above = |above: f32| (above + 0.01).floor();
        // A non-atomic inline the pass can seat: baseline-aligned, all on one
        // line. `top|bottom|middle` inlines and wrapped ones stay put
        // (ledgered) but still count toward the line top.
        let seats_as_text = |c: &LayoutBox| -> bool {
            matches!(c.box_type, BoxType::Inline)
                && !matches!(
                    c.style.vertical_align,
                    rustkit_css::VerticalAlign::Top
                        | rustkit_css::VerticalAlign::Bottom
                        | rustkit_css::VerticalAlign::Middle
                )
                && Self::inline_wrapped_tail(c, 0.0).is_none()
        };
        let line_top = members
            .iter()
            .map(|&i| member_top(&children[i]))
            .fold(f32::INFINITY, f32::min);

        // Pass 1: the line's ascent = max above-baseline extent, floored by
        // the container strut.
        let (strut_above, _strut_below) = text_extents(container_font);
        let mut ascent = strut_above;
        let fs = font_px(container_font);
        // x-height ~= 0.5em (Slice C v1; the metrics type doesn't expose
        // x-height — refine when middle-alignment precision matters).
        let x_height = fs * 0.5;
        for &i in &members {
            let c = &children[i];
            let above = if seats_as_text(c) {
                // With the atomic inlines inside it, which sit on the same
                // baseline (line_member_baseline_extents).
                c.line_member_baseline_extents(container_font).map_or(text_extents(&c.style).0, |e| e.0)
            } else if matches!(c.box_type, BoxType::Text(_)) {
                text_extents(&c.style).0
            } else if let Some((above, _)) = c.text_edge_extents(container_font) {
                above
            } else if matches!(c.box_type, BoxType::FormControl(_)) && !c.baseline_is_bottom_edge()
            {
                // Bare control, synthetic baseline: the part above it is the
                // box minus the inner-text hang (form_control_baseline_hang).
                (c.dimensions.margin_box().height - c.form_control_baseline_hang()).max(0.0)
            } else if c.baseline_is_bottom_edge() {
                let h = c.dimensions.margin_box().height;
                match c.style.vertical_align {
                    rustkit_css::VerticalAlign::Middle => h / 2.0 + x_height / 2.0,
                    _ => h, // baseline (Slice C subset: others fall through)
                }
            } else if c.style.display.is_atomic_inline() {
                // Inline-block with in-flow content: its last line box's
                // baseline (CSS2 §10.8.1). n53 form-controls: every
                // `label { display: inline-block }` beside an input sat at
                // the line top, 5px above Chrome; a wrapped label hung its
                // row off its second line.
                match c.inline_block_baseline_y() {
                    Some(b) => atomic_above(b - member_top(c)),
                    None => continue,
                }
            } else {
                continue;
            };
            ascent = ascent.max(above);
        }
        let baseline_y = line_top + ascent;

        // Pass 2: shift members to the baseline. Zero-shift when a member's
        // own extent already defines the ascent.
        for &i in &members {
            let c = &mut children[i];
            // A small-font `<span>` beside body text sat at the line top —
            // its baseline a few px above its neighbours' (n54 settings: no
            // on-row text at all). Its slot drops like a text run's; the
            // rect and the text inside move together.
            let target_top = if matches!(c.box_type, BoxType::Text(_)) || seats_as_text(c) {
                baseline_y - text_extents(&c.style).0
            } else if let Some((above, _)) = c.text_edge_extents(container_font) {
                baseline_y - above
            } else if matches!(c.box_type, BoxType::FormControl(_)) && !c.baseline_is_bottom_edge()
            {
                baseline_y
                    - (c.dimensions.margin_box().height - c.form_control_baseline_hang()).max(0.0)
            } else if c.baseline_is_bottom_edge() {
                let mb = c.dimensions.margin_box();
                match c.style.vertical_align {
                    rustkit_css::VerticalAlign::Middle => {
                        baseline_y - x_height / 2.0 - mb.height / 2.0
                    }
                    _ => baseline_y - mb.height,
                }
            } else if c.style.display.is_atomic_inline() {
                match c.inline_block_baseline_y() {
                    Some(b) => baseline_y - atomic_above(b - member_top(c)),
                    None => continue,
                }
            } else {
                continue;
            };
            let current_top = member_top(c);
            let dy = target_top - current_top;
            let is_multi_line_split = c.text_flow_first_offset.is_some()
                && c.text_lines.as_ref().is_some_and(|t| t.len() > 1);
            // A split run's last line cannot move on its own (its lines
            // are content.y + i * line-height); a taller follower on that
            // line leaves the run where it is. Ledgered, not chased.
            if dy.abs() > 0.01 && !is_multi_line_split {
                crate::flex::translate_subtree(c, 0.0, dy);
                if matches!(c.box_type, BoxType::Inline) {
                    Self::keep_inline_oof_at_line_top(c, dy);
                }
            }
            if seats_as_text(c) {
                c.seat_atomics_in_inline(baseline_y, line_top);
            }
        }
    }

    /// Undo a baseline shift of `dy` for the inline-level abspos boxes inside
    /// the non-atomic inline `b` (through nested inlines): their static
    /// position is the line's top, which the baseline does not move
    /// (Chromium 148: `<a><ib 40px><abspos>` keeps the abspos at y 0 while
    /// the link's rect is 6px down; CH2.B25b).
    pub(crate) fn keep_inline_oof_at_line_top(b: &mut LayoutBox, dy: f32) {
        for sub in &mut b.children {
            if is_inline_level_oof(sub) {
                crate::flex::translate_subtree(sub, 0.0, -dy);
            } else if matches!(sub.box_type, BoxType::Inline) {
                Self::keep_inline_oof_at_line_top(sub, dy);
            }
        }
    }

    /// Apply text-align offset to inline children on a line.
    ///
    /// IFC Slice A: this is the SOLE owner of horizontal alignment. Leaves
    /// never self-align (layout_text places at the flow origin with zero
    /// per-line offsets), so every recorded line shifts as a unit here —
    /// mixed runs keep their relative positions.
    pub(crate) fn apply_text_align_offset(
        children: &mut [LayoutBox],
        line_width: f32,
        container_width: f32,
        text_align: TextAlign,
    ) {
        let offset = match text_align {
            TextAlign::Left => 0.0,
            TextAlign::Right => (container_width - line_width).max(0.0),
            TextAlign::Center => ((container_width - line_width) / 2.0).max(0.0),
            TextAlign::Justify => 0.0, // no line shift: gaps are distributed below
        };

        // css-text-3 §7.3: under `justify`, every line that ends in a soft
        // wrap spreads its slack across its word separators. A wrapped run's
        // last line is never justified — it is either the block's last line
        // or it continues into the next inline sibling (a mixed line, which
        // stays start-aligned: distributing across sibling runs is not
        // implemented). Line 0 of a mid-line split starts after prior
        // siblings for the same reason. Preserved-newline runs (pre-wrap /
        // pre-line) are left alone: their breaks may be forced.
        if matches!(text_align, TextAlign::Justify) {
            for child in children.iter_mut() {
                if !matches!(
                    child.style.white_space,
                    rustkit_css::WhiteSpace::Normal | rustkit_css::WhiteSpace::Nowrap
                ) {
                    continue;
                }
                // Line 0 of a split that starts past the line start is a
                // mixed line (prior siblings own part of it); a split that
                // starts AT the line start owns line 0 outright.
                let first_justifiable =
                    usize::from(child.text_flow_first_offset.is_some_and(|o| o > 0.0));
                let font_size = match child.style.font_size {
                    Length::Px(px) => px,
                    _ => 16.0,
                };
                let style = child.style.clone();
                let Some(text_lines) = child.text_lines.as_mut() else {
                    continue;
                };
                let n = text_lines.len();
                for tl in text_lines
                    .iter_mut()
                    .take(n.saturating_sub(1))
                    .skip(first_justifiable)
                {
                    let opportunities = TextLine::justification_opportunities(tl.text.trim_end());
                    let natural = TextLine::natural_ink_width(&tl.text, &style, font_size);
                    tl.justify_space = match natural {
                        Some(w) if opportunities > 0 && container_width - tl.x_offset - w > 0.0 => {
                            (container_width - tl.x_offset - w) / opportunities as f32
                        }
                        _ => 0.0,
                    };
                }
            }
            return;
        }

        for child in children {
            // A wrapped text run aligns each VISUAL line independently
            // against the container. Only Right/Center write offsets: under
            // Left/Justify any existing x_offset is a FLOW offset from the
            // phase-5 mid-line split (first line starts at the old cursor),
            // which alignment must not clobber.
            if matches!(text_align, TextAlign::Right | TextAlign::Center) {
                if let Some(text_lines) = child.text_lines.as_mut() {
                    if child.text_flow_first_offset.is_some() {
                        // IFC Slice B2: a mid-line split box reaches a
                        // recorded line only via its LAST visual line (the
                        // open line the split left behind; followers in
                        // this record shift by the same line offset).
                        // Earlier lines were closed by align_split_close —
                        // never re-stomp them. `+=` keeps the FLOW offset
                        // when the first and last line coincide.
                        if let Some(last) = text_lines.last_mut() {
                            last.x_offset += offset;
                        }
                        continue;
                    }
                    for tl in text_lines.iter_mut() {
                        tl.x_offset = match text_align {
                            TextAlign::Right => (container_width - tl.width).max(0.0),
                            TextAlign::Center => ((container_width - tl.width) / 2.0).max(0.0),
                            _ => 0.0,
                        };
                    }
                    continue;
                }
            }

            if offset > 0.0
                && child.float == Float::None
                && (child.style.display.is_atomic_inline()
                    || is_inline_level_oof(child)
                    || matches!(
                        child.box_type,
                        BoxType::Inline
                            | BoxType::Text(_)
                            | BoxType::FormControl(_)
                            | BoxType::Image { .. }
                    ))
            {
                // Shift the SUBTREE, not just the box origin: with leaf
                // self-align gone, a span's inner text only moves if the
                // line shift carries it (the old box-only shift depended on
                // the text re-centering itself — the dual-source hack Slice
                // A removes).
                crate::flex::translate_subtree(child, offset, 0.0);
            }
        }
    }

    /// YT-CARD-SUBTITLE: the child-index path from the non-atomic inline `b`
    /// down to the one wrapped text run it holds, through inlines that each
    /// hold exactly one in-flow box. `None` when `b` is not such an inline,
    /// when the run fits on one line, or when it is a phase-5 mid-line split
    /// (aligned by `align_split_close` and the split branch instead).
    pub(crate) fn wrapped_text_path(b: &LayoutBox) -> Option<Vec<usize>> {
        if !matches!(b.box_type, BoxType::Inline) || b.style.display.is_atomic_inline() {
            return None;
        }
        let mut path = Vec::new();
        let mut cur = b;
        loop {
            if matches!(cur.box_type, BoxType::Text(_)) {
                let wrapped = cur.text_flow_first_offset.is_none()
                    && cur.text_lines.as_ref().is_some_and(|t| t.len() > 1);
                return wrapped.then_some(path);
            }
            if !matches!(cur.box_type, BoxType::Inline) || cur.style.display.is_atomic_inline() {
                return None;
            }
            let mut in_flow = cur.children.iter().enumerate().filter(|(_, c)| {
                c.float == Float::None && !matches!(c.position, Position::Absolute | Position::Fixed)
            });
            let (i, only) = in_flow.next()?;
            if in_flow.next().is_some() {
                return None;
            }
            path.push(i);
            cur = only;
        }
    }

    /// YT-CARD-SUBTITLE: align, line by line, each non-atomic inline that holds one wrapped text
    /// run (`wrapped_text_path`: `<span>`, `<b><span>`, a custom element) under Center/Right
    /// (css-text-3 §7.1). Such an inline is recorded once per visual line, every record starting
    /// at it. Moving it as one box (the record pass) left every line at its left edge, plus one
    /// offset per record.
    ///
    /// Taken when the inline starts its first record and has no more records than visual lines,
    /// alone in all but the last. Line 0 counts the inline's left edges (margin, border, padding
    /// of the inlines on the path) and the middle lines align alone. The last line counts its
    /// right edges and, when its record also holds what follows the inline (` B`, a link, another
    /// span: R1 on #1407), aligns with that content as ONE line, which is placed after the
    /// inline's tail. Following content that wraps itself is not taken. Returns the records it
    /// aligned; the rest go through `apply_text_align_offset` as before.
    pub(crate) fn align_wrapped_inline_records(
        children: &mut [LayoutBox],
        records: &[(usize, usize, f32)],
        text_align: TextAlign,
    ) -> Vec<bool> {
        let mut aligned = vec![false; records.len()];
        if !matches!(text_align, TextAlign::Right | TextAlign::Center) {
            return aligned;
        }
        fn in_flow(c: &LayoutBox) -> bool {
            c.float == Float::None && !matches!(c.position, Position::Absolute | Position::Fixed)
        }
        fn wraps(c: &LayoutBox) -> bool {
            c.text_lines.as_ref().is_some_and(|t| t.len() > 1) || c.children.iter().any(wraps)
        }
        let align_in = |avail: f32, w: f32| match text_align {
            TextAlign::Right => (avail - w).max(0.0),
            _ => ((avail - w) / 2.0).max(0.0),
        };
        let mut r = 0;
        while r < records.len() {
            let (start, end, _) = records[r];
            let i = start;
            let eligible_start = i < end
                && in_flow(&children[i])
                && !records[..r].iter().any(|&(s, e, _)| s <= i && i < e);
            let path = if eligible_start { Self::wrapped_text_path(&children[i]) } else { None };
            let Some(path) = path else {
                r += 1;
                continue;
            };
            let group: Vec<usize> = (r..records.len()).take_while(|&k| records[k].0 == i).collect();
            let last = *group.last().expect("the group holds record r");
            let last_end = records[last].1;
            let text = path.iter().fold(&children[i], |b, &j| &b.children[j]);
            let n = text.text_lines.as_ref().map_or(0, Vec::len);
            let alone_before = group[..group.len() - 1]
                .iter()
                .all(|&k| (i + 1..records[k].1).all(|j| !in_flow(&children[j])));
            let followers: Vec<usize> = (i + 1..last_end).filter(|&j| in_flow(&children[j])).collect();
            if group.len() > n || n < 2 || !alone_before || followers.iter().any(|&j| wraps(&children[j])) {
                r += 1;
                continue;
            }
            let outer = children[i].dimensions.margin_box();
            let lines = text.text_lines.as_ref().expect("n > 1 lines");
            let lead = text.dimensions.content.x - outer.x;
            let trail = (outer.x + outer.width
                - (text.dimensions.content.x + text.dimensions.content.width))
                .max(0.0);
            let tail = lines[n - 1].width + trail;
            let follow: f32 = followers.iter().map(|&j| children[j].dimensions.margin_box().width).sum();
            // A record per visual line at most (a run of lines can share one): later lines take
            // the last record's band.
            let avail = |k: usize| records[group[k.min(group.len() - 1)]].2;
            let o0 = align_in(avail(0), lead + lines[0].width);
            let o_last = align_in(avail(n - 1), tail + follow);
            let xs: Vec<f32> = (1..n)
                .map(|k| {
                    let at = if k == n - 1 { o_last } else { align_in(avail(k), lines[k].width) };
                    at - o0 - lead
                })
                .collect();
            crate::flex::translate_subtree(&mut children[i], o0, 0.0);
            let text = path.iter().fold(&mut children[i], |b, &j| &mut b.children[j]);
            if let Some(lines) = text.text_lines.as_mut() {
                for (tl, x) in lines.iter_mut().skip(1).zip(xs) {
                    tl.x_offset = x;
                }
            }
            // What follows on the last line goes after the inline's tail, in order.
            let mut x = outer.x + o_last + tail;
            for &j in &followers {
                let dx = x - children[j].dimensions.margin_box().x;
                crate::flex::translate_subtree(&mut children[j], dx, 0.0);
                x += children[j].dimensions.margin_box().width;
            }
            for &k in &group {
                aligned[k] = true;
            }
            r = last + 1;
        }
        aligned
    }

    /// IFC Slice B2: align the CLOSED visual lines of a phase-5 mid-line
    /// text split under Center/Right.
    ///
    /// Line 0 mixes prior inline siblings with the text's FIRST visual
    /// line, so everything on it shifts by ONE offset computed from the
    /// assembled line's width — the first fragment ends up FLOW ⊕ ALIGN
    /// (`x_offset = first_line_offset + O₀`), never re-aligned as if it
    /// owned the whole line. Middle lines belong wholly to the run and
    /// align independently. The LAST line is left untouched: it stays open
    /// for following siblings and is aligned by the recorded-lines pass
    /// (`apply_text_align_offset`) when it closes.
    ///
    /// Under Left/Justify this is a no-op — FLOW offsets are already final.
    ///
    /// Beside floats each visual line aligns within its own band
    /// (`FloatContext::line_band`, `floats` in the container's content
    /// coordinates, whose top is `container_y`): line 0 with the band the
    /// flow gave it (line height `band_h`), the others at the run's line
    /// height.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn align_split_close(
        children: &mut [LayoutBox],
        line_start: usize,
        text_index: usize,
        container_width: f32,
        text_align: TextAlign,
        floats: &FloatContext,
        container_y: f32,
        band_h: f32,
    ) {
        if !matches!(text_align, TextAlign::Right | TextAlign::Center) {
            return;
        }
        let run = &children[text_index];
        let Some(text_lines) = run.text_lines.as_ref() else {
            return;
        };
        let n = text_lines.len();
        if n < 2 {
            return;
        }
        let top = run.dimensions.content.y - container_y;
        let lh = run.dimensions.content.height / n as f32;
        let band = |k: usize| {
            if k == 0 {
                floats.line_band(top, band_h, container_width)
            } else {
                floats.line_band(top + k as f32 * lh, lh, container_width)
            }
        };
        let (left0, width0) = band(0);
        let flow0 = text_lines[0].x_offset;
        let line0_width = flow0 - left0 + text_lines[0].width;
        let align_in = |avail: f32, w: f32| match text_align {
            TextAlign::Right => (avail - w).max(0.0),
            TextAlign::Center => ((avail - w) / 2.0).max(0.0),
            _ => 0.0,
        };
        let middle: Vec<f32> = (1..n - 1)
            .map(|k| {
                let (left, avail) = band(k);
                left + align_in(avail, text_lines[k].width)
            })
            .collect();
        let o0 = align_in(width0, line0_width);
        if o0 > 0.0 {
            let (prior, rest) = children.split_at_mut(text_index);
            for sib in &mut prior[line_start..] {
                // A prior sibling that is itself a mid-line split shares
                // this line box only through ITS last visual line —
                // shifting the whole box would drag its earlier lines
                // along.
                if sib.text_flow_first_offset.is_some() {
                    if let Some(tls) = sib.text_lines.as_mut() {
                        if let Some(last) = tls.last_mut() {
                            last.x_offset += o0;
                        }
                        continue;
                    }
                }
                crate::flex::translate_subtree(sib, o0, 0.0);
            }
            if let Some(tls) = rest[0].text_lines.as_mut() {
                tls[0].x_offset = flow0 + o0;
            }
        }
        // Middle lines (0 and last excluded): pure per-line alignment.
        if let Some(tls) = children[text_index].text_lines.as_mut() {
            for (tl, x) in tls[1..n - 1].iter_mut().zip(middle) {
                tl.x_offset = x;
            }
        }
    }
}
