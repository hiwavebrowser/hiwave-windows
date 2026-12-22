use super::*;

impl Engine {
    /// Export the layout tree for a view as JSON.
    ///
    /// This exports the current layout tree with dimensions for each box,
    /// which can be compared against Chromium's DOMRect data for layout parity testing.
    pub fn export_layout_json(&self, id: EngineViewId, path: &str) -> Result<(), EngineError> {
        let view = self.views.get(&id).ok_or(EngineError::ViewNotFound(id))?;

        let layout = view
            .layout
            .as_ref()
            .ok_or_else(|| EngineError::RenderError("No layout tree available".into()))?;

        // Convert layout tree to JSON-serializable structure

        // SVG shape geometry is indexed from the DOM, not the layout tree:
        // shapes generate no CSS box, so the tree has nothing to walk. Empty
        // when the view has no document, which keeps the export identical to
        // what it was rather than failing.
        // The index keys by the styled markup, and the author paint map is
        // one per engine: another view's relayout since this view's would
        // leave the wrong map in it, so it is recomputed for this view.
        let svg_shapes = match view.document.as_ref() {
            Some(document) => {
                self.cache_svg_paint_styles(document, id, self.view_viewport(id));
                self.inline_svg_shape_index(document)
            }
            None => HashMap::new(),
        };
        let layout_json = layout_box_to_json_under(layout, None, &svg_shapes);

        // Get viewport size from compositor
        let (width, height) = if let Some(presenter) = self.presenter.as_ref() {
            presenter.surface_size(view.viewhost_id).unwrap_or((0, 0))
        } else if let Some(bounds) = view.headless_bounds {
            (bounds.width, bounds.height)
        } else {
            (0, 0)
        };

        let wrapper = layout_export_wrapper(layout_json, width, height);

        let json_str = serde_json::to_string_pretty(&wrapper)
            .map_err(|e| EngineError::RenderError(format!("JSON serialization failed: {}", e)))?;

        std::fs::write(path, json_str)
            .map_err(|e| EngineError::RenderError(format!("Failed to write layout file: {}", e)))?;

        info!(?id, path, "Layout tree exported");
        Ok(())
    }

