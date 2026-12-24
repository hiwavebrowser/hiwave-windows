use super::{paint0_probe, DisplayCommand, DisplayList, TextDecorationStyleValue, TextOverflowCut};
use crate::{
    apply_text_transform, blink_baseline_offset, measure_text_advanced, measure_text_with_spacing,
    paint_line, run_line_height, seat_metrics, shape_line_advances, BoxType, LayoutBox,
    PaintedLine, Rect, SELECTION_COLOR,
};
use rustkit_css::Length;

impl DisplayList {
    /// Render text with decorations.
    pub(super) fn render_text(&mut self, layout_box: &LayoutBox) {
        if let BoxType::Text(ref raw_text) = layout_box.box_type {
            let style = &layout_box.style;

            let font_size = match &style.font_size {
                Length::Px(px) => *px,
                _ => 16.0,
            };
            // Text at `font-size: 0` has no glyphs to paint.
            if font_size <= 0.0 {
                return;
            }

            let x = layout_box.dimensions.content.x;
            let content_y = layout_box.dimensions.content.y;
            let text_width = layout_box.dimensions.content.width;

            let slot = if self.ellipsis.is_none() {
                self.retained_text.slot(layout_box, raw_text, font_size)
            } else {
                None
            };
            if let Some(key) = slot {
                if self.retained_text.replay(key, raw_text, style, font_size, &mut self.commands) {
                    return;
                }
            }
            let text = apply_text_transform(raw_text, style.text_transform);

            // Calculate half-leading for proper baseline alignment
            // CSS line-height creates extra space above and below the text content
            // The half-leading is split evenly above and below the text
            // (must resolve `normal` exactly as layout did, or the baseline moves)

            // Get font metrics for accurate baseline calculation
            let metrics = measure_text_advanced(
                &text,
                &style.font_family,
                font_size,
                style.font_weight,
                style.font_style,
            );
            let line_height = run_line_height(style, font_size, &metrics);

            // The face the baseline is seated on: united under `normal`,
            // the primary face under an explicit line-height (see
            // `seat_metrics`). Offset from a line's top to the y the text
            // command carries: paint seats the baseline at round(y +
            // seat_ascent), so this is the Blink seat (signed, floored
            // leading; see blink_baseline_offset) minus the fractional ascent.
            let (seat_ascent, seat_descent) = seat_metrics(style, font_size, &text, &metrics);
            let half_leading =
                blink_baseline_offset(line_height, seat_ascent, seat_descent) - seat_ascent;

            // Build the list of lines to emit: wrapped text boxes carry
            // per-line fragments (see LayoutBox::text_lines); single-run
            // boxes emit exactly one line, positioned as before.
            // Tuple: (text, x, y, width, line_top, justify_space) — shadowing
            // the outer names inside the loop keeps the emission code
            // identical for both cases. `line_top` is the line box's top (y
            // minus the half-leading), the key runs on one line share
            // regardless of their own font's leading. `justify_space` is the
            // per-word-separator expansion of a justified line (0 otherwise);
            // the line's width already includes it.
            // The selected characters of this run, and where each line
            // starts in the run's characters (lines drop the collapsed
            // space they broke at, so each is found after the last).
            let selected = self.run_selection(layout_box);
            // The editing caret, as a character of this run.
            let caret_at = self.text_caret.and_then(|(node, offset)| {
                layout_box
                    .text_sources
                    .iter()
                    .find(|s| s.node == node && offset >= s.skip && offset <= s.skip + s.len)
                    .map(|s| s.at + offset - s.skip)
            });
            let mut caret_painted = false;
            let mut line_starts: Vec<usize> = Vec::new();
            if !selected.is_empty() || caret_at.is_some() {
                if let Some(lines) = &layout_box.text_lines {
                    let mut cursor = 0usize;
                    for l in lines.iter().filter(|l| !l.text.is_empty()) {
                        let rest: String = raw_text.chars().skip(cursor).collect();
                        let found = rest.find(l.text.as_str()).map(|b| rest[..b].chars().count()).unwrap_or(0);
                        line_starts.push(cursor + found);
                        cursor += found + l.text.chars().count();
                    }
                }
            }
            // Stream fragments directly into the command buffer. An
            // unwrapped run can give its transformed string to the command.
            let single = layout_box.text_lines.is_none().then_some((
                text, x, content_y + half_leading, text_width, content_y, 0.0,
            ));
            let fragments = layout_box
                .text_lines
                .iter()
                .flatten()
                .enumerate()
                .filter(|(_, l)| !l.text.is_empty())
                .map(|(i, l)| {
                    // ONE definition of where a fragment sits, shared with
                    // the layout export's inline union (TextLine::
                    // fragment_rect). `x`/`content_y` are this box's
                    // content origin, which is what that rule takes.
                    let frag = l.fragment_rect(
                        i,
                        x,
                        content_y,
                        line_height,
                        layout_box.text_line_pitch.unwrap_or(line_height),
                    );
                    (
                        apply_text_transform(&l.text, style.text_transform),
                        frag.x,
                        frag.y + half_leading,
                        frag.width,
                        frag.y,
                        l.justify_space,
                    )
                });

            // PAINT-0 seating probe (RUSTKIT_PAINT_PROBE=1): log the layout
            // half of the glyph seating chain so flat-1.2 vs metrics-normal
            // builds can be diffed line-by-line (forensics 2026-07-16 §4.2).
            for (line_index, (text, x, y, text_width, line_top, justify_space)) in
                fragments.chain(single).enumerate()
            {
                if paint0_probe() {
                    eprintln!(
                        "PAINT0 layout text={:?} fs={} lh={} asc={} desc={} half={} content_y={} y_cmd={}",
                        text.chars().take(16).collect::<String>(),
                        font_size,
                        line_height,
                        seat_ascent,
                        seat_descent,
                        half_leading,
                        content_y,
                        y
                    );
                }
                let line_start = line_starts.get(line_index).copied().unwrap_or(0);
                // ADVANCE CONTRACT: ONE shape call feeds BOTH command types —
                // layout's per-char advances and ascent ride the command so
                // paint places glyphs exactly where layout measured them.
                // (GradientText was skipped by the old continue-before-shape
                // and re-owned pitch + baseline in paint — the last dual
                // text path.)
                let PaintedLine { advances, faces, run: line_run, .. } =
                    paint_line(&text, style, font_size, justify_space).unwrap_or_default();

                // The document selection, behind this line's glyphs: from
                // the advance of the characters before it to the advance
                // of the selected ones, the height of the line box.
                let line_len = text.chars().count();
                for &(from, to) in &selected {
                    let a = from.max(line_start).min(line_start + line_len) - line_start;
                    let b = to.max(line_start).min(line_start + line_len) - line_start;
                    if a >= b {
                        continue;
                    }
                    let width_of = |range: std::ops::Range<usize>| -> f32 {
                        match &advances {
                            Some(adv) => adv.get(range).map(|r| r.iter().sum()).unwrap_or(0.0),
                            None => {
                                let piece: String = text.chars().skip(range.start).take(range.len()).collect();
                                measure_text_advanced(&piece, &style.font_family, font_size, style.font_weight, style.font_style).width
                            }
                        }
                    };
                    let left = x + width_of(0..a);
                    let width = width_of(a..b);
                    if width > 0.0 {
                        self.commands.push(DisplayCommand::SolidColor(
                            SELECTION_COLOR,
                            Rect::new(left, line_top, width, line_height),
                        ));
                    }
                }
                if let Some(at) = caret_at.filter(|at| !caret_painted && *at >= line_start && *at <= line_start + line_len) {
                    let before = at - line_start;
                    let offset: f32 = match &advances {
                        Some(adv) => adv.iter().take(before).sum(),
                        None => {
                            let piece: String = text.chars().take(before).collect();
                            measure_text_advanced(&piece, &style.font_family, font_size, style.font_weight, style.font_style)
                                .width
                        }
                    };
                    self.commands.push(DisplayCommand::Caret {
                        x: x + offset,
                        y: line_top,
                        height: line_height,
                        color: style.color,
                    });
                    caret_painted = true;
                }

                // `text-overflow: ellipsis` on the enclosing block container
                // (css-overflow-3 §5.1): cut the run at the block's content
                // edge and paint `…` in the run's own font. Without per-char
                // advances there is nothing to cut against — the run paints
                // as laid out and the clip alone applies.
                let (text, advances, faces, text_width, line_run) = match (self.ellipsis.as_mut(), &advances) {
                    (Some(scope), Some(adv)) => {
                        let ellipsis_advance = shape_line_advances("\u{2026}", style, font_size)
                            .and_then(|a| a.first().copied())
                            .unwrap_or_else(|| {
                                measure_text_with_spacing(
                                    "\u{2026}",
                                    &style.font_family,
                                    font_size,
                                    style.font_weight,
                                    style.font_style,
                                    0.0,
                                    0.0,
                                )
                                .width
                            });
                        match scope.cut(&text, x, line_top, adv, ellipsis_advance) {
                            TextOverflowCut::Keep => (text, advances, faces, text_width, line_run),
                            TextOverflowCut::Hide => continue,
                            TextOverflowCut::Cut {
                                text,
                                advances,
                                width,
                            } => {
                                // The run is cut where the characters were:
                                // the kept glyphs, then the ellipsis shaped
                                // alone in the same face (as its advance was).
                                let kept = advances.len().saturating_sub(1);
                                let ellipsis = paint_line("\u{2026}", style, font_size, 0.0);
                                // The faces are cut the same way; the
                                // ellipsis carries the face it was shaped in.
                                let faces = faces.map(|f| {
                                    let mut cut: Vec<_> = f.into_iter().take(kept).collect();
                                    cut.push(
                                        ellipsis
                                            .as_ref()
                                            .and_then(|e| e.first_face)
                                            .unwrap_or(rustkit_text::GlyphFace::Primary),
                                    );
                                    cut
                                });
                                let line_run = line_run.and_then(|run| {
                                    ellipsis
                                        .as_ref()
                                        .and_then(|tail| tail.run.as_deref())
                                        .and_then(|tail| run.cut_with_tail(kept, tail))
                                        .map(std::sync::Arc::new)
                                });
                                (text, Some(advances), faces, width, line_run)
                            }
                        }
                    }
                    _ => (text, advances, faces, text_width, line_run),
                };

                // Check if this is gradient text (background-clip: text with gradient and transparent fill)
                let is_gradient_text = style.background_clip == rustkit_css::BackgroundClip::Text
                    && style.webkit_text_fill_color == Some(rustkit_css::Color::TRANSPARENT)
                    && style.background_gradient.is_some();

                if is_gradient_text {
                    // Emit gradient text command
                    if let Some(gradient) = &style.background_gradient {
                        self.commands.push(DisplayCommand::GradientText {
                            text,
                            x,
                            y,
                            font_size,
                            font_family: style.font_family.clone(),
                            font_weight: style.font_weight.0,
                            font_style: match style.font_style {
                                rustkit_css::FontStyle::Normal => 0,
                                rustkit_css::FontStyle::Italic => 1,
                                rustkit_css::FontStyle::Oblique => 2,
                            },
                            gradient: gradient.clone(),
                            rect: Rect::new(x, y, text_width, line_height),
                            advances,
                            ascent: Some(seat_ascent),
                            faces,
                        });
                        continue; // Skip regular text rendering for this line
                    }
                }

                let decoration_line = style.text_decoration_line;
                let decorated = decoration_line.underline
                    || decoration_line.overline
                    || decoration_line.line_through;
                let decoration_metrics = decorated.then(|| {
                    measure_text_advanced(
                        &text,
                        &style.font_family,
                        font_size,
                        style.font_weight,
                        style.font_style,
                    )
                });
                self.commands.push(DisplayCommand::Text {
                    text,
                    x,
                    y,
                    color: style.color,
                    font_size,
                    font_family: style.font_family.clone(),
                    font_weight: style.font_weight.0,
                    font_style: match style.font_style {
                        rustkit_css::FontStyle::Normal => 0,
                        rustkit_css::FontStyle::Italic => 1,
                        rustkit_css::FontStyle::Oblique => 2,
                    },
                    advances,
                    ascent: Some(seat_ascent),
                    run: line_run,
                    faces,
                    undilated: !style.text_dilated(),
                });
                if let Some(key) = slot {
                    self.retained_text.record(key, half_leading, &self.commands);
                }

                // Draw text decorations
                if let Some(metrics) = decoration_metrics {
                    let decoration_color = style.text_decoration_color.unwrap_or(style.color);
                    let decoration_style = match style.text_decoration_style {
                        rustkit_css::TextDecorationStyle::Solid => TextDecorationStyleValue::Solid,
                        rustkit_css::TextDecorationStyle::Double => {
                            TextDecorationStyleValue::Double
                        }
                        rustkit_css::TextDecorationStyle::Dotted => {
                            TextDecorationStyleValue::Dotted
                        }
                        rustkit_css::TextDecorationStyle::Dashed => {
                            TextDecorationStyleValue::Dashed
                        }
                        rustkit_css::TextDecorationStyle::Wavy => TextDecorationStyleValue::Wavy,
                    };

                    // Calculate thickness from style or font metrics
                    let thickness = match style.text_decoration_thickness {
                        Length::Px(px) => px,
                        Length::Em(em) => em * font_size,
                        _ => {
                            // Use font metrics if available, otherwise fallback
                            if metrics.underline_thickness > 0.0 {
                                metrics.underline_thickness
                            } else {
                                font_size / 14.0
                            }
                        }
                    };

                    // Use actual metrics for positioning
                    let ascent = if metrics.ascent > 0.0 {
                        metrics.ascent
                    } else {
                        font_size * 0.8
                    };

                    // Underline: position below baseline using font metrics
                    if decoration_line.underline {
                        let underline_y = if metrics.underline_offset != 0.0 {
                            // Font provides underline position (negative = below baseline)
                            y + ascent - metrics.underline_offset
                        } else {
                            // Fallback: position slightly below baseline
                            y + ascent + font_size * 0.1
                        };

                        self.commands.push(DisplayCommand::TextDecoration {
                            x,
                            y: underline_y,
                            width: text_width,
                            thickness,
                            color: decoration_color,
                            style: decoration_style,
                        });
                    }

                    // Overline: position at top of text
                    if decoration_line.overline {
                        let overline_y = if metrics.overline_offset != 0.0 {
                            y + ascent - metrics.overline_offset
                        } else {
                            y // At top of text box
                        };

                        self.commands.push(DisplayCommand::TextDecoration {
                            x,
                            y: overline_y,
                            width: text_width,
                            thickness,
                            color: decoration_color,
                            style: decoration_style,
                        });
                    }

                    // Line-through (strikethrough): position at middle of x-height
                    if decoration_line.line_through {
                        let strikethrough_y = if metrics.strikethrough_offset != 0.0 {
                            y + ascent - metrics.strikethrough_offset
                        } else {
                            // Fallback: approximately middle of x-height
                            y + ascent * 0.35
                        };

                        self.commands.push(DisplayCommand::TextDecoration {
                            x,
                            y: strikethrough_y,
                            width: text_width,
                            thickness,
                            color: decoration_color,
                            style: decoration_style,
                        });
                    }
                }
            } // end per-line loop
        }
    }
}
