//! # Form Element Layout
//!
//! Layout and rendering support for form elements (input, textarea, button, select).

use crate::{ComputedStyle, DisplayCommand, Rect};
use rustkit_css::Color;

/// Input element visual state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InputState {
    #[default]
    Normal,
    Hover,
    Focused,
    Disabled,
}

/// Caret rendering information.
#[derive(Debug, Clone)]
pub struct CaretInfo {
    /// X position of the caret.
    pub x: f32,
    /// Y position of the caret (top).
    pub y: f32,
    /// Height of the caret.
    pub height: f32,
    /// Width of the caret (typically 1-2px).
    pub width: f32,
    /// Caret color.
    pub color: Color,
    /// Whether the caret should be visible (for blinking).
    pub visible: bool,
}

impl Default for CaretInfo {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            height: 16.0,
            width: 1.0,
            color: Color::from_rgb(0, 0, 0),
            visible: true,
        }
    }
}

/// Selection rendering information.
#[derive(Debug, Clone)]
pub struct SelectionInfo {
    /// Selection rectangles (may span multiple lines in textarea).
    pub rects: Vec<Rect>,
    /// Selection background color.
    pub color: Color,
}

impl Default for SelectionInfo {
    fn default() -> Self {
        Self {
            rects: Vec::new(),
            color: Color::new(51, 144, 255, 0.5), // Semi-transparent blue
        }
    }
}

/// Layout information for an input element.
#[derive(Debug, Clone)]
pub struct InputLayout {
    /// Border box (outer bounds).
    pub border_box: Rect,
    /// Content box (where text goes).
    pub content_box: Rect,
    /// Padding for text inside the input.
    pub text_padding: f32,
    /// Visual state.
    pub state: InputState,
    /// Caret info (if focused).
    pub caret: Option<CaretInfo>,
    /// Selection info.
    pub selection: Option<SelectionInfo>,
    /// Placeholder visible.
    pub show_placeholder: bool,
}

impl Default for InputLayout {
    fn default() -> Self {
        Self {
            border_box: Rect::zero(),
            content_box: Rect::zero(),
            text_padding: 4.0,
            state: InputState::Normal,
            caret: None,
            selection: None,
            show_placeholder: false,
        }
    }
}

/// Calculate the position of a caret given text.
pub fn calculate_caret_position(
    text: &str,
    caret_index: usize,
    content_box: &Rect,
    font_size: f32,
) -> CaretInfo {
    let text_before_caret = if caret_index <= text.len() {
        &text[..caret_index]
    } else {
        text
    };

    let text_width = estimate_text_width(text_before_caret, font_size);

    CaretInfo {
        x: content_box.x + text_width,
        y: content_box.y,
        height: font_size * 1.2,
        width: 1.0,
        color: Color::from_rgb(0, 0, 0),
        visible: true,
    }
}

/// The text-spacing properties a text control's value is drawn with
/// (TEXTINPUT-SPACING): `letter-spacing` and `word-spacing` in px, and
/// `text-transform`, which changes the characters drawn, never the value.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TextInputSpacing {
    pub letter_spacing: f32,
    pub word_spacing: f32,
    pub text_transform: rustkit_css::TextTransform,
}