    /// Export the view's display list — the paint commands built from the
    /// layout tree — as JSON.
    ///
    /// This is the other half of `export_layout_json`. Layout answers "what
    /// box did the engine compute"; this answers "what did it then decide to
    /// paint, in what order". A pixel diff cannot separate the two, so every
    /// paint-stage bug this engine has shipped — the advance contract, the
    /// gradient axis routing, the SVG break — had to be diagnosed by reading
    /// `{:?}` off a trace log. Emitting the list in a walkable form is the
    /// difference between inspecting the boundary and inferring it.
    ///
    /// The command list is FLAT and ORDERED, exactly as the renderer consumes
    /// it. Paint order is load-bearing (later commands cover earlier ones) and
    /// the push/pop clip, stacking-context, and transform commands only make
    /// sense as a sequence, so nesting them into a tree would invent structure
    /// the renderer does not have. `index` is the position in that sequence.
    ///
    /// Commands the exporter has not modelled are emitted as
    /// `{"op": "...", "modelled": false, "debug": "..."}` rather than dropped
    /// or flattened into a lie: an agent can still read the value, and the
    /// `modelled` flag says plainly that the shape is not a stable contract.
    pub fn export_display_list_json(
        &mut self,
        id: EngineViewId,
        path: &str,
    ) -> Result<(), EngineError> {
        use rustkit_layout::DisplayCommand as Cmd;

        self.catch_up_animation_list(id);
        let view = self.views.get(&id).ok_or(EngineError::ViewNotFound(id))?;

        let display_list = view.display_list.as_ref().ok_or_else(|| {
            EngineError::RenderError("No display list available".into())
        })?;

        fn color(c: &rustkit_css::Color) -> serde_json::Value {
            serde_json::json!({ "r": c.r, "g": c.g, "b": c.b, "a": c.a })
        }

        fn rect(r: &rustkit_layout::Rect) -> serde_json::Value {
            serde_json::json!({
                "x": r.x,
                "y": r.y,
                "width": r.width,
                "height": r.height
            })
        }

        fn radius(r: &rustkit_layout::BorderRadius) -> serde_json::Value {
            // The four scalar keys are the horizontal radii, as before radii
            // had two axes; `vertical` carries the other axis.
            serde_json::json!({
                "top_left": r.top_left.h,
                "top_right": r.top_right.h,
                "bottom_right": r.bottom_right.h,
                "bottom_left": r.bottom_left.h,
                "vertical": {
                    "top_left": r.top_left.v,
                    "top_right": r.top_right.v,
                    "bottom_right": r.bottom_right.v,
                    "bottom_left": r.bottom_left.v
                }
            })
        }

        fn stops(list: &[rustkit_css::ColorStop]) -> serde_json::Value {
            serde_json::Value::Array(
                list.iter()
                    .map(|s| {
                        serde_json::json!({
                            "color": color(&s.color),
                            "position": s.position.as_ref().map(|p| format!("{:?}", p))
                        })
                    })
                    .collect(),
            )
        }

        fn command_to_json(cmd: &Cmd) -> serde_json::Value {
            match cmd {
                Cmd::SolidColor(c, r) => serde_json::json!({
                    "op": "solid_color", "color": color(c), "rect": rect(r)
                }),
                Cmd::RoundedRect {
                    color: c,
                    rect: r,
                    radius: rad,
                } => serde_json::json!({
                    "op": "rounded_rect",
                    "color": color(c),
                    "rect": rect(r),
                    "radius": radius(rad)
                }),
                Cmd::Border {
                    color: c,
                    rect: r,
                    top,
                    right,
                    bottom,
                    left,
                } => serde_json::json!({
                    "op": "border",
                    "color": color(c),
                    "rect": rect(r),
                    "widths": {
                        "top": top, "right": right, "bottom": bottom, "left": left
                    }
                }),
                Cmd::Text {
                    text,
                    x,
                    y,
                    color: c,
                    font_size,
                    font_family,
                    font_weight,
                    font_style,
                    advances,
                    ascent,
                    run,
                    faces: _,
                    undilated: _,
                } => serde_json::json!({
                    "op": "text",
                    // The SHAPED-RUN CONTRACT, made visible: the face paint
                    // draws this command with and how many glyphs and
                    // clusters it places. `null` means the command is
                    // painted by walking `text` in `font_family`.
                    "run": run.as_ref().map(|run| serde_json::json!({
                        "face": run.face.postscript_name,
                        "glyphs": run.glyphs.len(),
                        "clusters": run.cluster_advances().len(),
                    })),
                    "text": text,
                    "x": x,
                    "y": y,
                    "color": color(c),
                    "font_size": font_size,
                    "font_family": font_family,
                    "font_weight": font_weight,
                    "font_style": font_style,
                    // The ADVANCE CONTRACT, made visible. `advances: null`
                    // means paint fell back to re-deriving its own metrics
                    // instead of using layout's — the exact condition behind
                    // the width-drift class of bugs, and previously only
                    // observable by reading a trace log.
                    "advances": advances,
                    "ascent": ascent
                }),
                Cmd::TextDecoration {
                    x,
                    y,
                    width,
                    thickness,
                    color: c,
                    style,
                } => serde_json::json!({
                    "op": "text_decoration",
                    "x": x,
                    "y": y,
                    "width": width,
                    "thickness": thickness,
                    "color": color(c),
                    "style": format!("{:?}", style)
                }),
                Cmd::Image {
                    url,
                    src_rect,
                    dest_rect,
                    object_fit,
                    opacity,
                    current_color,
                    ..
                } => serde_json::json!({
                    "op": "image",
                    "url": url,
                    "src_rect": src_rect.as_ref().map(rect),
                    "dest_rect": rect(dest_rect),
                    "object_fit": format!("{:?}", object_fit),
                    "opacity": opacity,
                    "current_color": color(current_color)
                }),
                Cmd::BackgroundImage {
                    url,
                    rect: r,
                    size,
                    position,
                    offset,
                    repeat,
                } => serde_json::json!({
                    "op": "background_image",
                    "url": url,
                    "rect": rect(r),
                    "size": format!("{:?}", size),
                    "position": { "x": position.0, "y": position.1 },
                    "offset": { "x": offset.0, "y": offset.1 },
                    "repeat": format!("{:?}", repeat)
                }),
                Cmd::MaskedColor {
                    color: c,
                    url,
                    rect: r,
                    size,
                    position,
                    offset,
                    repeat,
                } => serde_json::json!({
                    "op": "masked_color",
                    "color": color(c),
                    "url": url,
                    "rect": rect(r),
                    "size": format!("{:?}", size),
                    "position": { "x": position.0, "y": position.1 },
                    "offset": { "x": offset.0, "y": offset.1 },
                    "repeat": format!("{:?}", repeat)
                }),
                Cmd::BoxShadow {
                    offset_x,
                    offset_y,
                    blur_radius,
                    spread_radius,
                    color: c,
                    rect: r,
                    border_radius,
                    inset,
                } => serde_json::json!({
                    "op": "box_shadow",
                    "offset_x": offset_x,
                    "offset_y": offset_y,
                    "blur_radius": blur_radius,
                    "spread_radius": spread_radius,
                    "color": color(c),
                    "rect": rect(r),
                    "border_radius": radius(border_radius),
                    "inset": inset
                }),
                Cmd::LinearGradient {
                    rect: r,
                    direction,
                    stops: s,
                    repeating,
                    border_radius,
                } => serde_json::json!({
                    "op": "linear_gradient",
                    "rect": rect(r),
                    "direction": format!("{:?}", direction),
                    "stops": stops(s),
                    "repeating": repeating,
                    "border_radius": radius(border_radius)
                }),
                Cmd::RadialGradient {
                    rect: r,
                    shape,
                    size,
                    center,
                    stops: s,
                    repeating,
                    border_radius,
                } => serde_json::json!({
                    "op": "radial_gradient",
                    "rect": rect(r),
                    "shape": format!("{:?}", shape),
                    "size": format!("{:?}", size),
                    "center": { "x": center.0, "y": center.1 },
                    "stops": stops(s),
                    "repeating": repeating,
                    "border_radius": radius(border_radius)
                }),
                Cmd::ConicGradient {
                    rect: r,
                    from_angle,
                    center,
                    stops: s,
                    repeating,
                    border_radius,
                } => serde_json::json!({
                    "op": "conic_gradient",
                    "rect": rect(r),
                    "from_angle": from_angle,
                    "center": { "x": center.0, "y": center.1 },
                    "stops": stops(s),
                    "repeating": repeating,
                    "border_radius": radius(border_radius)
                }),
                Cmd::PushClip(r) => serde_json::json!({
                    "op": "push_clip", "rect": rect(r)
                }),
                Cmd::PushClipRounded { rect: r, radius: rad } => serde_json::json!({
                    "op": "push_clip_rounded",
                    "rect": rect(r),
                    "border_radius": radius(rad)
                }),
                Cmd::PushClipPath { rect: r, contours, even_odd } => serde_json::json!({
                    "op": "push_clip_path",
                    "rect": rect(r),
                    "contours": contours
                        .iter()
                        .map(|c| c.iter().map(|(x, y)| [*x, *y]).collect::<Vec<_>>())
                        .collect::<Vec<_>>(),
                    "even_odd": even_odd
                }),
                Cmd::PopClip => serde_json::json!({ "op": "pop_clip" }),
                Cmd::PushStackingContext { z_index, rect: r } => serde_json::json!({
                    "op": "push_stacking_context", "z_index": z_index, "rect": rect(r)
                }),
                Cmd::PopStackingContext => {
                    serde_json::json!({ "op": "pop_stacking_context" })
                }
                Cmd::PushTransform { matrix, origin } => serde_json::json!({
                    "op": "push_transform",
                    "matrix": matrix,
                    "origin": { "x": origin.0, "y": origin.1 }
                }),
                Cmd::PopTransform => serde_json::json!({ "op": "pop_transform" }),
                Cmd::PushOpacity(alpha) => serde_json::json!({ "op": "push_opacity", "opacity": alpha }),
                Cmd::PopOpacity => serde_json::json!({ "op": "pop_opacity" }),
                Cmd::PushFilter(matrix) => serde_json::json!({ "op": "push_filter", "color_matrix": matrix }),
                Cmd::PopFilter => serde_json::json!({ "op": "pop_filter" }),
                Cmd::PushViewportFixed => serde_json::json!({ "op": "push_viewport_fixed" }),
                Cmd::PopViewportFixed => serde_json::json!({ "op": "pop_viewport_fixed" }),
                Cmd::PushWindowSticky(_) => serde_json::json!({ "op": "push_window_sticky" }),
                Cmd::PopWindowSticky => serde_json::json!({ "op": "pop_window_sticky" }),
                // Not yet modelled: form controls, carets, focus rings, and
                // the SVG primitives. Named and dumped rather than dropped.
                other => serde_json::json!({
                    "op": display_command_op_name(other),
                    "modelled": false,
                    "debug": format!("{:?}", other)
                }),
            }
        }

        /// The variant name, for commands the exporter does not model. Kept
        /// separate so an agent can still filter by op without parsing Debug.
        fn display_command_op_name(cmd: &Cmd) -> &'static str {
            match cmd {
                Cmd::TextInput { .. } => "text_input",
                Cmd::ListBox { .. } => "list_box",
                Cmd::Button { .. } => "button",
                Cmd::FocusRing { .. } => "focus_ring",
                Cmd::Caret { .. } => "caret",
                Cmd::BackdropFilter { .. } => "backdrop_filter",
                Cmd::GradientText { .. } => "gradient_text",
                Cmd::FillRect { .. } => "fill_rect",
                Cmd::StrokeRect { .. } => "stroke_rect",
                Cmd::FillCircle { .. } => "fill_circle",
                Cmd::StrokeCircle { .. } => "stroke_circle",
                Cmd::FillEllipse { .. } => "fill_ellipse",
                Cmd::Line { .. } => "line",
                Cmd::Polyline { .. } => "polyline",
                Cmd::FillPolygon { .. } => "fill_polygon",
                Cmd::FillQuads { .. } => "fill_quads",
                Cmd::GradientPolygon { .. } => "gradient_polygon",
                Cmd::StrokePolygon { .. } => "stroke_polygon",
                _ => "unknown",
            }
        }

