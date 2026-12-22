use super::*;

impl Engine {
    /// Serialize an inline `<svg>` element subtree back to markup for
    /// rustkit-svg's parser. Attributes are emitted in sorted order because
    /// the same subtree is serialized twice per layout (cache insert in the
    /// relayout pre-pass, key lookup at box build) and HashMap iteration
    /// order is not a contract between two maps. Attribute values are
    /// emitted verbatim except for `"` — rustkit-svg reads them literally
    /// and does not decode entities.
    #[cfg(test)]
    pub(crate) fn serialize_svg_subtree(node: &Node) -> String {
        Self::serialize_svg_subtree_with(node, &HashMap::new())
    }

    /// `serialize_svg_subtree`, with each element's author paint
    /// declarations (`paint`, by raw NodeId) written into its `style`:
    /// author CSS beats a presentation attribute and loses to the
    /// element's own `style` unless `!important` (CSS Cascade 4 §6.1,
    /// SVG 2 §6.8). An element with no entry serializes as before, so a
    /// page without such rules keeps its cache keys.
    pub(crate) fn serialize_svg_subtree_with(node: &Node, paint: &HashMap<usize, SvgPaintStyle>) -> String {
        fn walk(node: &Node, paint: &HashMap<usize, SvgPaintStyle>, out: &mut String) {
            match &node.node_type {
                NodeType::Element {
                    tag_name,
                    attributes,
                    ..
                } => {
                    out.push('<');
                    out.push_str(tag_name);
                    let styled;
                    let attributes = match paint.get(&node.id.raw()).filter(|p| p.paints()) {
                        Some(p) => {
                            let mut a = attributes.clone();
                            for (name, value) in &p.attrs {
                                match value {
                                    Some(value) => a.insert(name.clone(), value.clone()),
                                    None => a.remove(name),
                                };
                            }
                            for property in &p.inherit {
                                a.remove(property);
                            }
                            let own = a.get("style").map(String::as_str).unwrap_or("");
                            // The own `!important` beats the author one
                            // (Cascade 4 §6.1); rustkit-svg's parser is
                            // last-wins and ignores `!important`, so leave
                            // the author one out.
                            let own_important = style_important_properties(own);
                            let important: String = p
                                .important
                                .split_inclusive(';')
                                .filter(|d| {
                                    d.split_once(':')
                                        .is_none_or(|(prop, _)| !own_important.contains(&prop.trim().to_ascii_lowercase()))
                                })
                                .collect();
                            let style = format!("{}{};{}{}", p.normal, own, important, p.animated);
                            a.insert("style".to_string(), style);
                            styled = a;
                            &styled
                        }
                        None => attributes,
                    };
                    // The pairs themselves, by name: nothing is looked up
                    // again, so nothing can be missing.
                    let mut pairs: Vec<(&String, &String)> = attributes.iter().collect();
                    pairs.sort_by(|a, b| a.0.cmp(b.0));
                    for (name, value) in pairs {
                        out.push(' ');
                        out.push_str(name);
                        out.push_str("=\"");
                        out.push_str(&value.replace('"', "&quot;"));
                        out.push('"');
                    }
                    out.push('>');
                    for child in node.children() {
                        walk(&child, paint, out);
                    }
                    out.push_str("</");
                    out.push_str(tag_name);
                    out.push('>');
                }
                NodeType::Text(text) => out.push_str(text),
                _ => {}
            }
        }
        let mut out = String::new();
        walk(node, paint, &mut out);
        out
    }

    /// `cache_svg_paint_styles` on the context, with view `view`'s sheets
    /// and the engine's scripting setting.
    pub(crate) fn cache_svg_paint_styles(&self, document: &Document, view: EngineViewId, viewport: Option<(f32, f32)>) {
        let view = self.views.get(&view);
        let lay = view.map(|v| &*v.lay);
        let external: Rc<Vec<Stylesheet>> = view.map(|v| v.external_stylesheets.clone()).unwrap_or_default();
        let owners: Rc<Vec<NodeId>> = view.map(|v| v.external_sheet_owners.clone()).unwrap_or_default();
        self.lctx
            .cache_svg_paint_styles(document, lay, &external, &owners, self.config.javascript_enabled, viewport);
        // The view's own document (a test may style a detached one).
        if let Some(view) = view {
            if let Some(own) = view.document.as_ref().filter(|d| std::ptr::eq(Rc::as_ptr(d), document)) {
                self.lctx.svg_paint_transitions(&view.lay, own);
                self.lctx.note_svg_paint(&view.lay, own);
            }
        }
    }
}

impl layout_ctx::LayoutCtx {
    /// `inline_svg_markup` with the author paint declarations of
    /// `svg_paint_styles` written in: what the cache, the box build and the
    /// shape index all key and parse, so the three agree.
    #[cfg(test)]
    pub(crate) fn inline_svg_markup_styled(&self, svg: &Rc<Node>) -> String {
        Engine::inline_svg_markup_with(svg, &self.svg_paint_styles.borrow())
    }

    /// The svg_cache key of `svg`'s styled markup (`inline_svg_markup_styled`),
    /// through the pre-pass memo (`svg_prepass`): serialized and hashed only
    /// when the svg, a subtree it references or their paint styles changed.
    pub(crate) fn inline_svg_key_for(&self, svg: &Rc<Node>) -> String {
        let paint = self.svg_paint_styles.borrow().clone();
        self.svg_prepass.borrow_mut().key_for(svg, &paint, |parts, paint| {
            Engine::inline_svg_key(&Engine::inline_svg_markup_from_parts(parts, paint))
        })
    }

