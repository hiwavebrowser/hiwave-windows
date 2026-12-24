use super::*;

impl layout_ctx::LayoutCtx {
    pub(crate) fn build_layout_from_node_with_styles(
        &self,
        node: &Rc<Node>,
        stylesheets: &[Stylesheet],
        css_vars: &HashMap<String, String>,
        ancestors: &[Ancestor],
    ) -> LayoutBox {
        self.build_layout_from_parent_style_and_path(
            node,
            stylesheets,
            css_vars,
            ancestors,
            None,
            &[],
            SiblingContext::SOLE.with_children(Engine::node_has_children(node)),
            "",
            &Cell::new(0),
            false,
        )
    }
}

impl Engine {

    /// `:empty` input: any element or text child (whitespace included —
    /// Selectors 4 §14.5 counts it); comments do not count.
    pub(crate) fn node_has_children(node: &Rc<Node>) -> bool {
        node.children().iter().any(|c| {
            matches!(
                c.node_type,
                NodeType::Element { .. } | NodeType::Text(_)
            )
        })
    }

}

impl layout_ctx::LayoutCtx {
    /// Build a layout box, additionally threading the element-identity context
    /// the geometry oracle needs.
    ///
    /// `selector_path` is this element's Chrome-style path built from tag /
    /// class / nth-of-type segments, e.g. `body > div.container`. It is `"body"`
    /// for the body element and `""` when identity is not being tracked. Note
    /// this is the path used to build DESCENDANT paths, which is not always the
    /// reported selector: an element with an `id` reports `#id`, but its
    /// children still hang off the full path, exactly as Chrome's capture does.
    ///
    /// `element_ids` is a document-order counter shared across one build.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_layout_from_parent_style_and_path(
        &self,
        node: &Rc<Node>,
        stylesheets: &[Stylesheet],
        css_vars: &HashMap<String, String>,
        ancestors: &[Ancestor],
        parent_style: Option<&ComputedStyle>,
        siblings_before: &[SiblingKey],
        sib: SiblingContext,
        selector_path: &str,
        element_ids: &Cell<usize>,
        in_foreign_content: bool,
    ) -> LayoutBox {
        match &node.node_type {
            NodeType::Element {
                tag_name,
                attributes,
                ..
            } => {
                let tag_lower = lower_tag(tag_name);
                // A checkbox or radio button is styled and painted from its
                // live checkedness, not from its `checked` attribute; the
                // elements under the pointer are styled as hovered.
                let live = self.live_attributes(node, &tag_lower, attributes);
                let attributes = &*live;
                // `:has()` reads this element's subtree and siblings.
                let _relational = RelationalNodeScope::enter(Some(node.clone()));

                // Skip rendering for certain elements
                let is_hidden = matches!(
                    &*tag_lower,
                    "head" | "title" | "meta" | "link" | "script" | "style" | "noscript"
                );

                if is_hidden {
                    // Return an empty block for hidden elements
                    return LayoutBox::new(BoxType::Block, ComputedStyle::new());
                }
                #[cfg(test)]
                BUILT_ELEMENTS.with(|c| c.set(c.get() + 1));

                let (mut style, share_id, may_animate) = if let Some(saved) =
                    root_restyle::reuse(node.id.raw(), attributes.get("class").map(String::as_str))
                {
                    (saved, None, false)
                } else {
                    // Rules of other trees that reach this element: its shadow
                    // tree's `:host` rules, its slot's `::slotted` rules.
                    let own_rules =
                        shadow_tree::OwnRules::install(node, &tag_lower, attributes, ancestors, sib);
                    // Create computed style based on element, attributes, and stylesheets
                    let (mut style, share_id) = style_share_tracked(|| {
                        memoized_element_style(node.id, node.parent().map(|p| p.id), || {
                            self.compute_style_for_element(
                                tag_name,
                                attributes,
                                stylesheets,
                                css_vars,
                                ancestors,
                                siblings_before,
                                sib,
                                parent_style,
                            )
                        })
                    });
                    drop(own_rules);
                    // Transitions: start what this cascade's changes call for
                    // and overlay the running ones (after the memo, so the
                    // memo keeps the cascade's own result).
                    let may_animate = self.animate_style(node.id.raw(), &mut style, stylesheets);
                    // TRANS-F: a registered custom property moves. What reads
                    // it (`var()` in this element's own declarations) is
                    // cascaded again with the moving values; what the
                    // animations set over the cascade is carried across.
                    if let Some(values) = self.take_custom_overlay(node.id.raw()) {
                        let cascaded = self.cascaded_style(node.id.raw());
                        let _override = registered_props::OverrideScope::install(values);
                        let own_rules =
                            shadow_tree::OwnRules::install(node, &tag_lower, attributes, ancestors, sib);
                        let mut fresh = self.compute_style_for_element(
                            tag_name,
                            attributes,
                            stylesheets,
                            css_vars,
                            ancestors,
                            siblings_before,
                            sib,
                            parent_style,
                        );
                        drop(own_rules);
                        if let Some(cascaded) = cascaded {
                            animations::carry_animated(&cascaded, &style, &mut fresh);
                        }
                        fresh.custom_properties = style.custom_properties.clone();
                        *style = fresh;
                    }
                    // Its memo entry is the bare cascade, and transitions and animations are applied
                    // after it: an element that animates, or may (it names an animation or a
                    // transition), hands its children values its entry does not show. A retained
                    // build treats it as changed, so they cascade (#1246 R1 item 1).
                    if may_animate {
                        note_retained_animating(node.id);
                    }

                    self.resolve_computed_values(&mut style, parent_style);
                    (rustkit_layout::LayoutStyle::from(style), share_id, may_animate)
                };

                // Check for display: none. The element generates no box,
                // but it and everything under it are styled:
                // `getComputedStyle` reads `none` with the rest of its
                // cascaded values, and a descendant its own (YAHOO-Y1), as
                // in Chrome.
                if style.display == rustkit_css::Display::None {
                    let mut styled = LayoutBox::new(BoxType::Block, style);
                    styled.node_id = Some(node.id.raw());
                    self.note_boxless_style(&styled, parent_style);
                    self.note_hidden_subtree_styles(
                        node,
                        &tag_lower,
                        attributes,
                        stylesheets,
                        css_vars,
                        ancestors,
                        &styled.style,
                        false,
                    );
                    // The empty box handed back says `none`, so the parent
                    // drops it even where an empty block is kept (a flex or
                    // grid item): CH2.B10, chrome.html's hidden panels were
                    // flex items and took a `gap` each.
                    let mut none = ComputedStyle::new();
                    none.display = rustkit_css::Display::None;
                    return LayoutBox::new(BoxType::Block, none);
                }

                // CSS Display 3 §2.7 / CSS 2.1 §9.7: flex and grid items,
                // floats, and absolutely positioned boxes are blockified.
                // `none` and `contents` generate no box, so `blockified`
                // leaves them. An absolute box's float computes to none
                // before that, or a `float: left; position: absolute` span
                // would be blockified twice and still report a float.
                let out_of_flow = matches!(
                    style.position,
                    rustkit_css::Position::Absolute | rustkit_css::Position::Fixed
                );
                if out_of_flow {
                    style.float = rustkit_css::Float::None;
                }
                let is_item = parent_style.is_some_and(|p| p.display.is_flex() || p.display.is_grid());
                let floated = style.float != rustkit_css::Float::None;
                // The root is blockified where `<html>`'s style is computed
                // (layout starts at body). A document with no body builds
                // the html box here, so the same rule applies.
                if tag_lower == "html" && style.display == rustkit_css::Display::Contents {
                    style.display = rustkit_css::Display::Block;
                }
                // An inline-level abspos box keeps its static position on
                // the line (CH2.B25), so layout is told what it was.
                if out_of_flow {
                    style.abspos_was_inline_level = style.display.is_inline_level();
                }
                if is_item || out_of_flow || floated || tag_lower == "html" {
                    style.display = style.display.blockified();
                }

                // Handle replaced elements (images)
                if tag_lower == "img" {
                    // SAME selection rule as discover_images, or the loader
                    // caches under one key and layout looks up another — the
                    // exact cache-miss shape #113 fixed for relative URLs.
                    let (vw, vh) = self.building_viewport().unwrap_or((800.0, 600.0));
                    let env = image_source::Env { viewport_w: vw, viewport_h: vh, dpr: self.building_dpr().max(0.1) };
                    let pick = Engine::pick_image_source(node, attributes, &env);
                    let density = pick.as_ref().map_or(1.0, |p| p.density);
                    let src = pick.map(|p| p.url).unwrap_or_default();

                    // Parse explicit dimensions from attributes: HTML
                    // dimension values, so `245px` is 245, `7xyz` 7, `50%` a
                    // percentage and `+20` nothing (IMG-ATTR-UNITS). Only a
                    // plain number was read, as `f32::parse` reads it.
                    let hint = |name: &str| {
                        attributes
                            .get(name)
                            .and_then(|v| html_dimension(v, false))
                            .and_then(|v| rustkit_css::parse_length(&v))
                    };
                    let (width_hint, height_hint) = (hint("width"), hint("height"));
                    // The px ones also stand in for a natural size the
                    // image does not have yet; a percentage cannot.
                    let px = |l: &Option<rustkit_css::Length>| match l {
                        Some(rustkit_css::Length::Px(v)) => Some(*v),
                        Some(rustkit_css::Length::Zero) => Some(0.0),
                        _ => None,
                    };
                    let explicit_width: Option<f32> = px(&width_hint);
                    let explicit_height: Option<f32> = px(&height_hint);

                    // width=/height= attributes are presentational hints: they set
                    // the used size like CSS width/height (lowest priority), they do
                    // NOT describe the image's natural dimensions. Author CSS wins,
                    // and a declared `auto` is author CSS too (IMG1): `<img
                    // width=300 height=100 style="width:100%; height:auto">` is
                    // as tall as the image's ratio makes it (Chrome 148:
                    // 500x250 for a 2:1 image in a 500px box), not 100. An
                    // `auto` nobody declared is the absence of a size and
                    // takes the hint.
                    if let Some(w) = width_hint {
                        if matches!(style.width, rustkit_css::Length::Auto) && !style.size_declared[0] {
                            style.width = w;
                        }
                    }
                    if let Some(h) = height_hint {
                        if matches!(style.height, rustkit_css::Length::Auto) && !style.size_declared[1] {
                            style.height = h;
                        }
                    }

                    // Resolve the image's real natural size: cache hit, or a
                    // synchronous decode for data: URLs (no network involved) —
                    // the same idiom the paint path uses when uploading images.
                    // Layout previously never consulted ImageManager and gave every
                    // CSS-sized <img> a 150x150 placeholder, so pages sized by
                    // stylesheet rules (not width=/height= attributes) drifted.
                    // Absolute from here on: the box, the cache lookup and
                    // the display command must all use the same key.
                    let src = self
                        .resolve_resource_url(&src)
                        .map(|u| u.to_string())
                        .unwrap_or(src);
                    let (src, density) = self
                        .with_building_lay(|lay| self.img_src_to_paint(lay, node.id.raw(), &src, density))
                        .unwrap_or((src, density));
                    let (natural_width, natural_height) =
                        self.img_natural_size(&src, explicit_width, explicit_height, density);

                    let mut b = LayoutBox::new(
                        BoxType::Image {
                            url: src,
                            natural_width,
                            natural_height,
                        },
                        style,
                    );
                    // An `<img>` was the one element kind whose positioning
                    // never reached its layout box: every other builder
                    // (block, inline, control, inline `<svg>`, pseudo)
                    // transfers it, this one returned the box as built, so a
                    // `position: absolute` image laid out IN FLOW with its
                    // `top/left` ignored, took the line's place, and painted
                    // in the normal-flow bucket. railway's hero (`absolute
                    // inset-0 w-full h-full` in an `absolute inset-0` layer)
                    // kept its 1:1 ratio, 1248x1248 for Chrome's 1248x1700,
                    // because the flow pass has no containing-block height
                    // for it and nothing re-anchored it (HT27 R3).
                    //
                    // REPLACED-FLOAT-AVOID: a static image takes its float and
                    // clear too. A floated `<img>` rode the line as an inline
                    // box, and a cleared block one sat beside the float it
                    // clears (Chrome 148 pins in `replaced_float_avoid_tests`).
                    let positioning = Engine::positioning_of(&b.style);
                    Engine::apply_positioning(&mut b, positioning);
                    Engine::attach_identity(
                        &mut b,
                        selector_path,
                        attributes,
                        &tag_lower,
                        element_ids,
                    );
                    note_snapshot_image(&b, explicit_width, explicit_height);
                    // A click on the image targets the image.
                    b.node_id = Some(node.id.raw());
                    return b;
                }

                // <canvas> is a replaced element whose natural size is its
                // bitmap's: the `width`/`height` attributes (300x150 without
                // them). They are not presentational hints: author CSS
                // width/height stretch the bitmap over the box, and one CSS
                // axis gives the other through the bitmap's ratio. What
                // script draws on its 2D context replaces the image command
                // in the display list (canvas_paint).
                // <iframe> (nested browsing contexts, Stage 3): a replaced
                // element, 300x150 without width/height (which are
                // presentational hints here), whose paint is its frame's
                // display list (`frame_key`).
                if tag_lower == "iframe" && self.nested_contexts.get() {
                    let attr = |name: &str| {
                        attributes
                            .get(name)
                            .and_then(|v| v.trim().trim_end_matches("px").parse::<f32>().ok())
                            .filter(|v| *v >= 0.0)
                    };
                    let mut b = LayoutBox::new(
                        BoxType::Image {
                            url: frame_key(node.id.raw()),
                            natural_width: attr("width").unwrap_or(300.0),
                            natural_height: attr("height").unwrap_or(150.0),
                        },
                        style.clone(),
                    );
                    Engine::transfer_positioning(&mut b, &style);
                    Engine::attach_identity(&mut b, selector_path, attributes, &tag_lower, element_ids);
                    b.node_id = Some(node.id.raw());
                    return b;
                }

                // MEDIA-AVF M1.1: a `<video>` (and an `<audio controls>`) is a replaced
                // box, its fallback children never laid out. With no media loaded it is
                // 300x150 (audio controls 300x54) with no natural ratio
                // (`rustkit_layout::NO_RATIO_KEY_PREFIX`). `width=` / `height=` are
                // presentational hints, as on `<img>`. It paints nothing yet.
                if tag_lower == "video" || (tag_lower == "audio" && attributes.contains_key("controls")) {
                    // HTML dimension values: `245px` is 245, `100%` a percentage.
                    let hint = |name: &str| {
                        attributes
                            .get(name)
                            .and_then(|v| html_dimension(v, false))
                            .and_then(|v| rustkit_css::parse_length(&v))
                    };
                    let mut style = style.clone();
                    if let Some(w) = hint("width") {
                        if matches!(style.width, rustkit_css::Length::Auto) && !style.size_declared[0] {
                            style.width = w;
                        }
                    }
                    if let Some(h) = hint("height") {
                        if matches!(style.height, rustkit_css::Length::Auto) && !style.size_declared[1] {
                            style.height = h;
                        }
                    }
                    // MEDIA-AVF M1.2: once a video's metadata is in, its box takes the
                    // video's size and ratio (Chrome 148: `width=100` on a 64x48 video
                    // is 100x75), under its key `rustkit-video:<node>@<player>` (step 3:
                    // the player's frames paint under it).
                    let video_size = (tag_lower == "video")
                        .then(|| self.with_building_lay(|lay| lay.media_sizes.borrow().get(&node.id.raw()).cloned()))
                        .flatten()
                        .flatten();
                    // A video with no media yet and a loaded `poster` is the poster's size and ratio (Chrome 148: a
                    // 40x30 poster is a 40x30 box, 268 wide gives 268x201); one whose poster is missing or broken
                    // stays 300x150 with no ratio.
                    let target = (tag_lower == "video" && video_size.is_none())
                        .then(|| Engine::video_poster_target(attributes, self.building_base_url().as_ref()))
                        .flatten()
                        .map(|(_, u)| u);
                    let cached = target.as_ref().and_then(|u| self.image_manager.get_cached(u));
                    // A poster still on its way (or that never comes) changes the box when it lands, and a reused
                    // tree refreshes only `<img>` boxes: such a build is not kept. One built from a cached poster is.
                    if target.is_some() && cached.is_none() {
                        note_tree_unusable();
                    }
                    let poster = target
                        .zip(cached)
                        .map(|(u, img)| (u.to_string(), img.natural_width as f32, img.natural_height as f32))
                        .filter(|(_, w, h)| *w > 0.0 && *h > 0.0);
                    let (url, natural_width, natural_height) = match (video_size, poster) {
                        (Some((w, h, key)), _) => (key, w as f32, h as f32),
                        (None, Some(poster)) => poster,
                        (None, None) => (
                            format!("{}{}:{}", rustkit_layout::NO_RATIO_KEY_PREFIX, tag_lower, node.id.raw()),
                            300.0,
                            if tag_lower == "video" { 150.0 } else { 54.0 },
                        ),
                    };
                    let mut b = LayoutBox::new(
                        BoxType::Image {
                            url,
                            natural_width,
                            natural_height,
                        },
                        style.clone(),
                    );
                    Engine::transfer_positioning(&mut b, &style);
                    Engine::attach_identity(&mut b, selector_path, attributes, &tag_lower, element_ids);
                    b.node_id = Some(node.id.raw());
                    // MEDIA-AVF M1 step 5: the controls (a closed user-agent shadow tree,
                    // web_media_controls.js, styled inline) are laid out inside the
                    // replaced box while the element has `controls`.
                    if attributes.contains_key("controls") {
                        if let Some(root) = node.shadow_root() {
                            for child in root.children() {
                                if !matches!(child.node_type, NodeType::Element { .. }) {
                                    continue;
                                }
                                let child_box = self.build_layout_from_parent_style_and_path(
                                    &child,
                                    &[],
                                    css_vars,
                                    &[],
                                    Some(&style),
                                    &[],
                                    SiblingContext::SOLE,
                                    selector_path,
                                    element_ids,
                                    false,
                                );
                                b.children.push(child_box);
                            }
                        }
                    }
                    return b;
                }

                if tag_lower == "canvas" {
                    let (natural_width, natural_height) =
                        canvas_paint::bitmap_size(attributes.get("width"), attributes.get("height"));
                    let mut b = LayoutBox::new(
                        BoxType::Image {
                            url: canvas_paint::canvas_key(node.id.raw()),
                            natural_width,
                            natural_height,
                        },
                        style.clone(),
                    );
                    Engine::transfer_positioning(&mut b, &style);
                    Engine::attach_identity(&mut b, selector_path, attributes, &tag_lower, element_ids);
                    b.node_id = Some(node.id.raw());
                    return b;
                }

                // Inline <svg> is a replaced element: it is sized by its own
                // width=/height= presentational hints (author CSS wins; the
                // CSS replaced-element fallback is 300×150 without them)
                // and its SVG children never generate CSS boxes.
                //
                // Paint rides the <img src=*.svg> lane: relayout's pre-pass
                // serialized this subtree and parsed it into svg_cache under
                // a content-hash key, so an Image box under the same key
                // routes through the display-list vector splice. The build
                // runs with &self, which is why the cache insert cannot
                // happen here; on a cache miss (pre-pass not run, or the
                // subtree failed to parse) the box stays the unpainted
                // replaced block it was before paint existed.
                if tag_lower == "svg" {
                    // SVG-CHILD-COMPUTED-STYLE: its descendants generate no boxes, but script reads
                    // their computed style (a class's `display: none`, an inherited font size). They
                    // are styled like a hidden subtree's, for `getComputedStyle` alone, and only for
                    // an svg whose content a read asked for (`ViewLayout::svg_walked`): a page of a
                    // thousand icons that reads one styles one. From the svg's style before the
                    // replaced box's blockification below.
                    if self.with_building_lay(|lay| lay.svg_walked.borrow().contains(&node.id.raw())) == Some(true) {
                        self.note_hidden_subtree_styles(node, &tag_lower, attributes, stylesheets, css_vars, ancestors, &style, true);
                    } else if RESTYLE_BUILD.with(|b| b.borrow().is_some()) {
                        // #1840 R2: a restyle keeps the notes it does not walk, and these may be
                        // stale under the svg it built. Forgotten, a read finds paint rows alone and
                        // asks for the walk again.
                        self.forget_hidden_notes(node);
                    }
                    let attr_px = |name: &str| {
                        attributes
                            .get(name)
                            .and_then(|v| v.trim().trim_end_matches("px").parse::<f32>().ok())
                    };
                    let key = self.inline_svg_key_for(node);
                    let svg_cache = self.svg_cache.borrow();
                    let cached = svg_cache.get(&key);
                    // A viewBox gives the SVG a ratio but no natural size.
                    // Such a replaced element is not 300×150: with both
                    // axes auto it takes the containing block's width
                    // (CSS 2.1 §10.3.2), and a missing axis follows the
                    // other across the ratio (§10.6.2). google's apps
                    // button (`<svg viewbox="0 0 24 24">`, no size, in a
                    // 24px box) painted its nine dots across 150px.
                    let ratio = cached
                        .and_then(|svg| svg.view_box)
                        .filter(|vb| vb.width > 0.0 && vb.height > 0.0);
                    let (width_attr, height_attr) = (attr_px("width"), attr_px("height"));
                    let height_is_auto =
                        matches!(style.height, rustkit_css::Length::Auto) && height_attr.is_none();
                    if matches!(style.width, rustkit_css::Length::Auto) {
                        style.width = match (width_attr, ratio) {
                            (Some(w), _) => rustkit_css::Length::Px(w),
                            (None, Some(_)) if height_is_auto => rustkit_css::Length::Percent(100.0),
                            (None, Some(_)) => rustkit_css::Length::Auto,
                            (None, None) => rustkit_css::Length::Px(300.0),
                        };
                    }
                    if matches!(style.height, rustkit_css::Length::Auto) {
                        style.height = match (height_attr, ratio) {
                            (Some(h), _) => rustkit_css::Length::Px(h),
                            (None, Some(_)) => rustkit_css::Length::Auto,
                            (None, None) => rustkit_css::Length::Px(150.0),
                        };
                    }
                    let promoted = style.display == rustkit_css::Display::Inline;
                    if promoted {
                        style.display = rustkit_css::Display::InlineBlock;
                    }
                    self.with_building_lay(|lay| {
                        let mut set = lay.svg_inline_display.borrow_mut();
                        if promoted {
                            set.insert(node.id.raw());
                        } else {
                            set.remove(&node.id.raw());
                        }
                    });
                    if let Some(svg) = cached {
                        // With a ratio, the natural size IS the ratio: an
                        // auto axis is derived from it in layout_image.
                        let (natural_width, natural_height) = match ratio {
                            Some(vb) => (vb.width, vb.height),
                            None => svg.get_size(
                                width_attr.unwrap_or(300.0),
                                height_attr.unwrap_or(150.0),
                            ),
                        };
                        let mut svg_box = LayoutBox::new(
                            BoxType::Image {
                                url: key,
                                natural_width,
                                natural_height,
                            },
                            style.clone(),
                        );
                        Engine::transfer_positioning(&mut svg_box, &style);
                        Engine::attach_identity(
                            &mut svg_box,
                            selector_path,
                            attributes,
                            &tag_lower,
                            element_ids,
                        );
                        svg_box.node_id = Some(node.id.raw());
                        return svg_box;
                    }
                    let mut svg_box = LayoutBox::new(BoxType::Block, style.clone());
                    Engine::transfer_positioning(&mut svg_box, &style);
                    Engine::attach_identity(
                        &mut svg_box,
                        selector_path,
                        attributes,
                        &tag_lower,
                        element_ids,
                    );
                    svg_box.node_id = Some(node.id.raw());
                    return svg_box;
                }

                // Handle form controls
                if tag_lower == "input" {
                    let input_type = attributes
                        .get("type")
                        .cloned()
                        .unwrap_or_else(|| "text".to_string());
                    // type=hidden generates NO box (HTML §4.10.5.1.1). We were
                    // rendering Google's hidden CSRF/state fields as a row of
                    // visible hash-string boxes (live, 2026-08-07).
                    if input_type.eq_ignore_ascii_case("hidden") {
                        return LayoutBox::new(BoxType::Block, {
                            let mut st = ComputedStyle::new();
                            st.display = rustkit_css::Display::None;
                            st
                        });
                    }
                    // Read through live edit state when the user has typed
                    // into this field; fall back to the authored value.
                    // The DOM attribute is never rewritten (there is no
                    // set_attribute), so this override is what makes typed
                    // text visible.
                    let value = self
                        .edit_value(node.id.raw())
                        .map(|(v, _)| v)
                        .unwrap_or_else(|| attributes.get("value").cloned().unwrap_or_default());
                    let placeholder = attributes.get("placeholder").cloned().unwrap_or_default();

                    let control = match input_type.as_str() {
                        "checkbox" => rustkit_layout::FormControlType::Checkbox {
                            checked: attributes.contains_key("checked"),
                        },
                        "radio" => rustkit_layout::FormControlType::Radio {
                            checked: attributes.contains_key("checked"),
                            name: attributes.get("name").cloned().unwrap_or_default(),
                        },
                        // Button-type inputs are push buttons sized to their
                        // label (HTML §4.10.5.1.20–22; Chrome: "Submit" 45.5px,
                        // "Reset" 38.8px) — n53 form-controls built each as a
                        // 160px text field.
                        "submit" | "reset" | "button" => {
                            let label = match attributes.get("value") {
                                Some(v) => v.clone(),
                                None => match input_type.as_str() {
                                    "submit" => "Submit".to_string(),
                                    "reset" => "Reset".to_string(),
                                    _ => String::new(),
                                },
                            };
                            rustkit_layout::FormControlType::Button {
                                label,
                                button_type: input_type,
                            }
                        }
                        _ => rustkit_layout::FormControlType::TextInput {
                            value,
                            placeholder,
                            input_type,
                            // SET5: how many characters wide the field is.
                            size: input_size_attribute(attributes.get("size").map(String::as_str)),
                        },
                    };

                    // Stamp identity BEFORE returning. Form controls return
                    // early, so they never reach the general element path's
                    // node_id assignment — which meant a hit test on an input
                    // reported no node and focus could never resolve. The
                    // unit tests missed it by hand-building boxes; only the
                    // production path exercises this.
                    let mut b = LayoutBox::new(BoxType::FormControl(control), style);
                    // Form controls return before the general path's
                    // positioning, so `position: absolute`/`fixed` and the
                    // offsets were never copied: a positioned <input> stayed
                    // in the flow, painted and hit there (#730 follow-up i).
                    Engine::transfer_own_positioning(&mut b);
                    Engine::attach_identity(
                        &mut b,
                        selector_path,
                        attributes,
                        &tag_lower,
                        element_ids,
                    );
                    b.node_id = Some(node.id.raw());
                    if self.building_focus() == Some(node.id) {
                        b.focused_caret = self.edit_caret(node.id.raw());
                        b.focused_selection = self.edit_selection(node.id.raw());
                    }
                    return b;
                }

                if tag_lower == "button" {
                    // A <button> is a flow container in every real engine —
                    // icon buttons (<button><svg/></button>, eBay-class UIs)
                    // have element children and no text. Rendering those as
                    // an opaque FormControl leaf discarded the children and
                    // stamped a literal "Button" placeholder (2026-08-05
                    // live session: whole grids of them). Only text-only
                    // buttons keep the leaf-widget fast path.
                    let has_element_children = node
                        .children()
                        .iter()
                        .any(|c| matches!(c.node_type, NodeType::Element { .. }));

                    if !has_element_children {
                        let text = node.text_content();
                        // CSS Text §4.1.1: under a collapsing white-space
                        // (a button's UA `normal`), runs collapse to one
                        // space and the line's leading/trailing spaces go.
                        // The raw text kept template indentation: chrome.html's
                        // expander measured ~113px for "▾" (Chromium 15.7).
                        let text = match style.white_space {
                            rustkit_css::WhiteSpace::Normal
                            | rustkit_css::WhiteSpace::Nowrap
                            | rustkit_css::WhiteSpace::PreLine => {
                                text.split_whitespace().collect::<Vec<_>>().join(" ")
                            }
                            _ => text,
                        };
                        let label = if text.trim().is_empty() {
                            // No text, no children: an empty button renders
                            // empty, not a placeholder word.
                            attributes.get("value").cloned().unwrap_or_default()
                        } else {
                            text
                        };
                        let button_type = attributes
                            .get("type")
                            .cloned()
                            .unwrap_or_else(|| "button".to_string());

                        let mut b = LayoutBox::new(
                            BoxType::FormControl(rustkit_layout::FormControlType::Button {
                                label,
                                button_type,
                            }),
                            style,
                        );
                        Engine::transfer_own_positioning(&mut b);
                        Engine::attach_identity(
                            &mut b,
                            selector_path,
                            attributes,
                            &tag_lower,
                            element_ids,
                        );
                        // Without its node, a click on the button was hit
                        // on behalf of the button's parent and the button's
                        // own listeners never ran.
                        b.node_id = Some(node.id.raw());
                        return b;
                    }
                    // Element children present: fall through to normal box
                    // construction so the children lay out inside the button.
                }

                if tag_lower == "textarea" {
                    // Same read-through as <input>; a textarea's authored
                    // value is its text content rather than an attribute.
                    let value = self
                        .edit_value(node.id.raw())
                        .map(|(v, _)| v)
                        .unwrap_or_else(|| node.text_content());
                    let placeholder = attributes.get("placeholder").cloned().unwrap_or_default();
                    let rows = attributes
                        .get("rows")
                        .and_then(|r| r.parse().ok())
                        .unwrap_or(2);
                    let cols = attributes
                        .get("cols")
                        .and_then(|c| c.parse().ok())
                        .unwrap_or(20);

                    let mut b = LayoutBox::new(
                        BoxType::FormControl(rustkit_layout::FormControlType::TextArea {
                            value,
                            placeholder,
                            rows,
                            cols,
                        }),
                        style,
                    );
                    Engine::transfer_own_positioning(&mut b);
                    Engine::attach_identity(
                        &mut b,
                        selector_path,
                        attributes,
                        &tag_lower,
                        element_ids,
                    );
                    b.node_id = Some(node.id.raw());
                    if self.building_focus() == Some(node.id) {
                        b.focused_caret = self.edit_caret(node.id.raw());
                        b.focused_selection = self.edit_selection(node.id.raw());
                    }
                    return b;
                }

                if tag_lower == "select" {
                    // The list of options (HTML §4.10.7: option children and
                    // the options of optgroup children, empty ones too, so
                    // indices are `selectedIndex`'s), each selected as
                    // script or the user last set it, else by its
                    // `selected` attribute.
                    let list = select_popup::options_of(node);
                    let live_selected = |o: &select_popup::SelectOption| {
                        self.with_building_lay(|lay| lay.checked_states.borrow().get(&o.node).copied())
                            .flatten()
                            .unwrap_or(o.default_selected)
                    };
                    let entries: Vec<(String, bool)> =
                        list.iter().map(|o| (o.label.clone(), live_selected(o))).collect();

                    // HTML §4.10.10 selectedness: the option carrying
                    // `selected` (the last one, if several) is displayed,
                    // else the first enabled one. Index 0 was hardcoded, so
                    // settings' Tab Decay unit showed "hours" where
                    // `<option value="days" selected>` makes Chrome show
                    // "days".
                    let selected_index = select_popup::displayed_index(&list, live_selected);
                    // What a list box highlights: with `multiple`, every
                    // option carrying `selected`; without, only the last
                    // one. No fallback to the first option — that is the
                    // drop-down's rule (`selected_index` above).
                    let multiple = attributes.contains_key("multiple");
                    let mut selected: Vec<usize> = entries
                        .iter()
                        .enumerate()
                        .filter(|(_, (_, s))| *s)
                        .map(|(i, _)| i)
                        .collect();
                    if !multiple && selected.len() > 1 {
                        selected.drain(..selected.len() - 1);
                    }
                    let options: Vec<String> = entries.into_iter().map(|(t, _)| t).collect();

                    // size > 1 (or `multiple` without size, which Chrome
                    // shows as a 4-row listbox) renders inline rows.
                    let size = attributes
                        .get("size")
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(if multiple { 4 } else { 0 });

                    let mut b = LayoutBox::new(
                        BoxType::FormControl(rustkit_layout::FormControlType::Select {
                            options,
                            selected_index,
                            size,
                            selected,
                        }),
                        style,
                    );
                    Engine::transfer_own_positioning(&mut b);
                    Engine::attach_identity(
                        &mut b,
                        selector_path,
                        attributes,
                        &tag_lower,
                        element_ids,
                    );
                    b.node_id = Some(node.id.raw());
                    if self.building_focus() == Some(node.id) {
                        b.focused_caret = self.edit_caret(node.id.raw());
                        b.focused_selection = self.edit_selection(node.id.raw());
                    }
                    return b;
                }

                // Box type follows the COMPUTED display, not the tag:
                // `strong { display:block }` makes a block box (full width,
                // vertical margins honored) and a styled-inline div flows on
                // line boxes. The old tag-list approach ignored authored
                // display entirely — settings' block-styled <strong> labels
                // rendered as shrink-wrapped inlines, dropping their margins
                // (one term of the page-wide vertical drift). UA defaults
                // have already stamped display for every known tag by this
                // point, so style is authoritative here.
                let box_type = if tag_lower == "br" {
                    // A forced line break, not an empty inline: as an empty
                    // inline it had no content children and was filtered
                    // out of the tree, so "a<br>b" rendered on one line.
                    BoxType::LineBreak
                } else {
                    match style.display {
                        rustkit_css::Display::Inline => BoxType::Inline,
                        // Atomic inlines (inline-block/-flex/-grid) lay out
                        // their CONTENTS as blocks; inline-level placement is
                        // handled by the block child loop via display, not
                        // box type.
                        _ => BoxType::Block,
                    }
                };

                // The style moves into the box; the box's copy is the parent
                // style of the children below. Floating blockifies the box's
                // `display`, which the children never saw, so that one case
                // keeps the unblockified style for them.
                let display = style.display;
                let mut layout_box = LayoutBox::new(box_type, style);

                Engine::transfer_own_positioning(&mut layout_box);
                let unblockified = (layout_box.style.display != display).then(|| {
                    let mut s = (*layout_box.style).clone();
                    s.display = display;
                    s
                });
                // A `display: contents` box (a <slot>) is replaced by its
                // children in the parent's box, so they are blockified (or
                // not) by the parent's display, not by `contents`.
                let unblockified = match parent_style {
                    Some(p) if display == rustkit_css::Display::Contents => {
                        let mut s = (*layout_box.style).clone();
                        s.display = p.display;
                        Some(s)
                    }
                    _ => unblockified,
                };

                if let Some(identity) = root_restyle::path(node.id.raw())
                    .filter(|i| i.element_id == element_ids.get() + 1 && i.selector == selector_path)
                {
                    element_ids.set(identity.element_id);
                    layout_box.element_id = Some(identity.element_id);
                    layout_box.identity = Some(identity);
                } else {
                    Engine::attach_identity(&mut layout_box, selector_path, attributes, &tag_lower, element_ids);
                }

                // Every element box remembers which DOM node it came from.
                // This is what lets a click resolve to an element (focus,
                // form editing, event dispatch) instead of just a rectangle.
                layout_box.node_id = Some(node.id.raw());
                if let Some(span) = table_span_of(&tag_lower, attributes) {
                    layout_box.table_span = span;
                }

                // Carry caret position onto the box when this element is the
                // focused text control, so the painter can draw the caret and
                // focus ring without reaching back into engine state.
                if self.building_focus() == Some(node.id) {
                    layout_box.focused_caret = self.edit_caret(node.id.raw());
                    layout_box.focused_selection = self.edit_selection(node.id.raw());
                }

                // Links carry their RAW href so a hit test can navigate
                // without walking back into the DOM. Resolution against the
                // document base URL happens at click time, where the view —
                // and therefore the base — is unambiguous; this builder is
                // view-agnostic and must not guess.
                if tag_lower == "a" {
                    if let Some(href) = attributes.get("href") {
                        let href = href.trim();
                        // javascript: and empty hrefs are not navigations;
                        // leaving them None keeps the click a no-op rather
                        // than a load of a bogus URL.
                        if !href.is_empty() && !href.starts_with("javascript:") {
                            layout_box.link_href = Some(href.to_string());
                        }
                    }
                }

                // The element's descendants and its own pseudo-elements ask
                // `@container` queries of it and its ancestors.
                let _container_scope =
                    container_query::ElementScope::enter(
                        &layout_box.style,
                        parent_style,
                        Some(&tag_lower),
                        Some(node.id.raw()),
                    );
                // A floated `::first-letter` narrows later boxes like a
                // floated `::before` (#782 HOLD 5); only the walk asks.
                if container_query::wants_first_letter()
                    && self.first_letter_floats(
                        &tag_lower,
                        attributes,
                        stylesheets,
                        ancestors,
                        siblings_before,
                        sib,
                    )
                {
                    container_query::note_first_letter_float();
                }

                // CH2.E7: a scroll container's (and the root's)
                // `::-webkit-scrollbar*` parts.
                if Self::may_show_scrollbars(&layout_box.style) {
                    layout_box.style.webkit_scrollbar = self.webkit_scrollbar_style(
                        &tag_lower,
                        attributes,
                        stylesheets,
                        ancestors,
                        siblings_before,
                        sib,
                        &layout_box.style,
                    );
                }

                // Check for ::before pseudo-element
                let mut before_style = memoized_pseudo_style(node.id, Pseudo::Before, || {
                    self.pseudo_element_style(
                        &tag_lower,
                        attributes,
                        stylesheets,
                        ancestors,
                        siblings_before,
                        sib,
                        "::before",
                        Some(&layout_box.style),
                    )
                });
                // CH2.E16: its transitions and animations, after the memo
                // as the element's are.
                let key = animations::pseudo_key(node.id.raw(), "::before");
                if let Some(style) = before_style.as_mut() {
                    self.animate_style(key, style, stylesheets);
                }
                self.note_pseudo_style(node.id.raw(), "::before", before_style.as_ref(), &layout_box.style);
                if let Some(before_box) = before_style
                .inspect(container_query::note_pseudo)
                .and_then(Engine::pseudo_element_box)
                .map(|b| Engine::mark_pseudo_box(b, key))
                {
                    layout_box.children.push(before_box);
                }

                // Process children. Sibling context (preceding element siblings, element
                // index, element count) feeds `+`/`~` combinators and positional
                // pseudo-classes; it counts DOM element children, not layout boxes, since
                // CSS sibling relationships are defined on the element tree.
                // The flat tree (rustkit-dom `flat_children`): a shadow
                // host's shadow tree, a slot's assigned nodes. Nodes slotted
                // here are matched against their own (light-tree)
                // ancestors, which their host recorded.
                //
                // Each tree has its own sheets (`shadow_tree`): a host's
                // shadow children are matched against its shadow tree's,
                // from a chain that starts at the shadow root; a slot's
                // assigned nodes against their host's tree's.
                let child_nodes = node.flat_children();
                let child_element_count = child_nodes
                    .iter()
                    .filter(|c| matches!(c.node_type, NodeType::Element { .. }))
                    .count();
                // Text and comments never match selectors. A shadow host still
                // needs its light chain for :host-context() and assigned nodes.
                // If the only combinators are simple class descendants,
                // borrow the outer chain until a class the rules read occurs.
                let chain = root_restyle::chain(attributes.get("class").map(String::as_str));
                let mut child_ancestors = Vec::new();
                if (child_element_count != 0 && chain != root_restyle::Chain::Borrow) || node.shadow_root().is_some() {
                    // Only the document's index filters. Shadow tree elements
                    // keep all attributes for the chains other trees read.
                    let carried = match document_rule_index(stylesheets) {
                        Some(ix) => ix.reads.ancestor_entry_attributes(attributes),
                        None => attributes.clone(),
                    };
                    child_ancestors.reserve_exact(ancestors.len() + 1);
                    child_ancestors.push(Rc::new((
                        tag_lower.to_string(),
                        element_classes(attributes),
                        attributes.get("id").cloned(),
                        Some(Rc::new(carried)),
                    )));
                    child_ancestors.extend(ancestors.iter().cloned());
                }
                let host_scope =
                    shadow_tree::HostScope::enter(node, &tag_lower, attributes, sib, &child_ancestors);
                // LAT22: the tree's own rules are indexed once per build
                // (trees with the same sheet text share one slice).
                if let Some(sheets) = host_scope.sheets() {
                    let source = RuleIndex::source_of(sheets);
                    let wanted = !TREE_RULE_INDEX_OFF.with(Cell::get)
                        && !TREE_RULE_INDEXES.with(|c| c.borrow().contains_key(&source));
                    if wanted {
                        // Kept on the tree style: a tree the view's cache
                        // hands to a later build brings its index.
                        // The entry holds the sheets: the key is their
                        // address, which a dropped tree would free for the
                        // next tree's sheets of the same shape to reuse.
                        if let (Some(index), Some(owner)) = (
                            host_scope.index(|sheets| self.build_rule_index(sheets)),
                            host_scope.sheets_owner(),
                        ) {
                            TREE_RULE_INDEXES.with(|c| c.borrow_mut().insert(source, (owner, index)));
                        }
                    }
                }
                let slot_scope =
                    shadow_tree::SlotScope::enter(node, attributes, ancestors, sib, &child_nodes);
                let (children_sheets, children_ancestors): (&[Stylesheet], &[Ancestor]) =
                    match (&slot_scope, host_scope.sheets(), host_scope.chain()) {
                        (Some(slot), _, _) => (slot.sheets(), slot.chain()),
                        (None, Some(sheets), Some(chain)) => (sheets, chain),
                        _ if chain == root_restyle::Chain::Borrow => (stylesheets, ancestors),
                        _ => (stylesheets, &child_ancestors),
                    };
                let mut preceding_siblings: Vec<SiblingKey> =
                    Vec::with_capacity(if chain == root_restyle::Chain::Full { child_element_count } else { 0 });
                let children_are_foreign =
                    in_foreign_content || Engine::enters_foreign_content(&tag_lower);
                // Same-tag totals feed the `-of-type` pseudo-classes and the
                // selector segments (`:nth-of-type` needs the full count).
                let mut type_totals: HashMap<Cow<'_, str>, usize> = HashMap::new();
                for c in child_nodes.iter() {
                    if let NodeType::Element { tag_name, .. } = &c.node_type {
                        *type_totals.entry(lower_tag(tag_name)).or_insert(0) += 1;
                    }
                }
                let mut type_seen: HashMap<Cow<'_, str>, usize> = HashMap::new();
                // A <details> renders its first <summary> child first,
                // wherever it sits, and without `open` nothing else (HTML
                // §15.3.9: the summary goes in the UA shadow tree's first
                // slot, the rest in a slot the UA hides, which author
                // `display` cannot reach). With no summary child the UA
                // shows its own, reading "Details". The hidden children are
                // still styled below: they count as siblings for the
                // selectors of the one that shows.
                let is_details = &*tag_lower == "details";
                let closed_details = is_details && !attributes.contains_key("open");
                let details_summary = is_details
                    .then(|| {
                        child_nodes.iter().position(|c| {
                            matches!(&c.node_type, NodeType::Element { tag_name, .. } if &*lower_tag(tag_name) == "summary")
                        })
                    })
                    .flatten();
                // Where the summary's boxes go: after `::before`, ahead of
                // every other child.
                let details_start = layout_box.children.len();
                let mut summary_boxes: Vec<LayoutBox> = Vec::new();
                let children_parent_style: &ComputedStyle = match &unblockified {
                    Some(s) => s,
                    None => &layout_box.style,
                };
                // Cache only the unchanged output of resolve_computed_values.
                // A float, flex item or scrollbar can have a different box style.
                let root_parent = root_restyle::Parent::enter(
                    node.id.raw(), &layout_box,
                    !may_animate && unblockified.is_none() && !out_of_flow && !floated && !is_item
                        && !Self::may_show_scrollbars(&layout_box.style),
                );
                // Style sharing keys a child's cascade on its parent's style.
                // Everything done to this style since the cascade (font-size,
                // line-height, blockification) was a function of the style
                // and the parent's, so `share_id` still names it.
                let share_parent = StyleShareParent::enter(children_parent_style, share_id);
                let retain_parent = RetainParent::enter(node.id);
                // Match sharing keys a child's matches on its ancestor chain.
                let share_chain = MatchShareChain::enter(stylesheets, ancestors, &child_ancestors);
                let table_hints = TableHintScope::enter(&tag_lower, attributes);
                // BOX-REBUILD-ON-STYLE: a restyle build records a skipped child only for the children
                // after it that it builds, so it stops after the last child it builds or walks (a
                // write on the first of thousands of siblings skipped and recorded every other one).
                // An ordinary build has no skipped child: `last_needed` is the last child.
                let last_needed = restyle_last_needed(node.id.raw(), &child_nodes);
                for (child_index, child) in child_nodes.iter().enumerate() {
                    if last_needed.is_none_or(|last| child_index > last) {
                        break;
                    }
                    let restyle = restyle_child(node.id.raw(), child.id.raw());
                    if restyle == RestyleChild::Skip {
                        // A restyle build skips what no root is under: the
                        // child is only recorded as its later siblings'
                        // earlier one (S22: a feed of hundreds of posts
                        // paid a selector path, a children clone and a
                        // placeholder style per post, twice per move).
                        #[cfg(test)]
                        SKIPPED_SIBLINGS.with(|n| n.set(n.get() + 1));
                        if let NodeType::Element { tag_name, attributes, .. } = &child.node_type {
                            let t = lower_tag(tag_name);
                            *type_seen.entry(t.clone()).or_insert(0) += 1;
                            let live = self.live_attributes(child, &t, attributes);
                            let child_classes = element_classes(&live);
                            let state = ElementState::of(&t, &live);
                            preceding_siblings.push((
                                t.into_owned(),
                                child_classes,
                                attributes.get("id").cloned(),
                                state,
                            ));
                        }
                        continue;
                    }
                    // The child's selector segment, spelled as
                    // `child_selector_segments` does, for the children that
                    // are built (S22: not for the hundreds a restyle skips).
                    let previous = root_restyle::path(child.id.raw());
                    let child_path: Cow<'_, str> = match (&child.node_type, previous.as_deref()) {
                        (_, Some(identity)) => Cow::Borrowed(&identity.selector),
                        (NodeType::Element { tag_name, attributes, .. }, _) if !selector_path.is_empty() => {
                            let t = lower_tag(tag_name);
                            let segment = Engine::selector_segment(
                                &t,
                                attributes,
                                type_seen.get(&*t).copied().unwrap_or(0) + 1,
                                type_totals.get(&*t).copied().unwrap_or(1),
                                children_are_foreign || Engine::enters_foreign_content(&t),
                            );
                            Cow::Owned(Engine::child_selector_path(selector_path, Some(&segment)))
                        }
                        _ => Cow::Borrowed(""),
                    };
                    let child_sib = match &child.node_type {
                        NodeType::Element { tag_name, .. } => {
                            let t = lower_tag(tag_name);
                            let type_index = *type_seen.get(&*t).unwrap_or(&0);
                            SiblingContext {
                                index: preceding_siblings.len(),
                                count: child_element_count,
                                type_index,
                                type_count: type_totals.get(&*t).copied().unwrap_or(1),
                                has_children: Engine::node_has_children(child),
                            }
                        }
                        _ => SiblingContext::SOLE,
                    };
                    let first_id = element_ids.get();
                    let mut child_box = match restyle {
                        RestyleChild::Skip => unreachable!("skipped above"),
                        _ => self.build_layout_from_parent_style_and_path(
                            child,
                            children_sheets,
                            css_vars,
                            children_ancestors,
                            Some(children_parent_style),
                            &preceding_siblings,
                            child_sib,
                            &child_path,
                            element_ids,
                            children_are_foreign,
                        ),
                    };
                    if let NodeType::Element {
                        tag_name,
                        attributes,
                        ..
                    } = &child.node_type
                    {
                        // A path ancestor was only partly walked. Keep its original
                        // span, including the siblings the restyle skipped.
                        if !matches!(restyle, RestyleChild::Walk) {
                            self.with_building_lay(|lay| {
                                if let Some(numbers) = lay.forced_numbering.borrow_mut().as_mut() {
                                    numbers.current.insert(child.id.raw(), element_ids.get() - first_id);
                                }
                            });
                        }
                        let t = lower_tag(tag_name);
                        *type_seen.entry(t.clone()).or_insert(0) += 1;
                        if chain == root_restyle::Chain::Full {
                            let live = self.live_attributes(child, &t, attributes);
                            let child_classes = element_classes(&live);
                            let state = ElementState::of(&t, &live);
                            preceding_siblings.push((
                                t.into_owned(),
                                child_classes,
                                attributes.get("id").cloned(),
                                state,
                            ));
                        }
                    }

                    // A restyle build keeps the boxes of its roots and none
                    // of the boxes above or beside them.
                    match restyle {
                        RestyleChild::Build => {}
                        RestyleChild::Root => {
                            // BOXES-DIFF: the root's box as this build keeps it below, so a
                            // splice puts in what a full build has: a culled inline reboxed,
                            // and none where the box is dropped (an empty block with nothing
                            // visible about it, hidden `<details>` content).
                            let mut child_box = child_box;
                            let contents =
                                child_box.style.display == rustkit_css::Display::Contents;
                            if !contents {
                                Engine::rebox_culled_inline(&mut child_box);
                            }
                            let shown = !closed_details || details_summary == Some(child_index);
                            let kept = contents
                                || (shown && Engine::parent_keeps(&child_box, &layout_box.style));
                            let refused = if is_details {
                                Some("a written element in a <details>")
                            } else if kept && Engine::splits_inline(&child_box) {
                                // `push_child_hoisting_line_breaks` makes several boxes of it.
                                Some("an inline split around a block or a line break")
                            } else if !kept
                                && matches!(child_box.box_type, BoxType::Inline)
                                && child_box.children.iter().any(|c| {
                                    matches!(
                                        c.position,
                                        rustkit_layout::Position::Absolute
                                            | rustkit_layout::Position::Fixed
                                    )
                                })
                            {
                                Some("a dropped inline keeps its out-of-flow boxes")
                            } else {
                                None
                            };
                            // A box the parent's build drops (or a `display: contents` one) is
                            // still a styled element: noted for `getComputedStyle` as a full build
                            // notes it below, or script read `display: none` after the splice.
                            if contents || !kept {
                                self.note_boxless_style(&child_box, Some(&layout_box.style));
                            }
                            RESTYLE_BUILD.with(|build| {
                                if let Some(build) = build.borrow_mut().as_mut() {
                                    if !kept {
                                        build.dropped.insert(child.id.raw());
                                    }
                                    if refused.is_some() {
                                        build.refused = refused;
                                    }
                                    build.found.insert(child.id.raw(), child_box);
                                }
                            });
                            continue;
                        }
                        RestyleChild::Skip | RestyleChild::Walk => continue,
                    }

                    // A `display: contents` child generates no box: its
                    // children, already filtered by its own build, take its
                    // place (CSS Display 3). The same hoist covers `<slot>`,
                    // an author `display: contents` in a shadow tree, and a
                    // slotted node whose box was built in that flat tree.
                    // The element keeps a computed style and no geometry, so
                    // `getComputedStyle` reads `contents` rather than `none`.
                    // A contents `<a href>` has no box to carry its href, and
                    // `link_at_point` reads the nearest box's: the hoisted
                    // children carry it instead, as the pieces of a split
                    // inline do (`push_child_hoisting_line_breaks`). A child
                    // that is itself a link keeps its own.
                    //
                    // A closed `<details>` shows only its summary: the hoist
                    // is gated on `shown` like any other child, or the hidden
                    // content rendered through a contents wrapper. The style
                    // is still noted: the element is styled, only unboxed.
                    let shown = !closed_details || details_summary == Some(child_index);
                    if child_box.style.display == rustkit_css::Display::Contents {
                        self.note_boxless_style(&child_box, Some(&layout_box.style));
                        if !shown {
                            continue;
                        }
                        let link_href = child_box.link_href;
                        let into = if is_details && details_summary == Some(child_index) {
                            &mut summary_boxes
                        } else {
                            &mut layout_box.children
                        };
                        for mut grandchild in child_box.children {
                            if grandchild.link_href.is_none() {
                                grandchild.link_href = link_href.clone();
                            }
                            Engine::push_child_hoisting_line_breaks(into, grandchild);
                        }
                        continue;
                    }

                    // A culled inline (only in-flow block children, no line
                    // box of its own) becomes a block box before the include
                    // test, so those children are not discarded with it.
                    Engine::rebox_culled_inline(&mut child_box);

                    // Determine if box should be included in layout tree
                    let should_include = Engine::parent_keeps(&child_box, &layout_box.style);

                    if should_include && shown {
                        let into = if is_details && details_summary == Some(child_index) {
                            &mut summary_boxes
                        } else {
                            &mut layout_box.children
                        };
                        // Vec's first push usually reserves four boxes. Most
                        // text parents keep only one, and this buffer now
                        // survives the text join. Reserve only on inclusion.
                        if into.is_empty() && child_nodes.len() < 4 {
                            into.reserve_exact(child_nodes.len());
                        }
                        Engine::push_child_hoisting_line_breaks(into, child_box);
                    } else {
                        // A box the tree drops (an empty block with nothing
                        // visible about it, an empty inline, hidden
                        // `<details>` content) is still a styled element:
                        // `getComputedStyle` reads its computed style, not
                        // `none` (GCS1 lane, 2026-10-30: an empty `<div>`
                        // read `display: none`).
                        self.note_boxless_style(&child_box, Some(&layout_box.style));
                        if shown && matches!(child_box.box_type, BoxType::Inline) {
                            // An inline box with nothing in the flow is
                            // dropped, and so was everything in it. What it
                            // positions out of the flow stays: a badge in an
                            // otherwise empty link still paints, at the
                            // link's place, and the line hears nothing of it
                            // (#689 review, round 3).
                            for out_of_flow in child_box.children.into_iter().filter(|grandchild| {
                                matches!(
                                    grandchild.position,
                                    rustkit_layout::Position::Absolute | rustkit_layout::Position::Fixed
                                )
                            }) {
                                Engine::push_child_hoisting_line_breaks(&mut layout_box.children, out_of_flow);
                            }
                        }
                    }
                }
                if is_details {
                    if details_summary.is_none() {
                        summary_boxes.push(Engine::default_details_summary(&layout_box.style));
                    }
                    let at = details_start.min(layout_box.children.len());
                    layout_box.children.splice(at..at, summary_boxes);
                }
                drop(table_hints);
                drop(share_chain);
                drop(retain_parent);
                drop(share_parent);
                drop(root_parent);
                drop(slot_scope);
                drop(host_scope);

                // Check for ::after pseudo-element
                let mut after_style = memoized_pseudo_style(node.id, Pseudo::After, || {
                    self.pseudo_element_style(
                        &tag_lower,
                        attributes,
                        stylesheets,
                        ancestors,
                        siblings_before,
                        sib,
                        "::after",
                        Some(&layout_box.style),
                    )
                });
                // CH2.E16: its transitions and animations, after the memo
                // as the element's are.
                let key = animations::pseudo_key(node.id.raw(), "::after");
                if let Some(style) = after_style.as_mut() {
                    self.animate_style(key, style, stylesheets);
                }
                self.note_pseudo_style(node.id.raw(), "::after", after_style.as_ref(), &layout_box.style);
                if let Some(after_box) = after_style
                .inspect(container_query::note_pseudo)
                .and_then(Engine::pseudo_element_box)
                .map(|b| Engine::mark_pseudo_box(b, key))
                {
                    layout_box.children.push(after_box);
                }

                // css-text §4.1.1: collapsible spaces collapse ACROSS text
                // node boundaries within one inline formatting context —
                // "any collapsible space immediately following another
                // collapsible space ... is collapsed", even when a comment,
                // a display:none element or a hidden element sits between
                // the two text nodes. The DOM keeps them as separate nodes
                // (`</h1> <!-- c --> <!-- d --> <h2>` is THREE
                // whitespace-only text nodes) and the boundary strip below
                // reads only the immediate siblings, so the middle run saw a
                // text box on each side, called both inline-level, and
                // survived as a 24px line box between two blocks
                // (images-intrinsic: every block after the <h1> sat 24px
                // low; a second and third space also survived between two
                // inline siblings). Join adjacent text boxes first — bare
                // text siblings of one element always share the parent's
                // computed style (pseudo-element text lives inside its own
                // Inline wrapper), so the join loses nothing — and let the
                // strip run on the joined run. Pre-family runs are joined
                // verbatim: nothing collapses there. The one exception is
                // text hoisted out of a `display: contents` element: it
                // carries that element's style and `link_href`, so it only
                // joins a neighbour with the same style and href.
                // Merge into the previous retained box in place. Most parents
                // have no adjacent text runs and need no moves or allocation.
                layout_box.children.dedup_by(|child, last| {
                    let (BoxType::Text(next), BoxType::Text(run)) = (&child.box_type, &mut last.box_type) else {
                        return false;
                    };
                    if last.link_href != child.link_href || last.style != child.style {
                        return false;
                    }
                    let at = run.chars().count();
                    let collapsible = !matches!(
                        last.style.white_space,
                        rustkit_css::WhiteSpace::Pre
                            | rustkit_css::WhiteSpace::PreWrap
                            | rustkit_css::WhiteSpace::PreLine
                            | rustkit_css::WhiteSpace::BreakSpaces
                    );
                    let dropped = usize::from(collapsible && run.ends_with(' ') && next.starts_with(' '));
                    run.push_str(&next[dropped..]);
                    last.append_text_sources(&child.text_sources, at, next.chars().count(), dropped);
                    true
                });
                layout_box.children.shrink_to_fit();

                // css-text §4.2 phase 2: collapsed spaces at segment
                // boundaries do not render. A text child's leading space is
                // stripped unless the previous sibling is inline-level; its
                // trailing space unless the next sibling is inline-level.
                // Text boxes reduced to nothing (inter-block whitespace)
                // are removed entirely.
                // An absolutely positioned box is not on the line (css-text
                // §4.1.1): the neighbours that decide are the nearest in-flow
                // siblings on each side, and a space after one that already
                // ends in a collapsible space collapses into it. wikipedia's
                // language button (`<input abs> <label inline-flex>` in a
                // shrink-to-fit float) kept the space after its absolute
                // checkbox, so the label wrapped to a second line.
                let n = layout_box.children.len();
                // A text box already stripped to nothing is not a neighbour
                // either (the retain below removes it).
                let out_of_flow = |b: &LayoutBox| {
                    matches!(b.style.position, rustkit_css::Position::Absolute | rustkit_css::Position::Fixed)
                        || matches!(&b.box_type, BoxType::Text(t) if t.is_empty())
                };
                for i in 0..n {
                    let prev = (0..i).rev().find(|&j| !out_of_flow(&layout_box.children[j]));
                    // Past an out-of-flow box, a whitespace-only text is
                    // no neighbour either: it collapses into this run's
                    // trailing space (its own is stripped below, `prev_inline`),
                    // so what follows it decides whether that space survives.
                    // `XXXXX <abs> </span>` at a line end keeps no space, as
                    // in Chrome 148 (WPT position-absolute-in-inline-006);
                    // taking the whitespace for the neighbour kept one, and
                    // the span's last fragment was a space too wide.
                    let blank = |b: &LayoutBox| matches!(&b.box_type, BoxType::Text(t) if t.trim_matches(' ').is_empty());
                    let next = (i + 1..n).find(|&j| {
                        let c = &layout_box.children[j];
                        !out_of_flow(c) && !(blank(c) && (i + 1..j).any(|k| !matches!(&layout_box.children[k].box_type, BoxType::Text(_))))
                    });
                    let across_oof = prev.is_some_and(|j| j + 1 < i);
                    let prev_inline = prev.is_some_and(|j| {
                        let p = &layout_box.children[j];
                        Engine::is_inline_level_box(p)
                            && !(across_oof && matches!(&p.box_type, BoxType::Text(t) if t.ends_with(' ')))
                    });
                    let next_inline = next.is_some_and(|j| Engine::is_inline_level_box(&layout_box.children[j]));
                    // Phase 2 only applies to COLLAPSIBLE spaces. Under
                    // pre/pre-wrap/break-spaces every space is preserved
                    // and renders (css-text §4.1.1): " XX" in a pre-wrap
                    // box starts with a space-wide gap, and a
                    // whitespace-only line is a line. Stripping here made
                    // WPT word-break-break-all-011's " <br>X<br>X" lose
                    // its first line entirely.
                    let preserved = matches!(
                        layout_box.children[i].style.white_space,
                        rustkit_css::WhiteSpace::Pre
                            | rustkit_css::WhiteSpace::PreWrap
                            | rustkit_css::WhiteSpace::BreakSpaces
                    );
                    if preserved {
                        continue;
                    }
                    let child = &mut layout_box.children[i];
                    if let BoxType::Text(ref mut t) = child.box_type {
                        // Strip the collapsed SPACE only: `trim_start()` also
                        // eats a following nbsp, which is content.
                        let before = t.chars().count();
                        let mut from = 0;
                        if !prev_inline && t.starts_with(' ') {
                            let kept = t.trim_start_matches(' ').to_string();
                            from = before - kept.chars().count();
                            *t = kept;
                        }
                        if !next_inline && t.ends_with(' ') {
                            *t = t.trim_end_matches(' ').to_string();
                        }
                        if t.chars().count() != before {
                            let len = t.chars().count();
                            child.keep_text_sources(from, len);
                        }
                    }
                }
                layout_box
                    .children
                    .retain(|c| !matches!(&c.box_type, BoxType::Text(t) if t.is_empty()));

                // CSS 2.1 §17.2.1: anonymous rows, cells and tables around
                // misparented table boxes among this element's children
                // (theirs are already fixed).
                rustkit_layout::table::fixup_table_children(&mut layout_box);

                layout_box
            }
            NodeType::Text(text) => {
                // css-text §4.1: under collapsible white-space, runs of
                // whitespace collapse to one space and EDGE spaces are kept
                // (they separate this run from inline siblings); a
                // whitespace-only node becomes a single collapsed space.
                // The child-assembly post-pass strips spaces that land at
                // segment boundaries (line starts/ends, block siblings) —
                // it has the sibling context this node-level code lacks.
                // Pre-family white-space keeps the raw text.
                let ws = parent_style.map(|p| p.white_space).unwrap_or_default();
                let collapsible = !matches!(
                    ws,
                    rustkit_css::WhiteSpace::Pre
                        | rustkit_css::WhiteSpace::PreWrap
                        | rustkit_css::WhiteSpace::PreLine
                        | rustkit_css::WhiteSpace::BreakSpaces
                );
                let content = if collapsible {
                    // Only DOCUMENT white space collapses (css-text §4.1:
                    // space, tab, and the line-ending characters).
                    // `split_whitespace`/`char::is_whitespace` also match
                    // U+00A0 NO-BREAK SPACE, which turned "XXXX&nbsp;XXXX"
                    // into "XXXX XXXX" here — a rendered character silently
                    // rewritten into a collapsible one before layout ever
                    // saw it (WPT line-break-anywhere-006).
                    let mut s = String::new();
                    let mut in_ws = false;
                    for c in text.chars() {
                        if is_document_white_space(c) {
                            in_ws = true;
                        } else {
                            if in_ws {
                                s.push(' ');
                                in_ws = false;
                            }
                            s.push(c);
                        }
                    }
                    if in_ws {
                        s.push(' ');
                    }
                    s // whitespace-only input -> " "
                } else {
                    text.clone()
                };
                if content.is_empty() {
                    // Nothing at all (empty text node)
                    LayoutBox::new(BoxType::Inline, ComputedStyle::new())
                } else {
                    // Inherit font properties from parent style
                    let style = root_restyle::text_style(node.id.raw(), || if let Some(parent) = parent_style {
                        let mut s = ComputedStyle::new();
                        // Inherit text-related properties
                        s.font_family = parent.font_family.clone();
                        s.copy_font_size_from(parent);
                        s.font_weight = parent.font_weight;
                        s.font_style = parent.font_style;
                        s.color = parent.color;
                        s.line_height = parent.line_height;
                        s.text_align = parent.text_align;
                        s.text_decoration_line = parent.text_decoration_line;
                        s.text_decoration_color = parent.text_decoration_color;
                        s.letter_spacing = parent.letter_spacing.clone();
                        s.word_spacing = parent.word_spacing.clone();
                        s.text_transform = parent.text_transform;
                        // Wrapping behavior is inherited; without these a
                        // nowrap/pre parent's text still wrapped (shelf bug).
                        s.white_space = parent.white_space;
                        s.word_break = parent.word_break;
                        s.overflow_wrap = parent.overflow_wrap;
                        s.line_break = parent.line_break;
                        s.font_stretch = parent.font_stretch;
                        // How the glyphs are rasterized (dilated or not):
                        // read off the run's own style at paint.
                        s.font_smoothing = parent.font_smoothing;
                        s.text_rendering_geometric_precision =
                            parent.text_rendering_geometric_precision;
                        s.visibility = parent.visibility;
                        s.pointer_events = parent.pointer_events;
                        s.cursor = parent.cursor;
                        // NOT CSS inheritance — feature plumbing: gradient
                        // text (background-clip:text + transparent fill) is
                        // detected on the TEXT box at paint time
                        // (render_text's is_gradient_text), but the
                        // properties live on the ELEMENT. Without this copy
                        // the whole path was dead: about's hero painted the
                        // gradient as a full-width slab with white glyphs.
                        s.background_clip = parent.background_clip;
                        s.webkit_text_fill_color = parent.webkit_text_fill_color;
                        s.background_gradient = parent.background_gradient.clone();
                        s
                    } else {
                        let mut s = ComputedStyle::new();
                        s.color = rustkit_css::Color::BLACK;
                        s
                    });
                    let len = content.chars().count();
                    // CH2.B6: text-transform changes the text that is laid
                    // out, not only the text that is painted. Paint applied
                    // it alone, so an uppercase title measured its lowercase
                    // width (chrome.html section titles ~15px narrow at 12px;
                    // the next sibling started inside the painted glyphs).
                    // Kept raw when the transform changes the character count
                    // (ß → SS): `text_sources` maps run characters 1:1 to the
                    // DOM text, and paint still transforms such a run.
                    let content = if style.text_transform == rustkit_css::TextTransform::None {
                        content
                    } else {
                        let transformed =
                            rustkit_layout::apply_text_transform(&content, style.text_transform);
                        if transformed.chars().count() == len {
                            transformed
                        } else {
                            content
                        }
                    };
                    let mut run = LayoutBox::new(BoxType::Text(content), style);
                    // Where the run's characters came from: mouse
                    // selection and selection paint map through it.
                    run.text_sources = vec![rustkit_layout::TextSource {
                        node: node.id.raw(),
                        at: 0,
                        skip: 0,
                        len,
                        collapsible,
                    }];
                    run
                }
            }
            NodeType::Comment(_) => {
                // Comments should not create layout boxes - return an inline box that will be filtered out
                LayoutBox::new(BoxType::Inline, ComputedStyle::new())
            }
            _ => {
                // For other node types (Document, etc.), return empty box
                LayoutBox::new(BoxType::Block, ComputedStyle::new())
            }
        }
    }
}