        let commands: Vec<serde_json::Value> = display_list
            .commands
            .iter()
            .enumerate()
            .map(|(index, cmd)| {
                let mut value = command_to_json(cmd);
                if let Some(object) = value.as_object_mut() {
                    object.insert("index".into(), serde_json::json!(index));
                }
                value
            })
            .collect();

        let (width, height) = self
            .presenter
            .as_ref()
            .and_then(|presenter| presenter.surface_size(view.viewhost_id).ok())
            .unwrap_or((0, 0));

        let wrapper = serde_json::json!({
            "version": 1,
            "viewport": { "width": width, "height": height },
            "count": commands.len(),
            "commands": commands
        });

        let json_str = serde_json::to_string_pretty(&wrapper).map_err(|e| {
            EngineError::RenderError(format!("JSON serialization failed: {}", e))
        })?;

        std::fs::write(path, json_str).map_err(|e| {
            EngineError::RenderError(format!("Failed to write display list file: {}", e))
        })?;

        info!(?id, path, count = display_list.commands.len(), "Display list exported");
        Ok(())
    }

    /// Export the cascade for the elements matching `selector`: the computed
    /// values, and for each declared property the rule that WON plus every
    /// rule it beat.
    ///
    /// Layout answers what box the engine computed and the display list
    /// answers what it painted; neither answers *why*. When a declaration is
    /// parsed, matched, and then silently overridden, both of those tools
    /// report the consequence and none of them report the cause — which is
    /// how seven dead behaviours in this engine were found by hand rather
    /// than by asking it.
    ///
    /// Requires [`Engine::set_style_recording(true)`] before the page was
    /// loaded, and says so rather than returning an empty result: a tool that
    /// answers "no rules" when it simply was not listening is worse than one
    /// that refuses.
    ///
    /// Two limits are reported in the payload rather than papered over:
    ///
    /// - **`origin` is only ever `author` or `author-inline`.** The UA sheet
    ///   is a hardcoded Rust `match` on tag name, not parsed rules, so a
    ///   UA-set property has no selector to cite. Properties with no author
    ///   declaration carry `"winner": null` and `"origin": "user-agent-or-initial"`.
    /// - **`!important` is honoured** (normal pass, then important pass,
    ///   inline last within each). An `important: true` declaration that
    ///   loses to a normal one is a real engine bug, and it is visible here.
    pub fn export_style_json(
        &self,
        id: EngineViewId,
        selector: &str,
        path: &str,
    ) -> Result<(), EngineError> {
        self.views.get(&id).ok_or(EngineError::ViewNotFound(id))?;

        let borrowed = self.lctx.style_trace.borrow();
        let trace = borrowed.as_ref().ok_or_else(|| {
            EngineError::RenderError(
                "style recording is off — call set_style_recording(true) before loading".into(),
            )
        })?;

        let query = SimpleSelector::parse(selector).ok_or_else(|| {
            EngineError::RenderError(format!(
                "hiwave_style understands simple selectors only \
                 (`tag`, `.class`, `#id`, `tag.class`); got {selector:?}"
            ))
        })?;

        let elements: Vec<serde_json::Value> = trace
            .iter()
            .filter(|record| query.matches(record))
            .map(|record| {
                // Winner = highest application order for that property, which
                // is by construction the declaration that wrote the field
                // last. Deriving it from the recorded order rather than
                // re-comparing specificity keeps this from being a second
                // opinion about what the cascade did.
                let mut properties: std::collections::BTreeMap<&str, Vec<&DeclarationRecord>> =
                    std::collections::BTreeMap::new();
                for decl in &record.declarations {
                    properties.entry(decl.property.as_str()).or_default().push(decl);
                }

                let mut declared: Vec<serde_json::Value> = properties
                    .into_iter()
                    .map(|(property, mut decls)| {
                        decls.sort_by_key(|d| d.order);
                        let winner = decls.last().copied();
                        let overridden: Vec<serde_json::Value> = decls
                            [..decls.len().saturating_sub(1)]
                            .iter()
                            .map(|d| Self::declaration_to_json(d))
                            .collect();
                        serde_json::json!({
                            "property": property,
                            "computed": Self::computed_value_of_recorded(record, property),
                            "winner": winner.map(Self::declaration_to_json),
                            "origin": winner.map(|w| w.origin),
                            "overridden": overridden,
                        })
                    })
                    .collect();

                // A property that no author rule set still has a computed
                // value, and "nothing declared this" is an ANSWER — it is how
                // an agent tells "the author's rule lost" apart from "the
                // author never wrote one". Emitting it with a null winner
                // says that; omitting the property entirely would leave the
                // caller unable to distinguish the two without guessing.
                let authored: std::collections::BTreeSet<&str> = record
                    .declarations
                    .iter()
                    .map(|d| d.property.as_str())
                    .collect();
                for property in Self::COMPUTED_PROPERTIES {
                    if authored.contains(property) {
                        continue;
                    }
                    declared.push(serde_json::json!({
                        "property": property,
                        "computed": Self::computed_value_of_recorded(record, property),
                        "winner": serde_json::Value::Null,
                        // Not a cop-out: the UA sheet is a hardcoded match on
                        // tag name rather than parsed rules, so there is no
                        // selector to cite, and the initial value is
                        // indistinguishable from it at this layer.
                        "origin": "user-agent-or-initial",
                        "overridden": [],
                    }));
                }

                let computed: serde_json::Map<String, serde_json::Value> = record
                    .computed
                    .iter()
                    .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
                    .collect();

                serde_json::json!({
                    "tag": record.tag,
                    "id": record.id,
                    "classes": record.classes,
                    "computed": computed,
                    "declared": declared,
                })
            })
            .collect();

        let wrapper = serde_json::json!({
            "version": 1,
            "selector": selector,
            "count": elements.len(),
            "elements": elements,
            "limits": {
                "origins": "author and author-inline only — the UA stylesheet is a \
                            hardcoded match on tag name, not parsed rules, so it has no \
                            selector to cite",
                "important": "honoured: important declarations apply after every normal \
                              one (inline last within each level); an important declaration \
                              that loses to a normal one is an engine bug, not a reporting \
                              artefact",
                "computed_properties": Self::COMPUTED_PROPERTIES,
            }
        });

        let json_str = serde_json::to_string_pretty(&wrapper).map_err(|e| {
            EngineError::RenderError(format!("JSON serialization failed: {}", e))
        })?;
        std::fs::write(path, json_str).map_err(|e| {
            EngineError::RenderError(format!("Failed to write style file: {}", e))
        })?;

        info!(?id, path, selector, count = elements.len(), "Style cascade exported");
        Ok(())
    }

    pub(crate) fn declaration_to_json(d: &DeclarationRecord) -> serde_json::Value {
        let (a, b, c) = d.specificity;
        serde_json::json!({
            "value": d.value,
            "selector": d.selector,
            // usize::MAX marks an inline declaration, which CSS ranks above
            // every selector rather than giving it a tuple.
            "specificity": if a == usize::MAX {
                serde_json::Value::String("inline".into())
            } else {
                serde_json::json!([a, b, c])
            },
            "origin": d.origin,
            "important": d.important,
        })
    }

    /// The computed value for a declared property, or `null` when the
    /// property is a shorthand or otherwise outside the serializable subset.
    pub(crate) fn computed_value_of_recorded(record: &StyleRecord, property: &str) -> serde_json::Value {
        record
            .computed
            .iter()
            .find(|(k, _)| k == property)
            .map(|(_, v)| serde_json::Value::String(v.clone()))
            .unwrap_or(serde_json::Value::Null)
    }
}