    /// Collect, for every element inside an inline `<svg>`, the SVG paint
    /// declarations (`SVG_PAINT_PROPERTIES`) of the document's author rules
    /// that match it, ranked as the cascade ranks them: specificity of the
    /// matching selector, then order; `!important` apart. `var()` resolves
    /// against the custom properties declared on the root. Before this, an
    /// inline svg was painted from its markup alone, so `.icon { fill: red }`
    /// (Census #8: 86 of 100 sites) painted the initial black.
    ///
    /// `inherit` (and `unset` on an inherited property) as the winning
    /// value drops the declaration and the presentation attribute, so the
    /// parse-time inheritance gives the parent's value. Values are written
    /// with `'` for `"`, since rustkit-svg reads the markup without decoding
    /// `&quot;` (`url("#g")` is a common way to name a gradient). Only svgs
    /// in the document tree take document rules: those do not reach into a
    /// shadow tree.
    ///
    /// Not modelled: cascade layers for the paint rules (ranked as unlayered; custom-property
    /// rules are layered, `SvgPaintRules::layered`), element-scoped
    /// custom properties, shadow-tree sheets, `initial` and `revert*` (left
    /// out, so the presentation attribute or the inherited value stands
    /// where Chrome would use the initial or user-agent value).
    ///
    /// Cost (LAT4b): the map is kept per document while the DOM mutation
    /// generation, the `<link>` sheets and the viewport are unchanged, so a
    /// relayout that changed none of them (a hover restyle) reads no rule.
    /// After a DOM change the paint rules are taken as they were while the
    /// sheets are the same `Rc`s (`svg_paint_rules`), and when no paint rule
    /// reads siblings, children or document state, an element whose chain
    /// of ancestors is the same nodes keeps its style
    /// (`SvgPrepass::element_paint`). Otherwise: a rule reaches `node_matches` for an
    /// element only when its subject keys (`subject_keys`, the main
    /// cascade's rule-index keys: the subject compound's id, class, tag or
    /// attribute) admit the element, so `.icon-x path { fill }` is tested
    /// against the `path`s alone. Review 5634328533 measured the unfiltered
    /// version at 1.5 s for 500 icons x 50 rules in the debug test profile;
    /// `author_svg_paint_matching_bench` measures this one.
    pub(crate) fn cache_svg_paint_styles(
        &self,
        document: &Document,
        lay: Option<&layout_ctx::ViewLayout>,
        external: &Rc<Vec<Stylesheet>>,
        owners: &[NodeId],
        javascript_enabled: bool,
        viewport: Option<(f32, f32)>,
    ) {
        // The map is a function of the document's tree (its `<style>` text
        // and adopted sheets included), the `<link>` sheets and the
        // viewport: kept while none of them changed (LAT4b).
        // CH2.E19: the view's element state is part of the key when the
        // paint rules read it. The rules last read stand for the ones the
        // key is checked against: with the sheets the same (the rest of
        // the key), they are the same rules.
        let state = Self::svg_element_state(document, lay);
        let reads_state = {
            let prepass = self.svg_prepass.borrow();
            prepass.paint_rules.as_ref().is_none_or(|rules| rules.map_reads_state(prepass.var_attrs))
        };
        let key = svg_prepass::PaintKey {
            gen: rustkit_dom::mutation_generation(),
            external: Rc::downgrade(external),
            viewport: viewport.map(|(w, h)| (w.to_bits(), h.to_bits())),
            javascript_enabled,
            state: reads_state.then(|| state.clone()),
        };
        let kept = self.svg_prepass.borrow_mut().paint_for(document.root(), &key);
        if let Some(map) = kept {
            *self.svg_paint_styles.borrow_mut() = map;
            return;
        }
        // HOVER-FULL-REBUILD: the map last kept for this document under
        // the same DOM, sheets and viewport but another element state.
        let previous = self.svg_prepass.borrow().paint_under_other_state(document.root(), &key);
        let previous = previous.as_ref().map(|(was, map)| (was, &**map));
        let map =
            self.svg_paint_styles_of(document, lay, external, owners, javascript_enabled, viewport, &state, previous);
        // The rules read now decide whether the state is in the key.
        let key = svg_prepass::PaintKey {
            state: {
                let prepass = self.svg_prepass.borrow();
                prepass.paint_rules.as_ref().is_none_or(|rules| rules.map_reads_state(prepass.var_attrs))
            }
            .then_some(state),
            ..key
        };
        // An unchanged map stays the same `Rc`, which is what the markup
        // keys check first.
        let map = match self.svg_paint_styles.borrow().clone() {
            previous if *previous == map => previous,
            _ => Rc::new(map),
        };
        self.svg_prepass.borrow_mut().keep_paint(document.root(), key, map.clone());
        *self.svg_paint_styles.borrow_mut() = map;
    }

    /// A2.2: one pass of `lay`'s svg paint lane over `document` at its
    /// animation clock (`Animations::svg_update`), then the running values
    /// written into the paint map just cached (`SvgPaintStyle::animated`),
    /// so the svg markup, its cache key and raster, and the computed read
    /// (`svg_computed`) all take them. The lane's own `transition*` lists
    /// are the side cascade's (`SvgPaintStyle::transitions`).
    ///
    /// Cost: nothing when no svg element names a transition and the lane
    /// is empty. Otherwise the svgs are resolved only when the paint map or
    /// the DOM changed since the last pass, or a transition runs; a
    /// running one re-rasterises its svg every frame, as a moving
    /// `currentcolor` does.
    pub(crate) fn svg_paint_transitions(&self, lay: &layout_ctx::ViewLayout, document: &Rc<Document>) {
        let base = self.svg_paint_styles.borrow().clone();
        let mut anims = lay.animations.borrow_mut();
        let named = base.values().any(|s| !s.transitions.is_empty());
        if !named && anims.svg_lane_empty() {
            anims.svg_last = None;
            return;
        }
        let gen = rustkit_dom::mutation_generation();
        let unchanged = anims
            .svg_last
            .as_ref()
            .is_some_and(|(map, at)| *at == gen && std::ptr::eq(map.as_ptr(), Rc::as_ptr(&base)));
        if anims.svg_moving() || !unchanged {
            // One parse per distinct declaration list.
            let mut lists: HashMap<&[(String, String)], Rc<Vec<rustkit_css::TransitionItem>>> = HashMap::new();
            let mut paints = Vec::new();
            for svg in svg_computed::outermost_svgs(document) {
                for (node, (fill, stroke)) in svg_computed::resolve_paints(&svg, &base, svg_computed::BLACK) {
                    let declared = base.get(&node).map(|s| s.transitions.as_slice()).unwrap_or(&[]);
                    let items = (!declared.is_empty()).then(|| {
                        lists
                            .entry(declared)
                            .or_insert_with(|| {
                                let mut scratch = ComputedStyle::default();
                                for (property, value) in declared {
                                    self.apply_style_property(&mut scratch, property, value);
                                }
                                Rc::new(scratch.transitions)
                            })
                            .clone()
                    });
                    for (prop, paint) in [("fill", fill), ("stroke", stroke)] {
                        let spec = items.as_ref().and_then(|i| animations::svg_spec_for(i, prop).cloned());
                        if spec.is_some() || anims.svg_holds(node, prop) {
                            paints.push((node, prop, paint, spec));
                        }
                    }
                }
            }
            anims.svg_update(&paints);
            anims.svg_last = Some((Rc::downgrade(&base), gen));
        }
        let moving = anims.svg_overlay();
        drop(anims);
        if moving.is_empty() {
            return;
        }
        let mut map = (*base).clone();
        for (node, prop, colour) in moving {
            let style = map.entry(node).or_default();
            style.animated.push_str(&format!("{prop}:{};", css_color(colour)));
        }
        *self.svg_paint_styles.borrow_mut() = Rc::new(map);
    }

    /// Keep `document` and the paint map just cached on `lay`'s view for
    /// svg content's computed paint (`svg_computed`), read after the build.
    pub(crate) fn note_svg_paint(&self, lay: &layout_ctx::ViewLayout, document: &Rc<Document>) {
        let paint = self.svg_paint_styles.borrow().clone();
        *lay.svg_paint.borrow_mut() = Some(Rc::new(svg_computed::SvgPaintSnapshot::new(document, paint)));
    }