impl TextInputSpacing {
    /// The characters drawn for `value`, and for each character boundary
    /// of `value` (`0..=n`) the index of the drawn character at it: the
    /// transform can change the count (uppercase `ß` draws `SS`), and the
    /// caret and selection are indices into `value`. Character by
    /// character; `capitalize` uppercases the first letter of each word,
    /// a word starting at any grapheme cluster that does not follow a word
    /// character (a letter, a digit, `_`, or an apostrophe after one): as
    /// Chrome 148 does, "(hello" -> "(Hello", "x.y" -> "X.Y", "don't" ->
    /// "Don't", "1imi" stays.
    pub fn display(&self, value: &str) -> (String, Vec<usize>) {
        use rustkit_css::TextTransform as T;
        use unicode_segmentation::UnicodeSegmentation;
        let word = |c: char| c.is_alphanumeric() || c == '_';
        // The first character of each grapheme cluster, by char index.
        let mut heads = vec![false; value.chars().count()];
        let mut at = 0usize;
        for g in value.graphemes(true) {
            heads[at] = true;
            at += g.chars().count();
        }
        let mut shown = String::with_capacity(value.len());
        let mut starts = Vec::with_capacity(value.len() + 1);
        let mut drawn = 0usize;
        // The heads of the two clusters before this one.
        let (mut prev, mut prev2): (Option<char>, Option<char>) = (None, None);
        for (i, c) in value.chars().enumerate() {
            starts.push(drawn);
            let before = shown.len();
            let in_word = match prev {
                Some('\'' | '\u{2019}') => prev2.is_some_and(word),
                Some(p) => word(p),
                None => false,
            };
            match self.text_transform {
                T::Uppercase => shown.extend(c.to_uppercase()),
                T::Lowercase => shown.extend(c.to_lowercase()),
                T::Capitalize if heads[i] && !in_word && c.is_alphabetic() => shown.extend(c.to_uppercase()),
                _ => shown.push(c),
            }
            if heads[i] {
                (prev2, prev) = (prev, Some(c));
            }
            drawn += shown[before..].chars().count();
        }
        starts.push(drawn);
        (shown, starts)
    }

    /// Add the spacing to the advances `shown` (as `display` gives it) is
    /// drawn at, one per character: letter-spacing once per grapheme
    /// cluster, on its last character (a combining mark or the parts of an
    /// emoji sequence are not spaced apart, as Chrome does), the last
    /// cluster included (n x ls, not n - 1), none on a line break; and
    /// word-spacing on each space and no-break space.
    pub fn space(&self, shown: &str, advances: &mut [f32]) {
        use unicode_segmentation::UnicodeSegmentation;
        let mut at = 0usize;
        for g in shown.graphemes(true) {
            at += g.chars().count();
            let Some(advance) = advances.get_mut(at - 1) else { break };
            if g == "\n" || g == "\r\n" {
                continue;
            }
            if g == " " || g == "\u{a0}" {
                *advance += self.word_spacing;
            }
            *advance += self.letter_spacing;
        }
    }
}

/// The rectangles that paint the selected characters `[start, end)` (in
/// characters, not bytes) of a text control's value: one per line the
/// selection touches, lines split at `\n` (a textarea). `origin_x` is where
/// each line's text starts, `top` the first line's top, `line_height` the
/// line pitch; `measure` is the advance width of a piece of text in the
/// control's font, the same measure the caret is placed with, so the
/// highlight ends exactly at the caret.
pub fn calculate_selection_rects(
    text: &str,
    start: usize,
    end: usize,
    origin_x: f32,
    top: f32,
    line_height: f32,
    measure: &dyn Fn(&str) -> f32,
) -> Vec<Rect> {
    let chars: Vec<char> = text.chars().collect();
    let width = |a: usize, b: usize| measure(&chars[a..b].iter().collect::<String>());
    selection_rects_by(&chars, start, end, origin_x, top, line_height, &width)
}