/// The TIGHT geometry bbox of a path, in user units, as Chrome's
/// `getBBox()` / `getBoundingClientRect()` report it (stroke excluded).
///
/// A Bezier's bbox is NOT the bbox of its control points — that is a
/// superset — so curves contribute their endpoints plus the interior
/// extrema where the derivative is zero, and arcs are converted to center
/// parameterization (SVG 2 Appendix B.2.4, radii scaled up when too small
/// for the chord) and contribute their endpoints plus every axis extremum
/// the swept angle crosses. Matches Chrome for Testing 148 on the chrome
/// board's logo wave and the inspector's arc icons
/// (`curved_and_arc_paths_report_chromes_tight_bbox`).
pub(crate) fn path_tight_bbox(commands: &[rustkit_svg::PathCommand]) -> Option<(f32, f32, f32, f32)> {
    use rustkit_svg::PathCommand as C;
    let mut points: Vec<(f64, f64)> = Vec::new();
    let (mut cx, mut cy) = (0.0f64, 0.0f64);
    let (mut sx, mut sy) = (0.0f64, 0.0f64);
    // The previous segment's last control point, for S/T reflection: Some
    // only right after a cubic (for S) or a quad (for T).
    let mut last_cubic_ctrl: Option<(f64, f64)> = None;
    let mut last_quad_ctrl: Option<(f64, f64)> = None;

    fn cubic_extrema(p0: f64, p1: f64, p2: f64, p3: f64) -> Vec<f64> {
        // B'(t)/3 = a t^2 + b t + c
        let a = -p0 + 3.0 * p1 - 3.0 * p2 + p3;
        let b = 2.0 * (p0 - 2.0 * p1 + p2);
        let c = p1 - p0;
        let mut ts = Vec::new();
        if a.abs() < 1e-12 {
            if b.abs() > 1e-12 {
                ts.push(-c / b);
            }
        } else {
            let disc = b * b - 4.0 * a * c;
            if disc >= 0.0 {
                let r = disc.sqrt();
                ts.push((-b + r) / (2.0 * a));
                ts.push((-b - r) / (2.0 * a));
            }
        }
        ts.into_iter().filter(|t| *t > 0.0 && *t < 1.0).collect()
    }
    fn cubic_at(p0: f64, p1: f64, p2: f64, p3: f64, t: f64) -> f64 {
        let u = 1.0 - t;
        u * u * u * p0 + 3.0 * u * u * t * p1 + 3.0 * u * t * t * p2 + t * t * t * p3
    }
    fn push_cubic(
        points: &mut Vec<(f64, f64)>,
        p0: (f64, f64),
        p1: (f64, f64),
        p2: (f64, f64),
        p3: (f64, f64),
    ) {
        let mut ts = cubic_extrema(p0.0, p1.0, p2.0, p3.0);
        ts.extend(cubic_extrema(p0.1, p1.1, p2.1, p3.1));
        for t in ts {
            points.push((cubic_at(p0.0, p1.0, p2.0, p3.0, t), cubic_at(p0.1, p1.1, p2.1, p3.1, t)));
        }
        points.push(p3);
    }
    fn push_quad(points: &mut Vec<(f64, f64)>, p0: (f64, f64), p1: (f64, f64), p2: (f64, f64)) {
        // A quad is the cubic with control points p0 + 2/3 (p1 - p0), p2 + 2/3 (p1 - p2).
        let c1 = (p0.0 + 2.0 / 3.0 * (p1.0 - p0.0), p0.1 + 2.0 / 3.0 * (p1.1 - p0.1));
        let c2 = (p2.0 + 2.0 / 3.0 * (p1.0 - p2.0), p2.1 + 2.0 / 3.0 * (p1.1 - p2.1));
        push_cubic(points, p0, c1, c2, p2);
    }
    #[allow(clippy::too_many_arguments)]
    fn push_arc(
        points: &mut Vec<(f64, f64)>,
        p0: (f64, f64),
        rx: f64,
        ry: f64,
        phi_deg: f64,
        large: bool,
        sweep: bool,
        p1: (f64, f64),
    ) {
        points.push(p1);
        let (mut rx, mut ry) = (rx.abs(), ry.abs());
        if rx == 0.0 || ry == 0.0 || p0 == p1 {
            return; // a straight line (or nothing): the endpoints bound it
        }
        let phi = phi_deg.to_radians();
        let (sin_phi, cos_phi) = phi.sin_cos();
        let dx = (p0.0 - p1.0) / 2.0;
        let dy = (p0.1 - p1.1) / 2.0;
        let x1p = cos_phi * dx + sin_phi * dy;
        let y1p = -sin_phi * dx + cos_phi * dy;
        let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
        if lambda > 1.0 {
            let s = lambda.sqrt();
            rx *= s;
            ry *= s;
        }
        let num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p;
        let den = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
        let mut coef = if den == 0.0 { 0.0 } else { (num / den).max(0.0).sqrt() };
        if large == sweep {
            coef = -coef;
        }
        let cxp = coef * rx * y1p / ry;
        let cyp = -coef * ry * x1p / rx;
        let ccx = cos_phi * cxp - sin_phi * cyp + (p0.0 + p1.0) / 2.0;
        let ccy = sin_phi * cxp + cos_phi * cyp + (p0.1 + p1.1) / 2.0;
        let angle = |ux: f64, uy: f64, vx: f64, vy: f64| -> f64 {
            (ux * vy - uy * vx).atan2(ux * vx + uy * vy)
        };
        let ux = (x1p - cxp) / rx;
        let uy = (y1p - cyp) / ry;
        let theta1 = angle(1.0, 0.0, ux, uy);
        let mut dtheta = angle(ux, uy, (-x1p - cxp) / rx, (-y1p - cyp) / ry);
        let tau = std::f64::consts::TAU;
        if !sweep && dtheta > 0.0 {
            dtheta -= tau;
        } else if sweep && dtheta < 0.0 {
            dtheta += tau;
        }
        let at = |t: f64| -> (f64, f64) {
            let (s, c) = t.sin_cos();
            (
                ccx + rx * cos_phi * c - ry * sin_phi * s,
                ccy + rx * sin_phi * c + ry * cos_phi * s,
            )
        };
        // dx/dθ = 0 and dy/dθ = 0, each with its antipode.
        let tx = (-ry * sin_phi).atan2(rx * cos_phi);
        let ty = (ry * cos_phi).atan2(rx * sin_phi);
        let (lo, hi) = if dtheta >= 0.0 {
            (theta1, theta1 + dtheta)
        } else {
            (theta1 + dtheta, theta1)
        };
        for base in [tx, tx + std::f64::consts::PI, ty, ty + std::f64::consts::PI] {
            // Every representative of `base` inside [lo, hi].
            let mut t = base + ((lo - base) / tau).ceil() * tau;
            while t <= hi {
                points.push(at(t));
                t += tau;
            }
        }
    }

    for cmd in commands {
        let mut cubic_ctrl = None;
        let mut quad_ctrl = None;
        match *cmd {
            C::MoveTo(x, y) => {
                (cx, cy) = (x as f64, y as f64);
                (sx, sy) = (cx, cy);
                points.push((cx, cy));
            }
            C::MoveToRel(dx, dy) => {
                (cx, cy) = (cx + dx as f64, cy + dy as f64);
                (sx, sy) = (cx, cy);
                points.push((cx, cy));
            }
            C::LineTo(x, y) => {
                (cx, cy) = (x as f64, y as f64);
                points.push((cx, cy));
            }
            C::LineToRel(dx, dy) => {
                (cx, cy) = (cx + dx as f64, cy + dy as f64);
                points.push((cx, cy));
            }
            C::HorizontalTo(x) => {
                cx = x as f64;
                points.push((cx, cy));
            }
            C::HorizontalToRel(dx) => {
                cx += dx as f64;
                points.push((cx, cy));
            }
            C::VerticalTo(y) => {
                cy = y as f64;
                points.push((cx, cy));
            }
            C::VerticalToRel(dy) => {
                cy += dy as f64;
                points.push((cx, cy));
            }
            C::CubicTo(x1, y1, x2, y2, x, y) | C::CubicToRel(x1, y1, x2, y2, x, y) => {
                let rel = matches!(cmd, C::CubicToRel(..));
                let (ox, oy) = if rel { (cx, cy) } else { (0.0, 0.0) };
                let c1 = (ox + x1 as f64, oy + y1 as f64);
                let c2 = (ox + x2 as f64, oy + y2 as f64);
                let end = (ox + x as f64, oy + y as f64);
                push_cubic(&mut points, (cx, cy), c1, c2, end);
                cubic_ctrl = Some(c2);
                (cx, cy) = end;
            }
            C::SmoothCubicTo(x2, y2, x, y) | C::SmoothCubicToRel(x2, y2, x, y) => {
                let rel = matches!(cmd, C::SmoothCubicToRel(..));
                let (ox, oy) = if rel { (cx, cy) } else { (0.0, 0.0) };
                let c1 = last_cubic_ctrl.map_or((cx, cy), |(px, py)| (2.0 * cx - px, 2.0 * cy - py));
                let c2 = (ox + x2 as f64, oy + y2 as f64);
                let end = (ox + x as f64, oy + y as f64);
                push_cubic(&mut points, (cx, cy), c1, c2, end);
                cubic_ctrl = Some(c2);
                (cx, cy) = end;
            }
            C::QuadTo(x1, y1, x, y) | C::QuadToRel(x1, y1, x, y) => {
                let rel = matches!(cmd, C::QuadToRel(..));
                let (ox, oy) = if rel { (cx, cy) } else { (0.0, 0.0) };
                let c = (ox + x1 as f64, oy + y1 as f64);
                let end = (ox + x as f64, oy + y as f64);
                push_quad(&mut points, (cx, cy), c, end);
                quad_ctrl = Some(c);
                (cx, cy) = end;
            }
            C::SmoothQuadTo(x, y) | C::SmoothQuadToRel(x, y) => {
                let rel = matches!(cmd, C::SmoothQuadToRel(..));
                let (ox, oy) = if rel { (cx, cy) } else { (0.0, 0.0) };
                let c = last_quad_ctrl.map_or((cx, cy), |(px, py)| (2.0 * cx - px, 2.0 * cy - py));
                let end = (ox + x as f64, oy + y as f64);
                push_quad(&mut points, (cx, cy), c, end);
                quad_ctrl = Some(c);
                (cx, cy) = end;
            }
            C::ArcTo(rx, ry, rot, large, sweep, x, y)
            | C::ArcToRel(rx, ry, rot, large, sweep, x, y) => {
                let rel = matches!(cmd, C::ArcToRel(..));
                let (ox, oy) = if rel { (cx, cy) } else { (0.0, 0.0) };
                let end = (ox + x as f64, oy + y as f64);
                push_arc(&mut points, (cx, cy), rx as f64, ry as f64, rot as f64, large, sweep, end);
                (cx, cy) = end;
            }
            C::Close => {
                (cx, cy) = (sx, sy);
            }
        }
        last_cubic_ctrl = cubic_ctrl;
        last_quad_ctrl = quad_ctrl;
    }
    let pts: Vec<(f32, f32)> = points.iter().map(|&(x, y)| (x as f32, y as f32)).collect();
    bounds_of_points(&pts)
}

