use super::{BorderRadius, DisplayCommand, DisplayList, ObjectFit};
use crate::{
    list_box_row_height, text_input_spacing, BoxType, FormControlType, LayoutBox, Rect,
    TextControlKind, PASSWORD_MASK,
};
use rustkit_css::{Color, Length};

impl DisplayList {
    /// Render replaced content (images).
    pub(super) fn render_replaced_content(&mut self, layout_box: &LayoutBox) {
        match &layout_box.box_type {
            BoxType::Image {
                url,
                natural_width,
                natural_height,
            } => {
                let dims = &layout_box.dimensions;
                let container = Rect {
                    x: dims.content.x,
                    y: dims.content.y,
                    width: dims.content.width,
                    height: dims.content.height,
                };

                // Parse object-fit from style
                let object_fit = match layout_box.style.object_fit.as_str() {
                    "fill" => ObjectFit::Fill,
                    "contain" => ObjectFit::Contain,
                    "cover" => ObjectFit::Cover,
                    "none" => ObjectFit::None,
                    "scale-down" => ObjectFit::ScaleDown,
                    // Unknown keyword falls back to the INITIAL value (fill,
                    // CSS Images 3 §5.5), not to a different behaviour. The
                    // old `contain` fallback silently letterboxed anything
                    // whose object-fit failed to parse.
                    _ => ObjectFit::Fill,
                };

                // Generate image display command
                self.backgrounds.has_resources = true;
                let cmd = crate::images::render_image(
                    url,
                    container,
                    *natural_width,
                    *natural_height,
                    object_fit,
                    layout_box.style.object_position,
                    layout_box.style.object_position_offset,
                    layout_box.style.opacity,
                    layout_box.style.color,
                );

                // Replaced content is trimmed to the content edge curve
                // (CSS Backgrounds 3 §5.3): the border radius inset by the
                // border and padding beside each corner. `img { border-radius:
                // 50% }` is how most avatars are written, with no
                // `overflow: hidden` box around them.
                let radius = self.border_radius_px(layout_box);
                let (b, p) = (&dims.border, &dims.padding);
                let content_radius = BorderRadius {
                    top_left: radius.top_left.inset(b.left + p.left, b.top + p.top),
                    top_right: radius.top_right.inset(b.right + p.right, b.top + p.top),
                    bottom_right: radius
                        .bottom_right
                        .inset(b.right + p.right, b.bottom + p.bottom),
                    bottom_left: radius.bottom_left.inset(b.left + p.left, b.bottom + p.bottom),
                };
                if content_radius.is_zero() {
                    self.commands.push(cmd);
                } else {
                    self.commands.push(DisplayCommand::PushClipRounded {
                        rect: container,
                        radius: content_radius,
                    });
                    self.commands.push(cmd);
                    self.commands.push(DisplayCommand::PopClip);
                }
            }
            BoxType::FormControl(control) => {
                self.render_form_control(layout_box, control);
            }
            _ => {}
        }
    }