    /// CH2.E19: the element state `lay`'s view matches svg paint rules
    /// against: checkedness, the hovered and pressed chains, and the
    /// focused element with the elements above it.
    pub(crate) fn svg_element_state(_document: &Document, lay: Option<&layout_ctx::ViewLayout>) -> SvgElementState {
        let Some(lay) = lay else {
            return SvgElementState::default();
        };
        // The page's focus, as the cascade matches it (CH2.E22).
        let focus_within = lay.focus_chain.borrow().clone();
        SvgElementState {
            checked: lay.checked_states.borrow().clone(),
            hover: lay.hover_chain.borrow().clone(),
            active: lay.active_chain.borrow().clone(),
            focus: focus_within.first().copied(),
            focus_within,
            focus_visible: lay.focus_visible.get(),
        }
    }

    /// `cache_svg_paint_styles`'s map, computed.
    pub(crate) fn svg_paint_styles_of(
        &self,
        document: &Document,
        lay: Option<&layout_ctx::ViewLayout>,
        external: &Rc<Vec<Stylesheet>>,
        owners: &[NodeId],
        javascript_enabled: bool,
        viewport: Option<(f32, f32)>,
        state: &SvgElementState,
        previous: Option<(&SvgElementState, &HashMap<usize, SvgPaintStyle>)>,
    ) -> HashMap<usize, SvgPaintStyle> {
        // The same sheet list the cascade builds (#984 third HOLD): `<style>`
        // and `<link>` sheets in document order, each link under its media.
        let inline_owned = self.inline_sheets(document, lay, javascript_enabled);
        let order = sheet_document_order(document, &inline_owned, external.len(), owners, javascript_enabled);
        let inline: Vec<Rc<Stylesheet>> = inline_owned.into_iter().map(|(_, sheet)| sheet).collect();
        let rules = self.svg_paint_rules(inline, external, &order, viewport);
        let sheet_rule = |source: SheetRef, rule: usize| -> &rustkit_css::Rule {
            match source {
                SheetRef::Inline(i) => &rules.inline[i].rules[rule],
                SheetRef::External(i) => &external[i].rules[rule],
            }
        };
        // (order, rule, the subject keys of its selector list, its members with their specificities)
        let paint_rules: Vec<(usize, &rustkit_css::Rule, Rc<Vec<SubjectKey>>, Rc<Vec<SelectorMember>>)> = rules
            .paint
            .iter()
            .map(|(order, source, rule, keys, members)| {
                (*order, sheet_rule(*source, *rule), keys.clone(), members.clone())
            })
            .collect();
        // Share the same per-node custom properties between author paint
        // declarations and presentation attributes. Populate only on var().
        let mut memo = HashMap::new();
        // The rules match against the view's element state (CH2.E19).
        let _state = WalkCheckedScope::enter_for_svg_paint(state);
        svg_prepass::note_state(state);
        if paint_rules.is_empty() {
            return self.with_svg_attr_vars(document, &rules, &state.checked, HashMap::new(), memo);
        }

        fn walk(node: &Rc<Node>, under: bool, reached: &dyn Fn(usize) -> bool, f: &mut impl FnMut(&Rc<Node>, bool)) {
            let under = under || reached(node.id.raw());
            f(node, under);
            for child in node.children() {
                walk(&child, under, reached, f);
            }
        }
        // HOVER-FULL-REBUILD: with the DOM, sheets and viewport as they were
        // for `previous`, only the element state changed, and an element's
        // paint can change only when one of its ancestors (or itself), or,
        // for `+` and `~`, an earlier sibling of one, changed state: the
        // others keep their style from `previous`. A rule with `:has` reads
        // state below the element; then every element is computed again.
        let reach: Option<(std::collections::HashSet<usize>, &HashMap<usize, SvgPaintStyle>)> =
            previous.filter(|_| !rules.reads_below).map(|(was, map)| {
                let mut reached = std::collections::HashSet::new();
                for (raw, bits) in was.state_changes(state) {
                    let Some(node) = document.get_node(NodeId::new(raw)) else { continue };
                    reached.insert(raw);
                    let mut next = node.next_sibling().filter(|_| bits & rules.sibling_state != 0);
                    while let Some(sibling) = next {
                        reached.insert(sibling.id.raw());
                        next = sibling.next_sibling();
                    }
                }
                (reached, map)
            });
        let reached = |raw: usize| reach.as_ref().is_none_or(|(reached, _)| reached.contains(&raw));
        let checked = &state.checked;
        let mut compute = |n: &Rc<Node>| -> Option<SvgPaintStyle> {
            #[cfg(test)]
            SVG_PAINT_COMPUTES.with(|c| c.set(c.get() + 1));
            let NodeType::Element { tag_name, attributes, .. } = &n.node_type else { return None };
            let keyed = KeyedElement::of(tag_name, attributes);
            // (important, specificity, order, property, value)
            let mut won: Vec<(bool, (usize, usize, usize), usize, &str, String)> = Vec::new();
            // A2.2: the `transition*` declarations, ranked the same way.
            let mut transitions: Vec<(bool, (usize, usize, usize), usize, &str, String)> = Vec::new();
            for (order, rule, keys, members) in &paint_rules {
                let (order, rule) = (*order, *rule);
                if !Engine::keys_may_match_keyed(keys, &keyed) {
                    continue;
                }
                // SVG-PAINT-SELECTOR-CACHE: the members and their specificities were worked out
                // once, when the rule set was read (`svg_paint_rules`).
                let specificity = members
                    .iter()
                    .filter(|(member, _)| SelectorMatcher.node_matches(n, member, checked) == Some(true))
                    .map(|(_, specificity)| *specificity)
                    .max();
                let Some(specificity) = specificity else { continue };
                for decl in &rule.declarations {
                    let rustkit_css::PropertyValue::Specified(value) = &decl.value else { continue };
                    let property = decl.property.as_str();
                    let transition = SVG_TRANSITION_PROPERTIES.contains(&property);
                    if !transition && !SVG_PAINT_PROPERTIES.contains(&property) {
                        continue;
                    }
                    let value = if next_var(value).is_some() {
                        let vars = self.svg_custom_properties(n, &rules, checked, &mut memo);
                        let Some(value) = self.resolve_css_variables_or_invalid(value, &*vars) else {
                            continue;
                        };
                        value
                    } else {
                        resolve_light_dark(value.clone())
                    };
                    if transition {
                        transitions.push((decl.important, specificity, order, property, value));
                        continue;
                    }
                    if value.trim().is_empty() || value.contains(';') || (value.contains('"') && value.contains('\'')) {
                        continue;
                    }
                    let value = value.replace('"', "'");
                    won.push((decl.important, specificity, order, decl.property.as_str(), value));
                }
            }
            if won.is_empty() && transitions.is_empty() {
                return None;
            }
            won.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));
            transitions.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));
            let mut style = SvgPaintStyle {
                transitions: transitions
                    .into_iter()
                    .map(|(_, _, _, property, value)| (property.to_string(), value))
                    .collect(),
                ..SvgPaintStyle::default()
            };
            // The winner per property is its last entry; a CSS-wide
            // keyword there is applied here rather than written out.
            let mut keyword: HashMap<&str, String> = HashMap::new();
            for (_, _, _, property, value) in &won {
                keyword.insert(property, value.trim().to_ascii_lowercase());
            }
            let wide = |v: &str| matches!(v, "inherit" | "unset" | "initial" | "revert" | "revert-layer");
            for (property, value) in &keyword {
                let inherits = value == "inherit"
                    || (value == "unset" && !SVG_PAINT_NOT_INHERITED.contains(property));
                if inherits {
                    style.inherit.push(property.to_string());
                }
            }
            style.inherit.sort();
            won.retain(|(_, _, _, property, _)| !keyword.get(property).is_some_and(|v| wide(v)));
            if won.is_empty() && style.inherit.is_empty() && style.transitions.is_empty() {
                return None;
            }
            for (important, _, _, property, value) in won {
                let out = if important { &mut style.important } else { &mut style.normal };
                out.push_str(property);
                out.push(':');
                out.push_str(value.trim());
                out.push(';');
            }
            Some(style)
        };
        let mut prepass = self.svg_prepass.borrow_mut();
        let mut styles = HashMap::new();
        for svg_el in document.get_elements_by_tag_name("svg") {
            let mut above = svg_el.parent();
            let mut under = false;
            while let Some(node) = above.filter(|_| !under) {
                under = reached(node.id.raw());
                above = node.parent();
            }
            walk(&svg_el, under, &reached, &mut |n, under| {
                if styles.contains_key(&n.id.raw()) || !n.is_element() {
                    return;
                }
                if let (false, Some((_, map))) = (under, reach.as_ref()) {
                    // Its `var()` attributes are substituted again below.
                    let kept = map
                        .get(&n.id.raw())
                        .map(|style| SvgPaintStyle { attrs: Vec::new(), ..style.clone() })
                        .filter(|style| *style != SvgPaintStyle::default());
                    if let Some(style) = kept {
                        styles.insert(n.id.raw(), style);
                    }
                    return;
                }
                let style = match rules.local {
                    // The rules read only the element and its ancestors:
                    // an element whose chain is unchanged keeps its answer.
                    true => prepass.element_paint(n, &rules, &|raw| state.mark_bits(raw), &mut |n| compute(n)),
                    false => compute(n),
                };
                if let Some(style) = style {
                    styles.insert(n.id.raw(), style);
                }
            });
        }
        drop(prepass);
        self.with_svg_attr_vars(document, &rules, checked, styles, memo)
    }

    /// SVG-ATTR-VAR: `styles` with the `var()` of every svg element's
    /// presentation attributes substituted (`SvgPaintStyle::attrs`), against
    /// the element's own custom properties: the `--*` declarations of the
    /// author rules (`SvgPaintRules::vars`) and `style` attributes on it and
    /// its ancestors, HTML ones included, folded down from the root as the
    /// cascade folds them (`custom_properties::resolve`). Chrome 148
    /// computes github's hero `<rect fill="var(--brand-color-canvas-subtle)">`
    /// from a rule on an HTML ancestor; RustKit handed rustkit-svg the raw
    /// `var(...)`, which painted black.
    ///
    /// Not modelled: registered custom properties (`@property`), cascade
    /// layers, `var()` in an svg element's `style` attribute or in an author
    /// paint rule beyond the root's custom properties.
    ///
    /// Cost: one look at each svg element's attributes; the custom
    /// properties are worked out only for an element holding `var(` in a
    /// presentation attribute, and each ancestor's once per pass.
    pub(crate) fn with_svg_attr_vars(
        &self,
        document: &Document,
        rules: &SvgPaintRules,
        checked: &HashMap<usize, bool>,
        mut styles: HashMap<usize, SvgPaintStyle>,
        mut memo: HashMap<usize, Arc<CustomProperties>>,
    ) -> HashMap<usize, SvgPaintStyle> {
        let mut seen: std::collections::HashSet<usize> = std::collections::HashSet::new();
        let mut any = false;
        for svg_el in document.get_elements_by_tag_name("svg") {
            let mut stack = vec![svg_el];
            while let Some(n) = stack.pop() {
                stack.extend(n.children());
                let NodeType::Element { attributes, .. } = &n.node_type else { continue };
                if !seen.insert(n.id.raw()) {
                    continue;
                }
                let mut attrs: Vec<(String, Option<String>)> = Vec::new();
                for &name in SVG_PRESENTATION_ATTRIBUTES {
                    let Some(value) = attributes.get(name) else { continue };
                    if !value.to_ascii_lowercase().contains("var(") {
                        continue;
                    }
                    let vars = self.svg_custom_properties(&n, rules, checked, &mut memo);
                    let value = self
                        .resolve_css_variables_or_invalid(value, &*vars)
                        .map(|v| v.trim().replace('"', "'"))
                        .filter(|v| svg_attr_value_reads(name, v));
                    attrs.push((name.to_string(), value));
                }
                if !attrs.is_empty() {
                    any = true;
                    styles.entry(n.id.raw()).or_default().attrs = attrs;
                }
            }
        }
        self.svg_prepass.borrow_mut().var_attrs = any;
        styles
    }

    /// SVG-ATTR-VAR: the custom properties in effect on `node`, through
    /// `memo` (by raw NodeId) for the ancestors already worked out. The
    /// climb and the fold keep their own lists (no recursion on depth).
    pub(crate) fn svg_custom_properties(
        &self,
        node: &Rc<Node>,
        rules: &SvgPaintRules,
        checked: &HashMap<usize, bool>,
        memo: &mut HashMap<usize, Arc<CustomProperties>>,
    ) -> Arc<CustomProperties> {
        let mut chain: Vec<Rc<Node>> = Vec::new();
        let mut at = Some(node.clone());
        let mut base: Arc<CustomProperties> = Arc::default();
        // SVG-CUSTOM-PROPS-MEMO: the stamp of `base`'s fold (0: the top), while it is known.
        let keep = registered_props::current().is_none();
        // A rule that reads element state is read under the state of this pass.
        let epoch = if rules.vars_read_state { svg_prepass::state_epoch() & 0xffff_ffff } else { 0 };
        let rules_key = rules.id << 32 | epoch;
        let mut parent_stamp: Option<u64> = keep.then_some(0);
        while let Some(n) = at {
            if let Some(known) = memo.get(&n.id.raw()) {
                base = known.clone();
                parent_stamp = parent_stamp.and_then(|_| svg_prepass::custom_stamp(&n));
                break;
            }
            at = n.parent();
            if n.is_element() {
                chain.push(n);
            }
        }
        let external = rules.external.upgrade();
        for n in chain.into_iter().rev() {
            let NodeType::Element { tag_name, attributes, .. } = &n.node_type else { continue };
            let keyed = KeyedElement::of(tag_name, attributes);
            // What the rules that read siblings can see of the element, and which of the rules that
            // read anything else match it: a fold is kept only while both are the same.
            let sig = if rules.sibling_vars { svg_prepass::neighbourhood(&n) } else { 0 };
            let reading: Vec<svg_prepass::Reading> = rules
                .opaque_vars
                .iter()
                .filter(|(_, keys, _)| Engine::keys_may_match_keyed(keys, &keyed))
                .filter_map(|(order, _, members)| {
                    let won = members
                        .iter()
                        .filter(|(member, _)| SelectorMatcher.node_matches(&n, member, checked) == Some(true))
                        .map(|(_, specificity)| *specificity)
                        .max();
                    won.map(|specificity| (*order, specificity))
                })
                .collect();
            if let Some((stamp, kept)) = parent_stamp
                .and_then(|parent| svg_prepass::custom_kept(&n, attributes, rules_key, &reading, sig, parent))
            {
                base = kept;
                parent_stamp = Some(stamp);
                memo.insert(n.id.raw(), base.clone());
                continue;
            }
            #[cfg(test)]
            SVG_CUSTOM_FOLDS.with(|c| c.set(c.get() + 1));
            // (important, specificity, order, rule)
            let mut matched: Vec<(bool, (usize, usize, usize), usize, &rustkit_css::Rule)> = Vec::new();
            for (order, source, index, keys, members) in &rules.vars {
                if !Engine::keys_may_match_keyed(keys, &keyed) {
                    continue;
                }
                let rule = if rules.layered.is_empty() {
                    match *source {
                        SheetRef::Inline(i) => rules.inline.get(i).and_then(|s| s.rules.get(*index)),
                        SheetRef::External(i) => external.as_ref().and_then(|e| e.get(i)).and_then(|s| s.rules.get(*index)),
                    }
                } else {
                    rules.layered.iter().find(|(at, _)| at == source).and_then(|(_, s)| s.rules.get(*index))
                };
                let Some(rule) = rule else { continue };
                let specificity = members
                    .iter()
                    .filter(|(member, _)| SelectorMatcher.node_matches(&n, member, checked) == Some(true))
                    .map(|(_, specificity)| *specificity)
                    .max();
                if let Some(specificity) = specificity {
                    for important in [false, true] {
                        if rule.declarations.iter().any(|d| d.important == important && d.property.starts_with("--")) {
                            matched.push((important, specificity, *order, rule));
                        }
                    }
                }
            }
            // As the main cascade: layers in order, reversed for `!important`; `custom_properties::declarations`
            // reads `revert-layer` against input sorted this way.
            matched.sort_by(|a, b| {
                let layers = if a.0 {
                    b.3.layer_order.cmp(&a.3.layer_order)
                } else {
                    a.3.layer_order.cmp(&b.3.layer_order)
                };
                a.0.cmp(&b.0).then(layers).then((a.1, a.2).cmp(&(b.1, b.2)))
            });
            let inline_decls: Vec<String> = attributes
                .get("style")
                .map(|s| rustkit_css::split_declaration_list(s))
                .unwrap_or_default();
            let declared = custom_properties::declarations(
                matched.iter().filter(|r| !r.0).map(|r| r.3),
                matched.iter().filter(|r| r.0).map(|r| r.3),
                &inline_decls,
            );
            base = custom_properties::resolve(&base, &declared, registered_props::current().as_deref());
            if let Some(parent) = parent_stamp {
                let stamp = svg_prepass::custom_keep(&n, attributes, rules_key, reading, sig, parent, base.clone());
                parent_stamp = Some(stamp);
            }
            memo.insert(n.id.raw(), base.clone());
        }
        base
    }
}