/// The user-space geometry bbox of one SVG shape element, or `None` where the
/// shape is one this exporter does not model EXACTLY.
///
/// Refusing is the correct failure: the element is then absent from
/// `layout.json`, Gate A files it as `missing_box` and scores it UNMEASURED,
/// and "unmeasured is never green". A box emitted from arithmetic that is
/// merely close would be compared and believed.
pub(crate) fn svg_shape_user_bbox(
    tag: &str,
    attributes: &rustkit_dom::AttrMap,
) -> Option<(f32, f32, f32, f32)> {
    let num = |name: &str, default: f32| -> f32 {
        attributes
            .get(name)
            .and_then(|v| v.trim().parse::<f32>().ok())
            .unwrap_or(default)
    };
    match tag {
        "circle" => {
            let r = num("r", 0.0);
            // r <= 0 disables rendering (SVG 1.1 §9.3); Chrome's capture
            // skips the zero-size rect, so emitting one would be a phantom.
            (r > 0.0).then(|| {
                let (cx, cy) = (num("cx", 0.0), num("cy", 0.0));
                (cx - r, cy - r, 2.0 * r, 2.0 * r)
            })
        }
        "ellipse" => {
            let (rx, ry) = (num("rx", 0.0), num("ry", 0.0));
            (rx > 0.0 && ry > 0.0).then(|| {
                let (cx, cy) = (num("cx", 0.0), num("cy", 0.0));
                (cx - rx, cy - ry, 2.0 * rx, 2.0 * ry)
            })
        }
        "rect" => {
            let (w, h) = (num("width", 0.0), num("height", 0.0));
            (w > 0.0 && h > 0.0).then(|| (num("x", 0.0), num("y", 0.0), w, h))
        }
        "line" => {
            let (x1, y1) = (num("x1", 0.0), num("y1", 0.0));
            let (x2, y2) = (num("x2", 0.0), num("y2", 0.0));
            bounds_of_points(&[(x1, y1), (x2, y2)])
        }
        "polyline" | "polygon" => {
            let points = svg_points(attributes.get("points")?);
            bounds_of_points(&points)
        }
        "path" => {
            let commands = rustkit_svg::SvgPath::parse(attributes.get("d")?);
            path_tight_bbox(&commands)
        }
        // Everything else is UNMODELLED and stays unmeasured, deliberately:
        // `text`/`tspan` need shaped glyph extents, a `use`'s box is its
        // instantiated target's (rustkit-svg resolves it at parse time; this
        // exporter does not walk the instance), and
        // `image`/`foreignObject` are their own replaced lanes. Non-rendered
        // elements (`defs`, `title`, gradients, `clipPath`) never reach the
        // baseline at all: the capture skips any rect that is 0x0.
        _ => None,
    }
}