    /// Render a form control.
    pub(super) fn render_form_control(&mut self, layout_box: &LayoutBox, control: &FormControlType) {
        let dims = &layout_box.dimensions;
        let rect = Rect {
            x: dims.content.x,
            y: dims.content.y,
            width: dims.content.width,
            height: dims.content.height,
        };

        let font_size = match layout_box.style.font_size {
            Length::Px(px) => px,
            _ => 16.0,
        };

        let text_color = layout_box.style.color;
        let bg_color = layout_box.style.background_color;
        let border_color = layout_box.style.border_top_color;
        // The control's painted frame: 1px (the UA border stand-in) unless
        // the author removed it. `border: none` on a styled search box drew
        // a 1px frame anyway and seated the text 1px right of Chrome's
        // (shelf's command input). An author width is the frame (CH2.B18c:
        // `border: 40px solid` painted a 1px hairline; Chromium 143 paints
        // 40). `Length::Zero` is the unset UA default, as in
        // `content_box_control_extra`; an author `0px` paints none. Widths
        // snap as Chromium's do (0 < w < 1 paints 1, else floor). The frame
        // is one width for all four sides, so it follows the author only
        // when the four sides agree; otherwise (e.g. `border-top: 0` on a
        // bordered input) it keeps the old frame rather than painting the
        // top side's width everywhere.
        let style = &layout_box.style;
        let side = |s: rustkit_css::BorderStyle, w: &Length| -> Option<f32> {
            if s == rustkit_css::BorderStyle::None {
                return Some(0.0);
            }
            match w {
                Length::Zero => None,
                Length::Percent(_) | Length::Auto => Some(1.0),
                w => {
                    let px = w.to_px(font_size, self.root_font_size, 0.0).max(0.0);
                    Some(if px > 0.0 && px < 1.0 { 1.0 } else { px.floor() })
                }
            }
        };
        let sides = [
            side(style.border_top_style, &style.border_top_width),
            side(style.border_right_style, &style.border_right_width),
            side(style.border_bottom_style, &style.border_bottom_width),
            side(style.border_left_style, &style.border_left_width),
        ];
        let border_width = if sides.iter().all(|s| *s == sides[0]) {
            sides[0].unwrap_or(1.0)
        } else if style.border_top_style == rustkit_css::BorderStyle::None {
            0.0
        } else {
            1.0
        };
        // The box's own decorations are the author's (CB1b). Its background
        // was painted under this by `render_background`, with its radius
        // and image layers; the control commands re-filled the box square
        // over it (chrome.html's rounded Mode select painted square). An
        // author frame, every side an explicit width, is painted here as a
        // border ring, with its radius and dashes (the new-tab button's
        // `1px dashed` painted solid); the commands' own frame is only the
        // stand-in of a control without one.
        let author_frame = sides.iter().all(|w| w.is_some_and(|w| w > 0.0));
        if author_frame {
            let widths = sides.map(|w| w.unwrap_or(0.0));
            let radius = self.border_radius_px(layout_box);
            self.paint_border_ring(&layout_box.style, rect, widths, radius);
        }
        let font_family = layout_box.style.font_family.clone();
        let font_weight = layout_box.style.font_weight.0;
        // Same resolution layout_form_control composes the box from, so the
        // painter's text seat and the box's height agree on the padding.
        // `rem` resolves against the root font: settings' `padding: 0.5rem
        // 0.75rem` read as 0 here while the box was sized with it, so every
        // select/number label sat on the control's left border.
        let root_font_size = self.root_font_size;
        let padding = {
            let px = |l: &Length| match l {
                Length::Px(v) => *v,
                Length::Em(em) => em * font_size,
                Length::Rem(rem) => rem * root_font_size,
                _ => 0.0,
            };
            [
                px(&layout_box.style.padding_top),
                px(&layout_box.style.padding_right),
                px(&layout_box.style.padding_bottom),
                px(&layout_box.style.padding_left),
            ]
        };

        match control {
            FormControlType::TextInput {
                value,
                placeholder,
                input_type,
                ..
            } => {
                // A password paints one bullet per character. Masked HERE,
                // so the value is in no display command, dump or frame.
                let password = input_type.eq_ignore_ascii_case("password");
                let value = if password {
                    value.chars().map(|_| PASSWORD_MASK).collect()
                } else {
                    value.clone()
                };
                self.commands.push(DisplayCommand::TextInput {
                    rect,
                    kind: if password {
                        TextControlKind::Password
                    } else {
                        TextControlKind::Text
                    },
                    value,
                    placeholder: placeholder.clone(),
                    font_size,
                    font_family: font_family.clone(),
                    font_weight,
                    padding,
                    text_color,
                    placeholder_color: Color::new(160, 160, 160, 1.0),
                    // The UA layer supplies the default background for form
                    // controls, so an authored `transparent` survives here
                    // instead of being replaced with white at paint time.
                    background_color: Color::TRANSPARENT,
                    border_color: if author_frame {
                        Color::TRANSPARENT
                    } else if border_color.a > 0.0 {
                        border_color
                    } else {
                        Color::new(200, 200, 200, 1.0)
                    },
                    border_width,
                    // Focus and caret come from the engine's live edit state,
                    // carried on the box via `focused_caret` (unblocked by
                    // LayoutBox::node_id).
                    focused: layout_box.focused_caret.is_some(),
                    caret_position: layout_box.focused_caret,
                    selection: layout_box.focused_selection.filter(|_| layout_box.focused_caret.is_some()),
                    spacing: text_input_spacing(&layout_box.style, font_size),
                });
            }
            FormControlType::TextArea {
                value, placeholder, ..
            } => {
                self.commands.push(DisplayCommand::TextInput {
                    rect,
                    kind: TextControlKind::TextArea,
                    value: value.clone(),
                    placeholder: placeholder.clone(),
                    font_size,
                    font_family: font_family.clone(),
                    font_weight,
                    padding,
                    text_color,
                    placeholder_color: Color::new(160, 160, 160, 1.0),
                    // The UA layer supplies the default background for form
                    // controls, so an authored `transparent` survives here
                    // instead of being replaced with white at paint time.
                    background_color: Color::TRANSPARENT,
                    border_color: if author_frame {
                        Color::TRANSPARENT
                    } else if border_color.a > 0.0 {
                        border_color
                    } else {
                        Color::new(200, 200, 200, 1.0)
                    },
                    border_width,
                    focused: layout_box.focused_caret.is_some(),
                    caret_position: layout_box.focused_caret,
                    selection: layout_box.focused_selection.filter(|_| layout_box.focused_caret.is_some()),
                    spacing: text_input_spacing(&layout_box.style, font_size),
                });
            }
            FormControlType::Button { label, .. } => {
                self.commands.push(DisplayCommand::Button {
                    rect,
                    label: label.clone(),
                    font_size,
                    font_family: font_family.clone(),
                    font_weight,
                    padding,
                    text_color: if text_color.a > 0.0 {
                        text_color
                    } else {
                        Color::BLACK
                    },
                    // ButtonFace comes from the UA style (engine), so an
                    // authored `transparent` survives here (CH2.B3).
                    background_color: Color::TRANSPARENT,
                    border_color: if author_frame {
                        Color::TRANSPARENT
                    } else if border_color.a > 0.0 {
                        border_color
                    } else {
                        Color::new(180, 180, 180, 1.0)
                    },
                    border_width,
                    border_radius: 4.0,
                    pressed: false,
                    focused: false,
                });
            }
            FormControlType::Checkbox { checked } => {
                // Draw checkbox as a small rect with optional checkmark
                let check_color = if *checked {
                    text_color
                } else {
                    Color::TRANSPARENT
                };
                self.commands.push(DisplayCommand::SolidColor(
                    if bg_color.a > 0.0 {
                        bg_color
                    } else {
                        Color::WHITE
                    },
                    rect,
                ));
                self.commands.push(DisplayCommand::Border {
                    color: Color::new(150, 150, 150, 1.0),
                    rect,
                    top: 1.0,
                    right: 1.0,
                    bottom: 1.0,
                    left: 1.0,
                });
                if *checked {
                    // Draw a simple checkmark using lines (simplified)
                    let inner = Rect {
                        x: rect.x + 3.0,
                        y: rect.y + 3.0,
                        width: rect.width - 6.0,
                        height: rect.height - 6.0,
                    };
                    self.commands
                        .push(DisplayCommand::SolidColor(check_color, inner));
                }
            }
            FormControlType::Radio { checked, .. } => {
                // Draw radio as a circle (using ellipse)
                self.commands.push(DisplayCommand::FillEllipse {
                    rect,
                    color: if bg_color.a > 0.0 {
                        bg_color
                    } else {
                        Color::WHITE
                    },
                });
                // Outer ring
                self.commands.push(DisplayCommand::StrokeCircle {
                    cx: rect.x + rect.width / 2.0,
                    cy: rect.y + rect.height / 2.0,
                    radius: rect.width / 2.0 - 1.0,
                    color: Color::new(150, 150, 150, 1.0),
                    width: 1.0,
                });
                if *checked {
                    // Inner dot
                    self.commands.push(DisplayCommand::FillCircle {
                        cx: rect.x + rect.width / 2.0,
                        cy: rect.y + rect.height / 2.0,
                        radius: rect.width / 4.0,
                        color: text_color,
                    });
                }
            }
            FormControlType::Select {
                options,
                selected,
                size,
                ..
            } if *size > 1 => {
                self.commands.push(DisplayCommand::ListBox {
                    rect,
                    options: options.clone(),
                    selected: selected.clone(),
                    row_height: list_box_row_height(font_size),
                    font_size,
                    font_family: font_family.clone(),
                    font_weight,
                    text_color,
                    background_color: Color::TRANSPARENT,
                    border_color: if author_frame {
                        Color::TRANSPARENT
                    } else if border_color.a > 0.0 {
                        border_color
                    } else {
                        Color::new(200, 200, 200, 1.0)
                    },
                    border_width,
                });
            }
            FormControlType::Select {
                options,
                selected_index,
                ..
            } => {
                // A drop-down: the selected option's label, and the arrow
                // the painter draws for `MenuList`.
                let display_text = selected_index
                    .and_then(|i| options.get(i))
                    .cloned()
                    .unwrap_or_default();

                // `appearance: none` drops the native parts, the arrow and
                // the label's 4px inset: the label paints as a text field's
                // value does (Chrome 148, form_control_decoration_tests).
                let kind = if layout_box.style.appearance == rustkit_css::Appearance::None {
                    TextControlKind::Text
                } else {
                    TextControlKind::MenuList
                };
                self.commands.push(DisplayCommand::TextInput {
                    rect,
                    kind,
                    value: display_text,
                    placeholder: String::new(),
                    font_size,
                    font_family: font_family.clone(),
                    font_weight,
                    padding,
                    text_color,
                    placeholder_color: Color::new(160, 160, 160, 1.0),
                    // The UA layer supplies the default background for form
                    // controls, so an authored `transparent` survives here
                    // instead of being replaced with white at paint time.
                    background_color: Color::TRANSPARENT,
                    border_color: if author_frame {
                        Color::TRANSPARENT
                    } else if border_color.a > 0.0 {
                        border_color
                    } else {
                        Color::new(200, 200, 200, 1.0)
                    },
                    border_width,
                    focused: false,
                    caret_position: None,
                    selection: None,
                    spacing: crate::forms::TextInputSpacing::default(),
                });
            }
        }
    }
}