impl layout_ctx::LayoutCtx {
    /// The author rules that set an svg paint property, of `inline` and
    /// `external` in the cascade's `order` (`sheet_document_order`: document
    /// position across both kinds, each `<link>` sheet with its media list,
    /// which must match `viewport` for the sheet to count) at `viewport`,
    /// with the root's custom properties: kept while the sheets, their
    /// order and media are the same (LAT4b), since reading them means
    /// visiting every rule of every sheet.
    pub(crate) fn svg_paint_rules(
        &self,
        inline: Vec<Rc<Stylesheet>>,
        external: &Rc<Vec<Stylesheet>>,
        sheet_order: &[(SheetRef, String)],
        viewport: Option<(f32, f32)>,
    ) -> Rc<SvgPaintRules> {
        let viewport_bits = viewport.map(|(w, h)| (w.to_bits(), h.to_bits()));
        {
            let mut prepass = self.svg_prepass.borrow_mut();
            // A set whose `<link>` sheets are gone can never match again.
            prepass.paint_rules_kept.retain(|kept| kept.external.strong_count() > 0);
            let found = prepass.paint_rules_kept.iter().position(|kept| {
                kept.inline.len() == inline.len()
                    && kept.inline.iter().zip(&inline).all(|(a, b)| Rc::ptr_eq(a, b))
                    && std::ptr::eq(kept.external.as_ptr(), Rc::as_ptr(external))
                    && kept.viewport == viewport_bits
                    && kept.order == sheet_order
            });
            if let Some(at) = found {
                let kept = prepass.paint_rules_kept.remove(at);
                prepass.paint_rules_kept.push(kept.clone());
                prepass.paint_rules = Some(kept.clone());
                return kept;
            }
        }
        let mut paint_uses_vars = false;
        let mut paint = Vec::new();
        let mut vars = Vec::new();
        // A `<link>` sheet whose media does not match this viewport (or
        // any, without one: conditional rules stay out, as in the cascade)
        // contributes nothing.
        let sources = sheet_order.iter().filter_map(|(slot, media)| {
            if !media.is_empty() && !viewport.is_some_and(|(w, h)| rustkit_css::media_query_list_matches(media, w, h)) {
                return None;
            }
            Some(match *slot {
                SheetRef::Inline(i) => (SheetRef::Inline(i), &*inline[i]),
                SheetRef::External(i) => (SheetRef::External(i), &external[i]),
            })
        });
        let sources: Vec<(SheetRef, &Stylesheet)> = sources.collect();
        // Cascade layers, for the custom-property rules only (paint rules still rank as unlayered): copies of the
        // sheets with their layers ranked as the main cascade does, made only when some sheet has a layer.
        let layered = if sources.iter().any(|(_, s)| !s.layer_statements.is_empty() || s.rules.iter().any(|r| r.layer.is_some())) {
            let mut copies: Vec<Stylesheet> = sources.iter().map(|(_, s)| Stylesheet::clone(s)).collect();
            rustkit_css::assign_layer_order(&mut copies);
            sources.iter().map(|(source, _)| *source).zip(copies).collect()
        } else {
            Vec::new()
        };
        let mut order = 0;
        for (source, sheet) in sources {
            for (index, rule) in sheet.rules.iter().enumerate() {
                if !(rule.media.is_empty() || viewport.is_some_and(|(w, h)| rule.applies_at(w, h))) {
                    continue;
                }
                if rule.declarations.iter().any(|d| {
                    SVG_PAINT_PROPERTIES.contains(&d.property.as_str())
                        || SVG_TRANSITION_PROPERTIES.contains(&d.property.as_str())
                }) {
                    let keys = self.subject_keys(&rule.selector);
                    paint_uses_vars |= rule.declarations.iter().any(|decl| {
                        (SVG_PAINT_PROPERTIES.contains(&decl.property.as_str())
                            || SVG_TRANSITION_PROPERTIES.contains(&decl.property.as_str()))
                            && matches!(&decl.value, rustkit_css::PropertyValue::Specified(v) if next_var(v).is_some())
                    });
                    paint.push((order, source, index, keys, selector_members(&rule.selector)));
                }
                if rule.declarations.iter().any(|d| d.property.starts_with("--")) {
                    vars.push((order, source, index, self.subject_keys(&rule.selector), selector_members(&rule.selector)));
                }
                order += 1;
            }
        }
        // Whether a rule could read anything but the element and its
        // ancestors (siblings, children, document state); conservative,
        // by the selector text.
        const NON_LOCAL: &[&str] = &[
            "+", "~", ":has", ":nth", ":first", ":last", ":only", ":empty", ":defined", ":target", ":scope",
        ];
        // A variable used by a paint rule can depend on a different
        // selector. Include those selectors in reuse and hover checks.
        let selectors = || {
            paint.iter().chain(vars.iter().filter(|_| paint_uses_vars))
                .map(|(_, source, index, ..)| match *source {
                    SheetRef::Inline(i) => inline[i].rules[*index].selector.as_str(),
                    SheetRef::External(i) => external[i].rules[*index].selector.as_str(),
                })
        };
        let local = selectors().all(|selector| !NON_LOCAL.iter().any(|t| selector.contains(t)));
        const STATE: &[&str] = &[":hover", ":active", ":focus", ":checked", ":indeterminate", ":default"];
        let reads_state = selectors().any(|selector| STATE.iter().any(|t| selector.contains(t)));
        let nonlocal_vars: Vec<(usize, Rc<Vec<SubjectKey>>, Rc<Vec<SelectorMember>>, bool)> = vars
            .iter()
            .filter(|(_, source, index, ..)| {
                let selector = match *source {
                    SheetRef::Inline(i) => &inline[i].rules[*index].selector,
                    SheetRef::External(i) => &external[i].rules[*index].selector,
                };
                NON_LOCAL.iter().any(|t| selector.contains(t))
            })
            .map(|(order, source, index, keys, members)| {
                let selector = match *source {
                    SheetRef::Inline(i) => &inline[i].rules[*index].selector,
                    SheetRef::External(i) => &external[i].rules[*index].selector,
                };
                // `:has` and the document-state ones read more than siblings and children.
                let opaque = [":has", ":target", ":scope", ":defined", ":indeterminate", ":default"]
                    .iter()
                    .any(|t| selector.contains(t));
                (*order, keys.clone(), members.clone(), opaque)
            })
            .collect();
        let sibling_vars = nonlocal_vars.iter().any(|(.., opaque)| !opaque);
        let opaque_vars: Vec<_> =
            nonlocal_vars.into_iter().filter(|(.., opaque)| *opaque).map(|(o, k, m, _)| (o, k, m)).collect();
        let vars_read_state = vars.iter().any(|(_, source, index, ..)| {
            let selector = match *source {
                SheetRef::Inline(i) => &inline[i].rules[*index].selector,
                SheetRef::External(i) => &external[i].rules[*index].selector,
            };
            STATE.iter().any(|t| selector.contains(t))
        });
        // HOVER-FULL-REBUILD: whether a paint rule can read the state of an
        // element's descendants (`:has`), or of its earlier siblings.
        let reads_below = selectors().any(|selector| selector.contains(":has"));
        // By state (`SvgElementState::state_changes`' bits): a paint rule
        // has the pseudo-class with a `+` or `~` after it, so a change of
        // that state reaches the element's later siblings.
        let sibling_state = selectors()
            .flat_map(|selector| {
                [(":hover", 1u8), (":active", 2), (":focus", 4 | 8 | 16), (":checked", 32)].into_iter().filter_map(
                    move |(pseudo, bits)| {
                        selector
                            .match_indices(pseudo)
                            .any(|(at, _)| selector[at..].contains(['+', '~']))
                            .then_some(bits)
                    },
                )
            })
            .fold(0, |all, bits| all | bits);
        let rules = Rc::new(SvgPaintRules {
            inline,
            external: Rc::downgrade(external),
            viewport: viewport_bits,
            order: sheet_order.to_vec(),
            layered,
            paint,
            vars,
            id: svg_prepass::next_rules_id(),
            sibling_vars,
            opaque_vars,
            local,
            reads_state,
            vars_read_state,
            reads_below,
            sibling_state,
        });
        let mut prepass = self.svg_prepass.borrow_mut();
        prepass.paint_rules = Some(rules.clone());
        // SVG_PAINT_RULES_KEPT sets: a page, its frames and a few more.
        prepass.paint_rules_kept.push(rules.clone());
        let over = prepass.paint_rules_kept.len().saturating_sub(SVG_PAINT_RULES_KEPT);
        prepass.paint_rules_kept.drain(..over);
        drop(prepass);
        rules
    }
}