#[cfg(test)]
pub(crate) fn find_svg_border_box(b: &LayoutBox) -> Option<rustkit_layout::Rect> {
    if b.identity().map(|i| i.tag == "svg").unwrap_or(false) {
        return Some(b.dimensions.border_box());
    }
    b.children.iter().find_map(find_svg_border_box)
}

/// The no-inline-svg convenience: every production export goes through
/// `layout_box_to_json_under` with a real shape index.
#[cfg(test)]
pub(crate) fn layout_box_to_json(layout_box: &LayoutBox) -> serde_json::Value {
    layout_box_to_json_under(layout_box, None, &HashMap::new())
}

/// Map an inline `<svg>`'s shape geometry from user units into page space.
///
/// The transform mirrors `SvgDocument::render_with_color` exactly — the same
/// uniform-`min` scale, the same `stretch` escape, the same `min-x`/`min-y`
/// origin shift — because the point is to report the geometry the engine will
/// PAINT, not a second opinion about it. The viewport is the CONTENT box,
/// which is what `render_image` passes as its container.
///
/// `None` wherever the mapping is not the one the painter uses: no viewBox
/// (an svg sized without one puts its shapes in raw user units, which is a
/// different lane and unverified here), a degenerate viewBox, or a non-default
/// `object-fit` (which would make the paint dest differ from the content box). Chrome's
/// default `preserveAspectRatio="xMidYMid"` also CENTERS letterboxed content
/// and `render_with_color` does not, so a non-square fit is refused rather
/// than reported from a transform known to differ.
pub(crate) fn svg_shape_children_json(
    layout_box: &LayoutBox,
    shapes: &HashMap<String, InlineSvgShapes>,
    effective_transform: Option<[f32; 6]>,
) -> Option<Vec<serde_json::Value>> {
    let identity = layout_box.identity()?;
    if identity.tag != "svg" {
        return None;
    }
    let BoxType::Image { url, .. } = &layout_box.box_type else {
        return None;
    };
    let entry = shapes.get(url)?;
    let view_box = entry.view_box?;
    if !(view_box.width > 0.0 && view_box.height > 0.0) {
        return None;
    }
    if !matches!(layout_box.style.object_fit.as_str(), "fill" | "") {
        return None;
    }

    let content = &layout_box.dimensions.content;
    let (scale_x, scale_y) = {
        let (sx, sy) = (
            content.width / view_box.width,
            content.height / view_box.height,
        );
        match entry.stretch {
            true => (sx, sy),
            false => {
                let s = sx.min(sy);
                // A letterboxed fit is where the painter and Chrome's
                // xMidYMid centering part company; refuse rather than report.
                if (sx - sy).abs() > 1e-4 {
                    return None;
                }
                (s, s)
            }
        }
    };
    let origin_x = content.x - view_box.min_x * scale_x;
    let origin_y = content.y - view_box.min_y * scale_y;

    let prefix = &identity.selector;
    Some(
        entry
            .shapes
            .iter()
            .map(|shape| {
                let (x, y, w, h) =
                    (origin_x + shape.x * scale_x, origin_y + shape.y * scale_y, shape.width * scale_x, shape.height * scale_y);
                let rect = serde_json::json!({ "x": x, "y": y, "width": w, "height": h });
                let mut shape_json = serde_json::json!({
                    // NOT a CSS box, and named so no reader treats it as one.
                    "type": "svg_shape",
                    "tag": shape.tag,
                    "selector": format!("{prefix} > {}", shape.selector),
                    // An SVG shape has no box model, so there is one rect and
                    // `border_box` carries it: Gate A reads `border_box` and
                    // falls back to `rect`, and the two must not disagree.
                    "rect": rect,
                    "border_box": rect,
                });
                // The `<svg>`'s transform (its own composed with its ancestors') applies to its
                // shapes too, and `getBoundingClientRect()` on a shape is post-transform, so a
                // shape gets the same `visual_border_box` a transformed CSS box gets
                // (SVG-SHAPE-TRANSFORM: the inspector's rotated DOM toggle, Chrome for Testing
                // 148: its 2.5x5 path reads 5x2.5). Only the CSS transform chain of the `<svg>`
                // box and its ancestors is applied: a transform on the shape itself (CSS
                // `transform` on a `<path>`, or a `transform` attribute on a shape or `<g>`) is
                // not in this rect, where Chrome's would include it.
                if let (Some(m), Some(object)) = (effective_transform, shape_json.as_object_mut()) {
                    let (vx, vy, vw, vh) = transformed_bounds(m, x, y, w, h);
                    object.insert(
                        "visual_border_box".into(),
                        serde_json::json!({ "x": vx, "y": vy, "width": vw, "height": vh }),
                    );
                }
                shape_json
            })
            .collect(),
    )
}