impl Engine {

    /// Create a pseudo-element (::before or ::after) if applicable. The
    /// layout build calls the two halves itself, through the style memo.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create_pseudo_element(
        &self,
        tag_name: &str,
        attributes: &rustkit_dom::AttrMap,
        stylesheets: &[Stylesheet],
        _css_vars: &HashMap<String, String>,
        ancestors: &[Ancestor],
        siblings_before: &[SiblingKey],
        sib: SiblingContext,
        pseudo: &str,
    ) -> Option<LayoutBox> {
        let style = self.lctx.pseudo_element_style(
            tag_name,
            attributes,
            stylesheets,
            ancestors,
            siblings_before,
            sib,
            pseudo,
            None,
        )?;
        Self::pseudo_element_box(style)
    }

}

impl layout_ctx::LayoutCtx {
    /// Whether a rule that floats `::first-letter` (`floats_first_letter`)
    /// matches this element and holds where it is (`@container`). Fail-safe
    /// for the `@container` walk: a later `float: none` is not weighed.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn first_letter_floats(
        &self,
        tag_name: &str,
        attributes: &rustkit_dom::AttrMap,
        stylesheets: &[Stylesheet],
        ancestors: &[Ancestor],
        siblings_before: &[SiblingKey],
        sib: SiblingContext,
    ) -> bool {
        stylesheets
            .iter()
            .flat_map(|s| s.rules.iter())
            .filter(|r| container_query::floats_first_letter(r))
            .any(|rule| {
                let Some((base, bare, members)) =
                    pseudo_list_base(&rule.selector, "::first-letter", ":first-letter")
                else {
                    return false;
                };
                (bare || self.rule_may_match(&base, tag_name, attributes))
                    && SelectorMatcher
                        .matched_specificity(
                            &SelectorMatcher.prepared_selector(&base),
                            &members,
                            members[0].1,
                            tag_name,
                            attributes,
                            ancestors,
                            siblings_before,
                            sib,
                        )
                        .is_some()
                    && container_query::applies(&rule.container)
            })
    }

    /// Whether an element can show a scrollbar, so its
    /// `::-webkit-scrollbar*` parts are worth matching: a scroll container
    /// (`overflow: auto | scroll` on an axis). The root's parts, which
    /// style the viewport's bar, are matched where its box is made.
    pub(crate) fn may_show_scrollbars(style: &ComputedStyle) -> bool {
        use rustkit_css::Overflow;
        let shows = |o: Overflow| matches!(o, Overflow::Auto | Overflow::Scroll);
        shows(style.overflow_x) || shows(style.overflow_y)
    }

    /// The `::-webkit-scrollbar*` parts that match an element (CH2.E7), or
    /// None when no `::-webkit-scrollbar` rule does: Chrome then draws its
    /// own scrollbar and ignores the other parts. Each part cascades as a
    /// pseudo-element does (layers, specificity, `!important`); only what a
    /// scrollbar paints is kept. Never touches the element's own style.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn webkit_scrollbar_style(
        &self,
        tag_name: &str,
        attributes: &rustkit_dom::AttrMap,
        stylesheets: &[Stylesheet],
        ancestors: &[Ancestor],
        siblings_before: &[SiblingKey],
        sib: SiblingContext,
        element: &ComputedStyle,
    ) -> Option<Box<rustkit_css::WebkitScrollbar>> {
        let candidates: Vec<&Rule> = stylesheets
            .iter()
            .flat_map(|s| s.rules.iter())
            .filter(|r| r.selector.contains("-webkit-scrollbar"))
            .collect();
        if candidates.is_empty() {
            return None;
        }
        let part = |pseudo: &str| -> Option<ComputedStyle> {
            let single_colon = pseudo.replace("::", ":");
            let mut matched: Vec<((usize, usize, usize), &Rule)> = Vec::new();
            for rule in &candidates {
                let Some((base, bare, members)) =
                    pseudo_list_base(&rule.selector, pseudo, single_colon.as_str())
                else {
                    continue;
                };
                if !(bare || self.rule_may_match(&base, tag_name, attributes)) {
                    continue;
                }
                if let Some(specificity) = SelectorMatcher.matched_specificity(
                    &SelectorMatcher.prepared_selector(&base),
                    &members,
                    members[0].1,
                    tag_name,
                    attributes,
                    ancestors,
                    siblings_before,
                    sib,
                ) {
                    matched.push((specificity, *rule));
                }
            }
            matched.retain(|(_, rule)| container_query::applies(&rule.container));
            if matched.is_empty() {
                return None;
            }
            let mut style = ComputedStyle::new();
            style.copy_font_size_from(element);
            style.color = element.color;
            matched.sort_by_key(|(spec, rule)| (rule.layer_order, *spec));
            let mut important = matched.clone();
            important.sort_by_key(|(spec, rule)| (std::cmp::Reverse(rule.layer_order), *spec));
            for important_pass in [false, true] {
                let rules = if important_pass { &important } else { &matched };
                let reverted = reverted_layer_properties(rules.iter().map(|r| r.1), important_pass);
                for (_, rule) in rules {
                    for declaration in &rule.declarations {
                        if declaration.important != important_pass
                            || (!reverted.is_empty()
                                && reverted.contains(&(rule.layer_order, declaration.property.as_str())))
                        {
                            continue;
                        }
                        if let rustkit_css::PropertyValue::Specified(value) = &declaration.value {
                            self.apply_cascaded(&mut style, Some(element), &declaration.property, value);
                        }
                    }
                }
            }
            Some(style)
        };
        let bar = part("::-webkit-scrollbar")?;
        let font_px = match element.font_size {
            rustkit_css::Length::Px(px) => px,
            _ => 16.0,
        };
        let px = |l: &rustkit_css::Length| match l {
            rustkit_css::Length::Auto => None,
            other => Some(other.to_px(font_px, rustkit_css::root_font_px(), 0.0)),
        };
        let to_part = |s: &ComputedStyle| {
            let radius = [
                s.border_top_left_radius.clone(),
                s.border_top_right_radius.clone(),
                s.border_bottom_right_radius.clone(),
                s.border_bottom_left_radius.clone(),
            ];
            let has_radius = radius.iter().any(|c| *c != rustkit_css::CornerRadius::default());
            rustkit_css::ScrollbarPart {
                background: (s.background_color.a > 0.0).then_some(s.background_color),
                radius,
                has_radius,
                hidden: s.display == rustkit_css::Display::None,
            }
        };
        let thumb = part("::-webkit-scrollbar-thumb").map(|s| to_part(&s)).unwrap_or_default();
        let thumb_hover = part("::-webkit-scrollbar-thumb:hover").map(|s| {
            let mut hover = to_part(&s);
            if !hover.has_radius {
                hover.radius = thumb.radius.clone();
                hover.has_radius = thumb.has_radius;
            }
            if hover.background.is_none() {
                hover.background = thumb.background;
            }
            hover
        });
        Some(Box::new(rustkit_css::WebkitScrollbar {
            width: px(&bar.width),
            height: px(&bar.height),
            hidden: bar.display == rustkit_css::Display::None,
            bar: to_part(&bar),
            track: part("::-webkit-scrollbar-track").map(|s| to_part(&s)).unwrap_or_default(),
            thumb,
            thumb_hover,
            corner: part("::-webkit-scrollbar-corner").map(|s| to_part(&s)).unwrap_or_default(),
        }))
    }

    /// The cascade half of `create_pseudo_element`: the pseudo-element's
    /// style, or None when it generates no box (no rule matched, or none set
    /// `content`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn pseudo_element_style(
        &self,
        tag_name: &str,
        attributes: &rustkit_dom::AttrMap,
        stylesheets: &[Stylesheet],
        ancestors: &[Ancestor],
        siblings_before: &[SiblingKey],
        sib: SiblingContext,
        pseudo: &str,
        parent: Option<&ComputedStyle>,
    ) -> Option<ComputedStyle> {
        // Collect matching rules for this element + pseudo
        // Use (a, b, c) specificity tuple converted to u32 for sorting
        let mut matching_rules: Vec<((usize, usize, usize), &Rule)> = Vec::new();

        let index = active_rule_index(stylesheets);
        let indexed = index.as_ref().and_then(|ix| match pseudo {
            "::before" => Some((&ix.before, 0)),
            "::after" => Some((&ix.after, 1)),
            _ => None,
        });
        // Only the pseudo rules filed under this element's id, classes,
        // attribute names or tag (by their base selector), plus the universal
        // ones: github's ~1,000 `::before`/`::after` rules were walked in full
        // for every element, half of all cascade time.
        if let (Some(ix), Some((buckets, which))) = (index.as_ref(), indexed) {
            // Every rule in these buckets ends in the pseudo, and the index
            // holds its prepared base selector and specificity. As in the
            // cascade, a candidate goes straight to the matcher: the bucket
            // it came from already stands in for the subject prefilter.
            for g in buckets.candidates(tag_name, attributes) {
                let gi = g as usize;
                let Some(prepared) = ix.pseudo_prepared[gi][which].as_deref() else {
                    continue;
                };
                #[cfg(test)]
                CANDIDATE_VISITS.with(|n| n.set(n.get() + 1));
                // The specificity of the most specific member that matches,
                // not the list's: `.c::before, #zz .c::before` is (0,1,1) on
                // a `.c` outside `#zz`.
                let members = &ix.pseudo_member_specificity[gi][which];
                let matched = SelectorMatcher.matched_specificity(
                    prepared,
                    members,
                    members[0].1,
                    tag_name,
                    attributes,
                    ancestors,
                    siblings_before,
                    sib,
                );
                // No base keys means an empty base, which admits any element.
                debug_assert!(
                    matched.is_none()
                        || ix.pseudo_keys[gi][which]
                            .as_deref()
                            .is_none_or(|keys| Engine::keys_may_match(keys, tag_name, attributes)),
                    "the subject prefilter rejects {:?}, which matches <{tag_name}>",
                    ix.rule(stylesheets, g).selector
                );
                if let Some(specificity) = matched {
                    matching_rules.push((specificity, ix.rule(stylesheets, g)));
                }
            }
        }
        // Without an index (or for another pseudo), walk every rule.
        let unindexed = indexed.is_none();
        // Hoisted: this used to allocate twice per rule per element.
        let single_colon = if unindexed { pseudo.replace("::", ":") } else { String::new() };
        for rule in stylesheets.iter().flat_map(|s| s.rules.iter()).filter(|_| unindexed) {
            {
                let selector = &rule.selector;

                // The members of the list that end in the pseudo, by their
                // base selectors (without the pseudo).
                if let Some((base_selector, bare, members)) =
                    pseudo_list_base(selector, pseudo, single_colon.as_str())
                {

                    // Check if base selector matches this element, with the
                    // host's real sibling context (`li:first-child::before`,
                    // `.slot:empty::before { content: "…" }`). The cheap
                    // subject prefilter first, exactly as the cascade does.
                    // A bare `::before` has no subject to prefilter on.
                    if !(bare || self.rule_may_match(&base_selector, tag_name, attributes)) {
                        continue;
                    }
                    if let Some(specificity) = SelectorMatcher.matched_specificity(
                        &SelectorMatcher.prepared_selector(&base_selector),
                        &members,
                        members[0].1,
                        tag_name,
                        attributes,
                        ancestors,
                        siblings_before,
                        sib,
                    ) {
                        matching_rules.push((specificity, rule));
                    }
                }
            }
        }

        matching_rules.retain(|(_, rule)| container_query::applies(&rule.container));

        // No box without `content`, and only a `content` declaration can set
        // it (it starts None; `initial`/`unset`/`all` only reset it). So when
        // no matched rule declares `content` — no rule matched, or only
        // `*::before, *::after { box-sizing: … }` did — skip building and
        // dropping a whole ComputedStyle: ~a fifth of this function's time
        // on wikipedia, for a style that was always thrown away.
        let declares_content = matching_rules.iter().any(|(_, rule)| {
            rule.declarations.iter().any(|d| {
                d.property == "content"
                    && matches!(d.value, rustkit_css::PropertyValue::Specified(_))
            })
        });
        if !declares_content {
            return None;
        }

        // Compute style for the pseudo-element from the matched rules. Its
        // parent is the element that generates it (CSS Pseudo 4 §4), so the
        // inherited properties start from the element's computed values, as
        // `compute_style_for_element` seeds them for a child element, plus
        // `line-height`. They started from the initial values, so pseudo
        // text was always black 16px in the default face.
        let _border_style_declared = BorderStyleDeclaredScope::enter(pseudo);
        let mut pseudo_style = ComputedStyle::new();
        // `display` is not inherited, but its initial value is `inline`, not
        // `Display`'s Rust default (Block). A pseudo with no `display` was an
        // Inline box whose style said block; the inline flow counts a box as
        // inline-level by its style, so the pseudo took a line of its own
        // (a 22 px line became 40.8 px).
        pseudo_style.display = rustkit_css::Display::Inline;
        if let Some(parent) = parent {
            pseudo_style.copy_font_size_from(parent);
            pseudo_style.font_family = parent.font_family.clone();
            pseudo_style.font_weight = parent.font_weight;
            pseudo_style.font_style = parent.font_style;
            pseudo_style.font_stretch = parent.font_stretch;
            pseudo_style.color = parent.color;
            pseudo_style.line_height = parent.line_height;
            pseudo_style.letter_spacing = parent.letter_spacing.clone();
            pseudo_style.word_spacing = parent.word_spacing.clone();
            pseudo_style.text_align = parent.text_align;
            pseudo_style.white_space = parent.white_space;
            pseudo_style.word_break = parent.word_break;
            pseudo_style.overflow_wrap = parent.overflow_wrap;
            pseudo_style.line_break = parent.line_break;
            pseudo_style.text_transform = parent.text_transform;
            pseudo_style.font_smoothing = parent.font_smoothing;
            pseudo_style.text_rendering_geometric_precision =
                parent.text_rendering_geometric_precision;
            pseudo_style.visibility = parent.visibility;
            pseudo_style.pointer_events = parent.pointer_events;
            pseudo_style.cursor = parent.cursor;
        }

        // Sort by cascade layer, then specificity (a, b, c); the sort is
        // stable, so source order breaks ties. `!important` declarations
        // take the layers in reverse (CSS Cascade 5 §6.4), as the element's
        // own cascade does.
        matching_rules.sort_by_key(|(spec, rule)| (rule.layer_order, *spec));
        let mut important_rules = matching_rules.clone();
        important_rules.sort_by_key(|(spec, rule)| (std::cmp::Reverse(rule.layer_order), *spec));

        // Custom properties first, as for an element: the pseudo inherits its
        // originating element's set (which already carries every ancestor's
        // and the root's), its own `--*` winners go over it, and every
        // `var()` below resolves against the result. The pseudo cascade
        // used to hand `var(--c)` to the value parser as text, which dropped
        // it: chrome.html's `::before`/`::after` lost every colour.
        let inherited_vars = parent.map(|p| p.custom_properties.clone()).unwrap_or_default();
        let declared_vars = custom_properties::declarations(
            matching_rules.iter().map(|r| r.1),
            important_rules.iter().map(|r| r.1),
            &[],
        );
        let registry = registered_props::current();
        let vars = custom_properties::resolve(&inherited_vars, &declared_vars, registry.as_deref());

        // Apply matching rules: normal declarations, then `!important` ones
        // (CSS Cascade 4 §6.1), specificity order within each.
        for important_pass in [false, true] {
            let rules = if important_pass {
                &important_rules
            } else {
                &matching_rules
            };
            let reverted = reverted_layer_properties(rules.iter().map(|r| r.1), important_pass);
            for (_, rule) in rules {
                for declaration in &rule.declarations {
                    if declaration.important != important_pass {
                        continue;
                    }
                    if !reverted.is_empty()
                        && reverted.contains(&(rule.layer_order, declaration.property.as_str()))
                    {
                        continue;
                    }
                    let value_str = match &declaration.value {
                        rustkit_css::PropertyValue::Specified(s) => s.as_str(),
                        rustkit_css::PropertyValue::Inherit => continue,
                        rustkit_css::PropertyValue::Initial => continue,
                    };
                    if declaration.property.starts_with("--") {
                        // Already applied to `vars` above.
                        continue;
                    }
                    // `inherit` takes the generating element's value, as an
                    // element's does its parent's: `:before, :after
                    // { box-sizing: inherit }` is half of the common reset.
                    match self.resolve_declaration(&declaration.property, value_str, &*vars) {
                        Some(resolved) => self.apply_cascaded(
                            &mut pseudo_style,
                            parent,
                            &declaration.property,
                            &resolved,
                        ),
                        None => self.apply_invalid_at_computed_value_time(
                            &mut pseudo_style,
                            parent,
                            &declaration.property,
                        ),
                    }
                }
            }
        }

        // CSS Display 3 §2.7: a flex or grid container's pseudos are its
        // items. A positioned or floated pseudo blockifies the same way.
        let pseudo_out_of_flow = matches!(
            pseudo_style.position,
            rustkit_css::Position::Absolute | rustkit_css::Position::Fixed
        );
        if pseudo_out_of_flow {
            pseudo_style.float = rustkit_css::Float::None;
        }
        if parent.is_some_and(|p| p.display.is_flex() || p.display.is_grid())
            || pseudo_out_of_flow
            || pseudo_style.float != rustkit_css::Float::None
        {
            pseudo_style.display = pseudo_style.display.blockified();
        }

        // font-size absolutizes against the parent's, as for elements in the
        // build walk (layout falls back to 16px on any non-Px size).
        let parent_font_px = match parent.map(|p| &p.font_size) {
            Some(rustkit_css::Length::Px(px)) => *px,
            _ => 16.0,
        };
        pseudo_style.font_size = match pseudo_style.font_size {
            rustkit_css::Length::Em(em) => rustkit_css::Length::Px(em * parent_font_px),
            rustkit_css::Length::Percent(pct) => rustkit_css::Length::Px(pct / 100.0 * parent_font_px),
            rustkit_css::Length::Rem(rem) => rustkit_css::Length::Px(rem * rustkit_css::root_font_px()),
            rustkit_css::Length::Zero => rustkit_css::Length::Px(0.0),
            other => other,
        };
        // TX2, as for an element.
        pseudo_style.apply_fixed_font_default(parent);

        // As for an element: no style (or `none`) on a side, no width.
        zero_width_of_styleless_sides(&mut pseudo_style);
        zero_width_of_borderless_sides(&mut pseudo_style);

        pseudo_style.settle_animation_opacity(stylesheets);

        let vars = match registry.as_deref() {
            Some(registry) => {
                let parent_px = parent
                    .map(|p| registered_props::font_px(&p.font_size, 16.0))
                    .unwrap_or(16.0);
                registered_props::compute_own(
                    Some(registry),
                    vars,
                    &declared_vars,
                    registered_props::font_px(&pseudo_style.font_size, parent_px),
                    self.building_viewport(),
                )
            }
            None => vars,
        };
        pseudo_style.custom_properties = vars;

        // Without `content` there is no box, so there is nothing to keep:
        // `*::before, *::after { box-sizing: … }` matches on every element.
        pseudo_style.content.is_some().then_some(pseudo_style)
    }
}