/// How many sets of svg paint rules are kept (SVG-PREPASS-CACHE): enough for a page and its
/// frames laid out in turn; each holds its `<style>` sheets, so not unbounded.
pub(crate) const SVG_PAINT_RULES_KEPT: usize = 4;

/// Where a rule of `SvgPaintRules` is: the n-th `<style>` sheet or the
/// n-th `<link>` sheet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum SheetRef {
    Inline(usize),
    External(usize),
}

/// One member of a paint rule's selector list and its specificity (SVG-PAINT-SELECTOR-CACHE).
pub(crate) type SelectorMember = (String, (usize, usize, usize));

/// `selector`'s top-level members, each with its specificity: what an svg paint style's
/// computation used to work out from the text for every element and every candidate rule.
/// Read once per kept rule set (`svg_paint_rules`).
pub(crate) fn selector_members(selector: &str) -> Rc<Vec<SelectorMember>> {
    #[cfg(test)]
    SVG_PAINT_SELECTOR_PARSES.with(|c| c.set(c.get() + 1));
    Rc::new(
        SelectorMatcher::split_top_level_commas(selector)
            .into_iter()
            .map(|member| {
                #[cfg(test)]
                SVG_PAINT_SELECTOR_PARSES.with(|c| c.set(c.get() + 1));
                (member.to_string(), SelectorMatcher.selector_specificity(member))
            })
            .collect(),
    )
}