/// `ancestor` is the composed transform of everything above this box, in page
/// space. `None` means no transform is in effect and the layout rect IS the
/// visual rect, so nothing extra is emitted.
pub(crate) fn layout_box_to_json_under(
    layout_box: &LayoutBox,
    ancestor: Option<[f32; 6]>,
    svg_shapes: &HashMap<String, InlineSvgShapes>,
) -> serde_json::Value {
    let effective = match (ancestor, own_transform_affine(layout_box)) {
        (None, None) => None,
        (Some(a), None) => Some(a),
        (None, Some(o)) => Some(o),
        (Some(a), Some(o)) => Some(compose_affine(a, o)),
    };

    // Element identity, when this box came from a DOM element. Absent
    // on anonymous and text boxes — the geometry oracle must SKIP
    // those rather than pair them positionally with Chrome elements.
    // Emitting a placeholder here would manufacture geometry failures.
    let mut value = layout_box_body_to_json(layout_box, effective, svg_shapes);
    if let (Some(identity), Some(object)) = (layout_box.identity(), value.as_object_mut()) {
        object.insert("element_id".into(), identity.element_id.into());
        object.insert("tag".into(), identity.tag.clone().into());
        object.insert("selector".into(), identity.selector.clone().into());
    }

    // An inline `<svg>`'s shape elements have no CSS box, so they are not in
    // the layout tree; they are attached here, where identity already is,
    // because that is what they are — a join key plus the geometry the paint
    // lane will use. See `SvgShapeBox`.
    if let (Some(children), Some(object)) = (
        svg_shape_children_json(layout_box, svg_shapes, effective),
        value.as_object_mut(),
    ) {
        if !children.is_empty() {
            object.insert("children".into(), children.into());
        }
    }
    value
}

pub(crate) fn rect_to_json(rect: &rustkit_layout::Rect) -> serde_json::Value {
    serde_json::json!({
        "x": rect.x,
        "y": rect.y,
        "width": rect.width,
        "height": rect.height,
    })
}