#[cfg(test)]
thread_local! {
    /// How many advances `value_index_at` has read on this thread: the
    /// TEXTINPUT-HITTEST-LINEAR work counter.
    static ADVANCE_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The caret index in `value` nearest to `dx` px from where line `line`
/// (lines split at `\n`) starts, with `starts` and `advances` the drawn
/// text's map and advances (`TextInputSpacing::display`, then the advance
/// each drawn character is painted at): a click or drag point mapped back
/// to the value (CARET-ONE-RUN, TEXTINPUT-SPACING). Only grapheme cluster
/// boundaries are candidates, so a point inside a character the transform
/// expanded (the two S of an uppercase `ß`) snaps to the nearer side of it,
/// and a caret never lands inside a cluster. A point past the end of the
/// line is its end.
pub fn value_index_at(value: &str, starts: &[usize], advances: &[f32], line: usize, dx: f32) -> usize {
    use unicode_segmentation::UnicodeSegmentation;
    let chars: Vec<char> = value.chars().collect();
    let mut line_start = 0usize;
    for _ in 0..line {
        match chars[line_start..].iter().position(|&c| c == '\n') {
            Some(p) => line_start += p + 1,
            None => break,
        }
    }
    let line_end = chars[line_start..].iter().position(|&c| c == '\n').map_or(chars.len(), |p| line_start + p);
    let drawn = |i: usize| starts.get(i).copied().unwrap_or(advances.len()).min(advances.len());
    // The line's drawn advances, summed once: `x[k]` is the x of drawn
    // character `first + k` from the line's start.
    let (first, last) = (drawn(line_start), drawn(line_end).max(drawn(line_start)));
    #[cfg(test)]
    ADVANCE_READS.with(|n| n.set(n.get() + (last - first)));
    let mut x = Vec::with_capacity(last - first + 1);
    x.push(0.0f32);
    for advance in &advances[first..last] {
        x.push(x[x.len() - 1] + advance);
    }
    // The line's grapheme boundaries and their x, in order.
    let mut boundaries: Vec<(usize, f32)> = Vec::new();
    let mut at = 0usize;
    for g in std::iter::once("").chain(value.graphemes(true)) {
        at += g.chars().count();
        if at > line_end {
            break;
        }
        if at >= line_start {
            boundaries.push((at, x[drawn(at).max(first) - first]));
        }
    }
    // The first boundary at or past `dx`, and the one before it: the
    // nearer wins, the earlier on a tie.
    let k = boundaries.partition_point(|&(_, bx)| bx < dx);
    match (k.checked_sub(1).and_then(|k| boundaries.get(k)), boundaries.get(k)) {
        (Some(&(before, bx)), Some(&(after, ax))) => if dx - bx <= ax - dx { before } else { after },
        (Some(&(before, _)), None) => before,
        (None, Some(&(after, _))) => after,
        (None, None) => line_start,
    }
}

/// `calculate_selection_rects` over the advance each character of `text`
/// was painted at (CARET-ONE-RUN: a text control's selection is placed on
/// the advances its value is drawn with, so the highlight ends where the
/// glyphs do). A missing advance counts as zero.
pub fn selection_rects_from_advances(
    text: &str,
    start: usize,
    end: usize,
    origin_x: f32,
    top: f32,
    line_height: f32,
    advances: &[f32],
) -> Vec<Rect> {
    let chars: Vec<char> = text.chars().collect();
    let width = |a: usize, b: usize| advances.iter().take(b).skip(a).sum::<f32>();
    selection_rects_by(&chars, start, end, origin_x, top, line_height, &width)
}

/// The selection rects of characters `[start, end)`, one per line, with
/// `width(a, b)` the width of characters `[a, b)` of one line.
fn selection_rects_by(
    chars: &[char],
    start: usize,
    end: usize,
    origin_x: f32,
    top: f32,
    line_height: f32,
    width: &dyn Fn(usize, usize) -> f32,
) -> Vec<Rect> {
    let total = chars.len();
    let (start, end) = (start.min(total), end.min(total));
    if start >= end {
        return Vec::new();
    }
    let mut rects = Vec::new();
    let mut line_start = 0usize;
    for (index, line) in chars.split(|&c| c == '\n').enumerate() {
        let len = line.len();
        let line_end = line_start + len;
        // The selection covers part of this line, or runs through its
        // newline (an empty line inside a selection still shows a sliver).
        if start <= line_end && end > line_start {
            let from = start.saturating_sub(line_start).min(len);
            let to = end.saturating_sub(line_start).min(len);
            let x = origin_x + width(line_start, line_start + from);
            let mut w = width(line_start + from, line_start + to);
            if end > line_end && w == 0.0 {
                w = (line_height / 4.0).max(1.0);
            }
            if w > 0.0 {
                rects.push(Rect::new(x, top + index as f32 * line_height, w, line_height));
            }
        }
        line_start = line_end + 1;
        if line_start > end {
            break;
        }
    }
    rects
}

/// Estimate text width without proper shaping.
fn estimate_text_width(text: &str, font_size: f32) -> f32 {
    // Rough approximation: average character width is about 0.5-0.6 of font size
    text.chars().count() as f32 * font_size * 0.5
}

/// Generate display commands for an input element.
pub fn render_input(
    layout: &InputLayout,
    value: &str,
    placeholder: &str,
    style: &ComputedStyle,
    is_password: bool,
) -> Vec<DisplayCommand> {
    let mut commands = Vec::new();

    // 1. Background
    let bg_color = match layout.state {
        InputState::Disabled => Color::from_rgb(240, 240, 240), // Grayed out
        _ => style.background_color,
    };
    commands.push(DisplayCommand::SolidColor(bg_color, layout.border_box));

    // 2. Border
    let border_color = match layout.state {
        InputState::Focused => Color::from_rgb(51, 144, 255), // Focus blue
        InputState::Hover => Color::from_rgb(100, 100, 100),
        InputState::Disabled => Color::from_rgb(200, 200, 200),
        _ => style.border_top_color,
    };

    commands.push(DisplayCommand::Border {
        color: border_color,
        rect: layout.border_box,
        top: 1.0,
        right: 1.0,
        bottom: 1.0,
        left: 1.0,
    });

    // 3. Selection background (behind text)
    if let Some(ref selection) = layout.selection {
        for rect in &selection.rects {
            commands.push(DisplayCommand::SolidColor(selection.color, *rect));
        }
    }

    // 4. Text content
    let font_size = match style.font_size {
        rustkit_css::Length::Px(px) => px,
        _ => 14.0,
    };

    let (text_to_render, text_color) = if layout.show_placeholder && value.is_empty() {
        (
            placeholder.to_string(),
            Color::from_rgb(150, 150, 150), // Placeholder gray
        )
    } else if is_password && !value.is_empty() {
        let dots = "●".repeat(value.chars().count());
        (
            dots,
            if layout.state == InputState::Disabled {
                Color::from_rgb(128, 128, 128)
            } else {
                style.color
            },
        )
    } else {
        (
            value.to_string(),
            if layout.state == InputState::Disabled {
                Color::from_rgb(128, 128, 128)
            } else {
                style.color
            },
        )
    };

    if !text_to_render.is_empty() {
        commands.push(DisplayCommand::Text {
            text: text_to_render,
            x: layout.content_box.x,
            y: layout.content_box.y + font_size, // Baseline
            color: text_color,
            font_size,
            font_family: style.font_family.clone(),
            font_weight: style.font_weight.0,
            font_style: match style.font_style {
                rustkit_css::FontStyle::Normal => 0,
                rustkit_css::FontStyle::Italic => 1,
                rustkit_css::FontStyle::Oblique => 2,
            },
            advances: None,
            ascent: None,
            run: None,
            faces: None,
            undilated: false,
        });
    }

    // 5. Caret (on top of text)
    if let Some(ref caret) = layout.caret {
        if caret.visible {
            commands.push(DisplayCommand::SolidColor(
                caret.color,
                Rect::new(caret.x, caret.y, caret.width, caret.height),
            ));
        }
    }

    commands
}

/// Generate display commands for a button element.
pub fn render_button(
    border_box: Rect,
    label: &str,
    style: &ComputedStyle,
    state: InputState,
) -> Vec<DisplayCommand> {
    let mut commands = Vec::new();

    // Background with state-based coloring
    let bg_color = match state {
        InputState::Hover => lighten_color(&style.background_color, 0.1),
        InputState::Focused => style.background_color,
        InputState::Disabled => Color::from_rgb(200, 200, 200),
        _ => style.background_color,
    };
    commands.push(DisplayCommand::SolidColor(bg_color, border_box));

    // Border
    commands.push(DisplayCommand::Border {
        color: style.border_top_color,
        rect: border_box,
        top: 1.0,
        right: 1.0,
        bottom: 1.0,
        left: 1.0,
    });

    // Centered text
    let font_size = match style.font_size {
        rustkit_css::Length::Px(px) => px,
        _ => 14.0,
    };

    let text_width = estimate_text_width(label, font_size);
    let text_x = border_box.x + (border_box.width - text_width) / 2.0;
    let text_y = border_box.y + (border_box.height + font_size) / 2.0;

    let text_color = if state == InputState::Disabled {
        Color::from_rgb(128, 128, 128)
    } else {
        style.color
    };

    commands.push(DisplayCommand::Text {
        text: label.to_string(),
        x: text_x,
        y: text_y,
        color: text_color,
        font_size,
        font_family: style.font_family.clone(),
        font_weight: style.font_weight.0,
        font_style: match style.font_style {
            rustkit_css::FontStyle::Normal => 0,
            rustkit_css::FontStyle::Italic => 1,
            rustkit_css::FontStyle::Oblique => 2,
        },
        advances: None,
        ascent: None,
        run: None,
        faces: None,
        undilated: false,
    });

    commands
}

/// Generate display commands for a checkbox.
pub fn render_checkbox(
    border_box: Rect,
    checked: bool,
    indeterminate: bool,
    state: InputState,
) -> Vec<DisplayCommand> {
    let mut commands = Vec::new();

    // Checkbox box
    let box_size = border_box.height.min(16.0);
    let checkbox_rect = Rect::new(border_box.x, border_box.y, box_size, box_size);

    let bg_color = if checked && state != InputState::Disabled {
        Color::from_rgb(51, 144, 255) // Blue when checked
    } else {
        Color::from_rgb(255, 255, 255)
    };
    commands.push(DisplayCommand::SolidColor(bg_color, checkbox_rect));

    let border_color = match state {
        InputState::Focused => Color::from_rgb(51, 144, 255),
        InputState::Disabled => Color::from_rgb(200, 200, 200),
        _ => Color::from_rgb(150, 150, 150),
    };
    commands.push(DisplayCommand::Border {
        color: border_color,
        rect: checkbox_rect,
        top: 1.0,
        right: 1.0,
        bottom: 1.0,
        left: 1.0,
    });

    // Checkmark or indeterminate line
    if checked || indeterminate {
        let check_color = Color::from_rgb(255, 255, 255);
        if indeterminate {
            // Horizontal line
            let line_rect = Rect::new(
                checkbox_rect.x + 3.0,
                checkbox_rect.y + box_size / 2.0 - 1.0,
                box_size - 6.0,
                2.0,
            );
            commands.push(DisplayCommand::SolidColor(check_color, line_rect));
        } else {
            // Simple checkmark (would be better with paths)
            // Left leg
            commands.push(DisplayCommand::SolidColor(
                check_color,
                Rect::new(
                    checkbox_rect.x + 3.0,
                    checkbox_rect.y + box_size / 2.0,
                    2.0,
                    box_size / 3.0,
                ),
            ));
            // Right leg
            commands.push(DisplayCommand::SolidColor(
                check_color,
                Rect::new(
                    checkbox_rect.x + box_size / 3.0,
                    checkbox_rect.y + 3.0,
                    2.0,
                    box_size - 6.0,
                ),
            ));
        }
    }

    commands
}

/// Generate display commands for a radio button.
pub fn render_radio(border_box: Rect, checked: bool, state: InputState) -> Vec<DisplayCommand> {
    let mut commands = Vec::new();

    // For now, render as a circle approximation (square with note about needing circle support)
    let box_size = border_box.height.min(16.0);
    let radio_rect = Rect::new(border_box.x, border_box.y, box_size, box_size);

    // Outer circle (rendered as square for now)
    let bg_color = Color::from_rgb(255, 255, 255);
    commands.push(DisplayCommand::SolidColor(bg_color, radio_rect));

    let border_color = match state {
        InputState::Focused => Color::from_rgb(51, 144, 255),
        InputState::Disabled => Color::from_rgb(200, 200, 200),
        _ => Color::from_rgb(150, 150, 150),
    };
    commands.push(DisplayCommand::Border {
        color: border_color,
        rect: radio_rect,
        top: 1.0,
        right: 1.0,
        bottom: 1.0,
        left: 1.0,
    });

    // Inner dot when checked
    if checked {
        let dot_color = if state == InputState::Disabled {
            Color::from_rgb(150, 150, 150)
        } else {
            Color::from_rgb(51, 144, 255)
        };
        let dot_size = box_size * 0.5;
        let dot_rect = Rect::new(
            radio_rect.x + (box_size - dot_size) / 2.0,
            radio_rect.y + (box_size - dot_size) / 2.0,
            dot_size,
            dot_size,
        );
        commands.push(DisplayCommand::SolidColor(dot_color, dot_rect));
    }

    commands
}

/// Lighten a color by a factor (0.0 - 1.0).
fn lighten_color(color: &Color, factor: f32) -> Color {
    let factor = factor.clamp(0.0, 1.0);
    Color::new(
        (color.r as f32 + (255.0 - color.r as f32) * factor) as u8,
        (color.g as f32 + (255.0 - color.g as f32) * factor) as u8,
        (color.b as f32 + (255.0 - color.b as f32) * factor) as u8,
        color.a,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TEXTINPUT-HITTEST-LINEAR: one hit test reads each advance of the
    /// line a bounded number of times, whatever the line's length. It
    /// re-summed the line from its start for every candidate boundary: on a
    /// 20,000-character value one hit took ~0.97 s in a debug build, and a
    /// drag runs one per mouse move. The answers stay the nearest boundary.
    #[test]
    fn a_hit_test_reads_each_advance_a_bounded_number_of_times() {
        let n = 2000;
        let value: String = "ab".repeat(n / 2);
        let (_, starts) = TextInputSpacing::default().display(&value);
        let advances = vec![7.0; n];
        for (dx, want) in [(-5.0, 0), (3.4, 0), (3.6, 1), (7000.0, 1000), (7000.0 + 3.6, 1001), (1.0e9, n)] {
            ADVANCE_READS.with(|r| r.set(0));
            assert_eq!(value_index_at(&value, &starts, &advances, 0, dx), want, "dx {dx}");
            let reads = ADVANCE_READS.with(|r| r.get());
            assert!(reads <= 3 * n, "dx {dx}: {reads} advance reads for a {n}-character line");
        }
        // A second line is measured from its own start.
        let two = format!("{value}\nxy");
        let (_, starts) = TextInputSpacing::default().display(&two);
        let advances = vec![7.0; n + 3];
        assert_eq!(value_index_at(&two, &starts, &advances, 1, 7.4), n + 2);
    }

    /// Prometheus's nits on #1739, against Chrome 148.0.7778.216 span
    /// widths: capitalize uppercases a word's first letter after leading
    /// punctuation and after a hyphen or a period ("(Hello", "Hello-World",
    /// "X.Y"), not after a letter's apostrophe, a digit or an underscore
    /// ("Don't", "1imi", "_ab"); letter-spacing is added once per grapheme
    /// cluster (e + combining acute + x: 2; the ZWJ family emoji: 1; a
    /// thumbs-up with a skin tone: 1).
    #[test]
    fn capitalize_follows_word_starts_and_spacing_follows_clusters() {
        use rustkit_css::TextTransform as T;
        let cap = |v: &str| TextInputSpacing { text_transform: T::Capitalize, ..Default::default() }.display(v).0;
        for (value, chrome) in [
            ("(hello", "(Hello"),
            ("hello-world", "Hello-World"),
            ("x.y", "X.Y"),
            ("«abc", "«Abc"),
            ("don't", "Don't"),
            ("1imi", "1imi"),
            ("_ab", "_ab"),
        ] {
            assert_eq!(cap(value), chrome, "capitalize {value:?}");
        }
        let spaced = |text: &str| {
            let mut advances = vec![0.0; text.chars().count()];
            TextInputSpacing { letter_spacing: 10.0, ..Default::default() }.space(text, &mut advances);
            advances.iter().sum::<f32>()
        };
        assert_eq!(spaced("e\u{301}x"), 20.0);
        assert_eq!(spaced("\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}"), 10.0);
        assert_eq!(spaced("a\u{1F44D}\u{1F3FD}b"), 30.0);
        assert_eq!(spaced("a\u{2764}\u{FE0F}b"), 30.0);
    }

    /// TEXTINPUT-SPACING: the drawn text and where each value boundary
    /// lands in it; a transform that changes the count moves every later
    /// index.
    #[test]
    fn a_transform_maps_value_indices_to_drawn_ones() {
        use rustkit_css::TextTransform as T;
        let spacing = |t| TextInputSpacing { text_transform: t, ..Default::default() };
        assert_eq!(spacing(T::Uppercase).display("straße x"), ("STRASSE X".into(), vec![0, 1, 2, 3, 4, 6, 7, 8, 9]));
        assert_eq!(spacing(T::Capitalize).display("bROWN 1imi"), ("BROWN 1imi".into(), (0..=10).collect()));
        assert_eq!(spacing(T::None).display(""), (String::new(), vec![0]));

        let mut advances = [5.0, 3.0, 5.0, 3.0];
        TextInputSpacing { letter_spacing: 1.0, word_spacing: 8.0, ..Default::default() }.space("a b\n", &mut advances);
        assert_eq!(advances, [6.0, 12.0, 6.0, 3.0], "ls after each, the last too; ws on the space; none on the break");
    }

    #[test]
    fn test_caret_position() {
        let content_box = Rect::new(10.0, 10.0, 200.0, 20.0);
        let caret = calculate_caret_position("Hello", 5, &content_box, 14.0);

        assert!(caret.x > content_box.x);
        assert_eq!(caret.y, content_box.y);
        assert!(caret.height > 0.0);
    }

    fn tuples(rects: &[Rect]) -> Vec<(f32, f32, f32, f32)> {
        rects.iter().map(|r| (r.x, r.y, r.width, r.height)).collect()
    }

    #[test]
    fn test_selection_rects() {
        let content_box = Rect::new(10.0, 10.0, 200.0, 20.0);
        let measure = |t: &str| estimate_text_width(t, 14.0);
        let rects = calculate_selection_rects("Hello World", 0, 5, content_box.x, content_box.y, 16.0, &measure);

        assert_eq!(rects.len(), 1);
        assert_eq!(tuples(&rects), vec![(10.0, 10.0, 35.0, 16.0)]);
        // Characters, not bytes; and nothing for a collapsed selection.
        let rects = calculate_selection_rects("héllo", 1, 3, 0.0, 0.0, 16.0, &measure);
        assert_eq!(tuples(&rects), vec![(7.0, 0.0, 14.0, 16.0)]);
        assert!(calculate_selection_rects("abc", 2, 2, 0.0, 0.0, 16.0, &measure).is_empty());
    }

    #[test]
    fn selection_rects_follow_textarea_lines() {
        let measure = |t: &str| t.chars().count() as f32 * 10.0;
        // "ab|c\nde\nf|g": the end of line 0, all of line 1, the start of line 2.
        let rects = calculate_selection_rects("abc\nde\nfg", 2, 8, 5.0, 100.0, 20.0, &measure);
        assert_eq!(
            tuples(&rects),
            vec![(25.0, 100.0, 10.0, 20.0), (5.0, 120.0, 20.0, 20.0), (5.0, 140.0, 10.0, 20.0)]
        );
    }

    #[test]
    fn test_render_input() {
        let layout = InputLayout {
            border_box: Rect::new(0.0, 0.0, 200.0, 30.0),
            content_box: Rect::new(4.0, 4.0, 192.0, 22.0),
            state: InputState::Focused,
            caret: Some(CaretInfo::default()),
            ..Default::default()
        };

        let style = ComputedStyle::new();
        let commands = render_input(&layout, "Hello", "placeholder", &style, false);

        assert!(!commands.is_empty());
    }

    #[test]
    fn test_render_button() {
        let rect = Rect::new(0.0, 0.0, 100.0, 30.0);
        let style = ComputedStyle::new();
        let commands = render_button(rect, "Click me", &style, InputState::Normal);

        assert!(!commands.is_empty());
    }

    #[test]
    fn test_render_checkbox() {
        let rect = Rect::new(0.0, 0.0, 16.0, 16.0);

        let unchecked = render_checkbox(rect, false, false, InputState::Normal);
        let checked = render_checkbox(rect, true, false, InputState::Normal);
        let indeterminate = render_checkbox(rect, false, true, InputState::Normal);

        // Checked should have more commands (for checkmark)
        assert!(checked.len() > unchecked.len());
        assert!(indeterminate.len() > unchecked.len());
    }

    #[test]
    fn test_lighten_color() {
        let color = Color::from_rgb(100, 100, 100);
        let lightened = lighten_color(&color, 0.5);

        assert!(lightened.r > color.r);
        assert!(lightened.g > color.g);
        assert!(lightened.b > color.b);
    }
}