/// The paint rules of one set of sheets (`svg_paint_rules`).
pub(crate) struct SvgPaintRules {
    pub(crate) inline: Vec<Rc<Stylesheet>>,
    pub(crate) external: std::rc::Weak<Vec<Stylesheet>>,
    pub(crate) viewport: Option<(u32, u32)>,
    /// The sheets' cascade order and link media (`sheet_document_order`).
    pub(crate) order: Vec<(SheetRef, String)>,
    /// The sheets that count, copied with their `@layer` ranks assigned (`Rule::layer_order`); empty when no
    /// sheet has a layer, and the rules are then the sheets' own.
    pub(crate) layered: Vec<(SheetRef, Stylesheet)>,
    /// (cascade order, sheet, rule index, subject keys, selector members with their specificities)
    pub(crate) paint: Vec<(usize, SheetRef, usize, Rc<Vec<SubjectKey>>, Rc<Vec<SelectorMember>>)>,
    /// SVG-ATTR-VAR: the rules that declare a custom property, as `paint`.
    pub(crate) vars: Vec<(usize, SheetRef, usize, Rc<Vec<SubjectKey>>, Rc<Vec<SelectorMember>>)>,
    /// No paint rule reads more than the element and its ancestors.
    pub(crate) local: bool,
    /// SVG-CUSTOM-PROPS-MEMO: a number for this set of rules; whether a custom-property rule reads
    /// siblings or children (`svg_prepass::neighbourhood` is then part of a kept fold's key); and
    /// the ones that read more (`:has`, document state): (order, subject keys, members). Element
    /// state is keyed by `svg_prepass::state_epoch`.
    pub(crate) id: u64,
    pub(crate) sibling_vars: bool,
    pub(crate) opaque_vars: Vec<(usize, Rc<Vec<SubjectKey>>, Rc<Vec<SelectorMember>>)>,
    /// A paint rule reads element state (CH2.E19).
    pub(crate) reads_state: bool,
    /// SVG-ATTR-VAR: a custom-property rule reads element state; the paint
    /// map then follows it while some presentation attribute holds `var()`
    /// (`SvgPrepass::var_attrs`).
    pub(crate) vars_read_state: bool,
    /// HOVER-FULL-REBUILD: a paint rule has `:has`, so it can read the
    /// state of the element's descendants.
    pub(crate) reads_below: bool,
    /// The states (`SvgElementState::state_changes`' bits) a paint rule
    /// reads of an earlier sibling: the pseudo-class with `+` or `~` after it.
    pub(crate) sibling_state: u8,
}