pub(crate) fn layout_box_body_to_json(
    layout_box: &LayoutBox,
    effective_transform: Option<[f32; 6]>,
    svg_shapes: &HashMap<String, InlineSvgShapes>,
) -> serde_json::Value {
    let dims = &layout_box.dimensions;
    let content = &dims.content;
    let margin_box = dims.margin_box();
    let padding_box = dims.padding_box();
    let border_box = dims.border_box();

    let box_type = match &layout_box.box_type {
        BoxType::Block => "block",
        BoxType::Inline => "inline",
        BoxType::AnonymousBlock => "anonymous_block",
        BoxType::LineBreak => "line_break",
        BoxType::Text(t) => {
            return serde_json::json!({
                "type": "text",
                "text": t.chars().take(50).collect::<String>(),
                "rect": {
                    "x": content.x,
                    "y": content.y,
                    "width": content.width,
                    "height": content.height
                }
            })
        }
        // Replaced elements and form controls carry the four box-model rects
        // like any other element box. `rect` (the CONTENT rect) stays for
        // existing consumers, but it must not be the only rect: Chrome's
        // baseline is `getBoundingClientRect`, i.e. the BORDER box, and the
        // geometry oracle falls back to `rect` when `border_box` is absent —
        // so a bordered image was set up to be compared content-box against
        // border-box and to read a constant deficit as a layout defect.
        BoxType::Image {
            natural_width,
            natural_height,
            ..
        } => {
            return serde_json::json!({
                "type": "image",
                "natural_width": natural_width,
                "natural_height": natural_height,
                "rect": rect_to_json(content),
                "content_rect": rect_to_json(content),
                "padding_box": rect_to_json(&padding_box),
                "border_box": rect_to_json(&border_box),
                "margin_box": rect_to_json(&margin_box),
            })
        }
        BoxType::FormControl(ctrl) => {
            return serde_json::json!({
                "type": "form_control",
                "control_type": format!("{:?}", ctrl),
                "rect": rect_to_json(content),
                "content_rect": rect_to_json(content),
                "padding_box": rect_to_json(&padding_box),
                "border_box": rect_to_json(&border_box),
                "margin_box": rect_to_json(&margin_box),
            })
        }
    };

    let children: Vec<serde_json::Value> = layout_box
        .children
        .iter()
        .map(|child| layout_box_to_json_under(child, effective_transform, svg_shapes))
        .collect();

    let mut json = serde_json::json!({
        "type": box_type,
        "content_rect": {
            "x": content.x,
            "y": content.y,
            "width": content.width,
            "height": content.height
        },
        "padding_box": {
            "x": padding_box.x,
            "y": padding_box.y,
            "width": padding_box.width,
            "height": padding_box.height
        },
        "border_box": {
            "x": border_box.x,
            "y": border_box.y,
            "width": border_box.width,
            "height": border_box.height
        },
        "margin_box": {
            "x": margin_box.x,
            "y": margin_box.y,
            "width": margin_box.width,
            "height": margin_box.height
        },
        "margin": {
            "top": dims.margin.top,
            "right": dims.margin.right,
            "bottom": dims.margin.bottom,
            "left": dims.margin.left
        },
        "padding": {
            "top": dims.padding.top,
            "right": dims.padding.right,
            "bottom": dims.padding.bottom,
            "left": dims.padding.left
        },
        "border": {
            "top": dims.border.top,
            "right": dims.border.right,
            "bottom": dims.border.bottom,
            "left": dims.border.left
        },
        "children": children
    });

    // An inline whose text wrapped has SEVERAL fragments in Chrome and one
    // box here; `getBoundingClientRect()` returns their union. Emitted
    // alongside `border_box` for the same reason `visual_border_box` is: the
    // layout rect keeps its meaning for every other reader, and the oracle
    // gets the quantity Chrome's baseline actually is. See
    // `LayoutBox::inline_fragment_union` for the measurement that motivated
    // it. Absent on everything else, so a box with one fragment has no second
    // rect to disagree about.
    let fragment_union = layout_box.inline_fragment_union();
    if let (Some(u), Some(object)) = (fragment_union, json.as_object_mut()) {
        object.insert("fragment_union_border_box".into(), rect_to_json(&u));
    }

    // CSS transforms do not change layout, so `border_box` above stays the
    // LAYOUT rect — Gate B's attributable join and the scroll-extent readers
    // want that box, and quietly redefining it would move them all.
    //
    // Chrome's committed baselines are `getBoundingClientRect()`, which is
    // post-transform. Comparing a layout rect against it reports the
    // renderer's own translate as a layout defect: sticky-scroll's
    // `.overflow-content` (`translate(-50%, -50%)`) read 139.53px out of
    // place while its layout position was correct. So the visual rect is
    // emitted ALONGSIDE, and only where a transform is actually in effect —
    // an untransformed box has no second rect to disagree about.
    //
    // The rect the transform is applied TO is the fragment union where there
    // is one: both corrections answer "which quantity is Chrome's rect", and
    // applying one of them to the pre-correction box would hand the oracle a
    // rect that is right about the transform and wrong about the fragments.
    if let (Some(m), Some(object)) = (effective_transform, json.as_object_mut()) {
        let source = fragment_union.unwrap_or(border_box);
        let (vx, vy, vw, vh) =
            transformed_bounds(m, source.x, source.y, source.width, source.height);
        object.insert(
            "visual_border_box".into(),
            serde_json::json!({ "x": vx, "y": vy, "width": vw, "height": vh }),
        );
    }

    json
}

/// A text-like `<input>`, a `<textarea>`, or an element in editable content
/// (the nearest `contenteditable` attribute is "", "true" or
/// "plaintext-only").
pub(crate) fn is_text_field(node: &std::rc::Rc<rustkit_dom::Node>) -> bool {
    use rustkit_dom::forms::InputType;
    match node.tag_name().map(str::to_ascii_lowercase).as_deref() {
        Some("textarea") => return true,
        Some("input") => {
            let ty = node.get_attribute("type").unwrap_or("").to_ascii_lowercase();
            return InputType::from_str(&ty).is_text_input();
        }
        _ => {}
    }
    let mut cur = Some(node.clone());
    while let Some(n) = cur {
        if let Some(v) = n.get_attribute("contenteditable") {
            let v = v.to_ascii_lowercase();
            if v.is_empty() || v == "true" || v == "plaintext-only" {
                return true;
            }
            if v == "false" {
                return false;
            }
        }
        cur = n.parent();
    }
    false
}