impl Engine {

    /// CH2.E16: mark a `::before`/`::after` box and the text run under it
    /// (which takes a copy of its style) with the pseudo-element's
    /// animation key, so a paint-only frame finds them.
    pub(crate) fn mark_pseudo_box(mut b: LayoutBox, key: usize) -> LayoutBox {
        b.pseudo_animation_key = Some(key);
        for child in &mut b.children {
            child.pseudo_animation_key = Some(key);
        }
        b
    }

    /// The box half of `create_pseudo_element`, from the cascaded style.
    pub(crate) fn pseudo_element_box(pseudo_style: ComputedStyle) -> Option<LayoutBox> {
        // Only create pseudo-element if content property is set
        let content = pseudo_style.content.as_ref()?;
        // `display: none` generates no box (CSS Display 3 §2.5). It used to
        // fall to the Block arm below, and an abspos one painted (reddit's
        // interstitial disc over its logo).
        if pseudo_style.display == rustkit_css::Display::None {
            return None;
        }

        // The box type follows `display`, as for elements. An always-Inline
        // pseudo put `::before { content:""; display:block; height:0;
        // margin-top:-5px }` (facebook's leading trim) on a line of its own,
        // one line-height tall, instead of an empty block.
        let box_type = match pseudo_style.display {
            rustkit_css::Display::Inline => BoxType::Inline,
            _ => BoxType::Block,
        };
        let mut pseudo_box = LayoutBox::new(box_type, pseudo_style.clone());
        if !pseudo_positioning_disabled() {
            Self::transfer_positioning(&mut pseudo_box, &pseudo_style);
        }

        // If content is not empty, add a text child
        if !content.is_empty() {
            let mut text_style = pseudo_style.clone();
            text_style.content = None;
            let text_box = LayoutBox::new(BoxType::Text(content.clone()), text_style);
            pseudo_box.children.push(text_box);
        }

        Some(pseudo_box)
    }

}