impl SvgPaintRules {
    /// Whether the paint map read element state: a paint rule did, or a
    /// custom-property rule did and some attribute's `var()` read it.
    pub(crate) fn map_reads_state(&self, var_attrs: bool) -> bool {
        self.reads_state || (var_attrs && self.vars_read_state)
    }
}

impl Engine {
    /// The markup rustkit-svg parses for one inline `<svg>`: its own subtree,
    /// then, inside a trailing `<defs>` (never painted on its own), every
    /// element its `<use>`s name by `#id` that lives elsewhere in the page.
    /// Sprite sheets sit in a separate hidden `<svg>`, so without these the
    /// references could not resolve. Being part of the markup, the
    /// referenced content is part of the cache key: a sprite sheet inserted
    /// or changed later re-parses the icon.
    #[cfg(test)]
    pub(crate) fn inline_svg_markup(svg: &Rc<Node>) -> String {
        Self::inline_svg_markup_with(svg, &HashMap::new())
    }

    /// `inline_svg_markup`, with author paint declarations written into the
    /// elements `paint` names (`serialize_svg_subtree_with`).
    #[cfg(test)]
    pub(crate) fn inline_svg_markup_with(svg: &Rc<Node>, paint: &HashMap<usize, SvgPaintStyle>) -> String {
        relayout_cause::count_svg_work(0, 1);
        #[cfg(test)]
        INLINE_SVG_MARKUP_BUILDS.with(|n| n.set(n.get() + 1));
        // Resolved by a walk of the svg's tree, built on the first id asked
        // for; the pre-pass resolves through its id index instead.
        let mut by_id: Option<HashMap<String, std::rc::Weak<Node>>> = None;
        let parts = svg_prepass::svg_parts(svg, &mut |id| {
            by_id
                .get_or_insert_with(|| svg_prepass::id_index(&svg_prepass::tree_root(svg)))
                .get(id)
                .and_then(std::rc::Weak::upgrade)
        });
        Self::markup_of_parts(&parts, paint)
    }

    /// The markup of `parts`: the svg, then the elements it references
    /// inside a trailing `<defs>`.
    pub(crate) fn markup_of_parts(parts: &svg_prepass::SvgParts, paint: &HashMap<usize, SvgPaintStyle>) -> String {
        let mut out = Self::serialize_svg_subtree_with(&parts.roots[0], paint);
        if parts.defs {
            out.push_str("<defs>");
            for target in &parts.roots[1..] {
                out.push_str(&Self::serialize_svg_subtree_with(target, paint));
            }
            out.push_str("</defs>");
        }
        out
    }

    /// `markup_of_parts` for the pre-pass memo: counted as a markup built.
    pub(crate) fn inline_svg_markup_from_parts(parts: &svg_prepass::SvgParts, paint: &HashMap<usize, SvgPaintStyle>) -> String {
        relayout_cause::count_svg_work(0, 1);
        #[cfg(test)]
        INLINE_SVG_MARKUP_BUILDS.with(|n| n.set(n.get() + 1));
        Self::markup_of_parts(parts, paint)
    }

    /// Cache key for an inline SVG: content-addressed so identical icons
    /// (repeated list markers, nav glyphs) share one parsed document, and
    /// deterministic across the two serializations of one layout pass.
    /// FNV-1a rather than DefaultHasher because the latter's stability is
    /// unspecified. The `inline-svg:` scheme survives the display-list URL
    /// normalization: joining an absolute URL against any base returns it
    /// unchanged.
    pub(crate) fn inline_svg_key(xml: &str) -> String {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in xml.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        format!("inline-svg:{:016x}", hash)
    }

}

impl layout_ctx::LayoutCtx {
    /// Parse every inline `<svg>` subtree in the document into svg_cache so
    /// the box build (which runs with `&self`) can size them and the
    /// display-list splice can paint them. Runs per relayout; already-cached
    /// keys are skipped, so steady-state cost is one serialize per svg.
    /// `lay` is the view the pass is for (`None` outside one: no key of
    /// it is transient).
    pub(crate) fn cache_inline_svgs(&self, document: &Document, lay: Option<&layout_ctx::ViewLayout>) {
        // Nothing in the document and nothing in its paint map changed
        // since the last pass: every svg's document is cached (LAT4b).
        let paint = self.svg_paint_styles.borrow().clone();
        if self.svg_prepass.borrow().pass_done(document.root(), &paint) {
            return;
        }
        // A2.2: an svg holding a moving svg paint value is parsed under a
        // new key each frame. Those keys are this view's transient ones: its
        // next pass evicts the ones it no longer uses. Another view's keys,
        // and every svg that holds no moving value, are left alone.
        let moving_svgs = lay.map(|_| Self::svgs_holding_animated(document, &paint)).unwrap_or_default();
        let transient = lay.is_some_and(|lay| !lay.svg_transient_keys.borrow().is_empty());
        let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut parsed: Vec<String> = Vec::new();
        let mut looked_at = 0u32;
        for svg_el in document.get_elements_by_tag_name_shadow_including("svg") {
            looked_at += 1;
            let key = self.inline_svg_key_for(&svg_el);
            if transient {
                used.insert(key.clone());
            }
            if self.svg_cache.borrow().contains_key(&key) || self.svg_prepass.borrow().failed.contains(&key) {
                continue;
            }
            let parts = self.svg_prepass.borrow_mut().parts(&svg_el);
            let xml = Engine::inline_svg_markup_from_parts(&parts, &paint);
            match rustkit_svg::SvgDocument::parse(&xml) {
                Ok(doc) => {
                    if moving_svgs.contains(&svg_el.id.raw()) {
                        parsed.push(key.clone());
                    }
                    self.svg_cache.borrow_mut().insert(key, doc);
                }
                Err(e) => {
                    debug!(?e, "Inline SVG failed to parse; box stays unpainted");
                    self.svg_prepass.borrow_mut().failed.insert(key);
                }
            }
        }
        if let Some(lay) = lay {
            let mut keys = lay.svg_transient_keys.borrow_mut();
            let mut cache = self.svg_cache.borrow_mut();
            keys.retain(|key| {
                let keep = used.contains(key);
                if !keep {
                    cache.remove(key);
                }
                keep
            });
            keys.extend(parsed);
        }
        relayout_cause::count_svg_work(looked_at, 0);
        self.svg_prepass.borrow_mut().note_pass(document.root(), &paint);
    }

    /// Every `<svg>` element (raw NodeId) at or above an element whose
    /// paint map entry holds a moving svg paint value: the svgs whose
    /// markup, and so cache key, changes each frame.
    pub(crate) fn svgs_holding_animated(
        document: &Document,
        paint: &HashMap<usize, SvgPaintStyle>,
    ) -> std::collections::HashSet<usize> {
        let mut out = std::collections::HashSet::new();
        for (&node, style) in paint {
            if style.animated.is_empty() {
                continue;
            }
            let mut at = document.get_node(NodeId::new(node));
            while let Some(n) = at {
                if n.tag_name().is_some_and(|t| t.eq_ignore_ascii_case("svg")) {
                    out.insert(n.id.raw());
                }
                at = n.parent();
            }
        }
        out
    }
}

impl Engine {

    /// Index every inline `<svg>` subtree's shape geometry by the same
    /// content-hash key the box build and the paint splice use.
    ///
    /// Keyed by content hash, so two identical svgs on one page share an
    /// entry — which is harmless and not an ambiguity: identical subtrees
    /// yield identical child segments and identical user-space geometry, and
    /// each svg box resolves its OWN selector prefix from its own identity.
    pub(crate) fn inline_svg_shape_index(&self, document: &Document) -> HashMap<String, InlineSvgShapes> {
        let mut index = HashMap::new();
        let svg_cache = self.lctx.svg_cache.borrow();
        for svg_el in document.get_elements_by_tag_name_shadow_including("svg") {
            let key = self.lctx.inline_svg_key_for(&svg_el);
            if index.contains_key(&key) {
                continue;
            }
            let Some(svg) = svg_cache.get(&key) else {
                // No parsed document means the box build took its cache-MISS
                // exit and painted nothing, so there is no geometry to report.
                continue;
            };
            let mut shapes = Vec::new();
            Self::collect_svg_shapes(&svg_el, "", &mut shapes);
            index.insert(
                key,
                InlineSvgShapes {
                    view_box: svg.view_box,
                    stretch: svg.stretch,
                    shapes,
                },
            );
        }
        index
    }

    /// Walk an inline `<svg>` subtree, collecting each shape's user-space
    /// bbox under the selector Chrome reports for it.
    ///
    /// `parent_path` is relative to the `<svg>` itself and starts empty; the
    /// svg's own prefix is joined on at export time from its box identity, so
    /// one walk serves every box sharing this subtree's content hash.
    ///
    /// Selector segments come from `child_selector_segments` with
    /// `parent_is_foreign = true` — the SAME machinery, and the same
    /// `:nth-of-type` and foreign-content class rules, that the HTML side is
    /// pinned to by `tools/parity_oracle/verify_selector_key.mjs`. A parallel
    /// implementation here is exactly how a confident wrong join gets built.
    ///
    /// A `transform` attribute REFUSES that element and its whole subtree:
    /// this walk composes no transforms, and a shape reported at its
    /// untransformed position would be a wrong box rather than a missing one.
    pub(crate) fn collect_svg_shapes(node: &Rc<Node>, parent_path: &str, out: &mut Vec<SvgShapeBox>) {
        let children = node.children();
        let segments = Self::child_selector_segments(&children, true);
        for (child, segment) in children.iter().zip(segments) {
            let NodeType::Element {
                tag_name,
                attributes,
                ..
            } = &child.node_type
            else {
                continue;
            };
            if attributes.contains_key("transform") {
                continue;
            }
            let Some(segment) = segment else { continue };
            let path = match parent_path.is_empty() {
                true => segment,
                false => format!("{parent_path} > {segment}"),
            };
            let tag_lower = lower_tag(tag_name);
            if let Some((x, y, width, height)) = svg_shape_user_bbox(&tag_lower, attributes) {
                out.push(SvgShapeBox {
                    tag: tag_lower.to_string(),
                    selector: path.clone(),
                    x,
                    y,
                    width,
                    height,
                });
            }
            // `<g>` and friends carry no geometry of their own but hold
            // shapes that do, so the walk continues through them.
            Self::collect_svg_shapes(child, &path, out);
        }
    }

    /// Parse a `data:image/svg+xml` image into svg_cache under its own url,
    /// the key the display-list splice looks up, so it paints as vector
    /// commands like a fetched SVG. Left to the raster lane, ImageManager's
    /// stand-in rasterizer drew only solid `<rect>`s (bing's gradient logo
    /// painted nothing). A data: url needs no request, so this runs at the
    /// splice: the first layout paints it, and so does any later one.
    pub(crate) fn cache_data_svg(&self, url: &str) {
        if !url.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("data:")) || self.lctx.svg_cache.borrow().contains_key(url) {
            return;
        }
        let Ok((media_type, body)) = rustkit_net::decode_data_url(url) else {
            return;
        };
        let essence = media_type.split(';').next().unwrap_or_default().trim();
        if !essence.eq_ignore_ascii_case("image/svg+xml") {
            return;
        }
        match rustkit_svg::SvgDocument::parse(&String::from_utf8_lossy(&body)) {
            Ok(doc) => {
                let doc = image_svg(doc);
                if let Ok(mut svgs) = self.lctx.canvas_svgs.lock() {
                    svgs.insert(url.to_string(), std::sync::Arc::new(doc.clone()));
                }
                self.lctx.svg_cache.borrow_mut().insert(url.to_string(), doc);
                self.lctx.svg_images.set(self.lctx.svg_images.get() + 1);
            }
            Err(e) => {
                debug!(?e, "data: SVG image failed to parse; left to the raster lane");
            }
        }
    }
}
