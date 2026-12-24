use super::*;

impl layout_ctx::LayoutCtx {
    /// Check if a selector matches an element.
    ///
    /// `ancestors` is a list of (tag_name, classes, id) tuples from parent to root.
    /// `siblings_before` is a list of (tag_name, classes, id) tuples for preceding siblings.
    /// `sib` carries the element's position among its siblings (see
    /// [`SiblingContext`]).
    /// Cheap necessary condition for `selector_matches`: can this selector's
    /// SUBJECT (the last compound of any list member) possibly be this
    /// element? `false` means `selector_matches` would return false too, so
    /// the cascade can skip the full matcher.
    ///
    /// Why it exists: the cascade tests every rule against every element,
    /// and `selector_matches` re-validates, re-splits and re-tokenizes the
    /// selector string on each call. Wikipedia (~3k rules x ~4k elements)
    /// spent 33-41s per style pass there, so every real site with a real
    /// stylesheet failed the 30s load budget on the real-site board.
    ///
    /// The key is derived with the matcher's OWN validity check, comma split,
    /// pseudo-element guard and tokenizer, and only from constraints
    /// `simple_selector_matches_with_pseudo` enforces unconditionally on the
    /// subject (its id, its leading class, its tag), so it can never reject
    /// a rule the matcher would accept. Keys are cached per selector string.
    pub(crate) fn build_rule_index(&self, stylesheets: &[Stylesheet]) -> RuleIndex {
        let mut ix = RuleIndex::empty(RuleIndex::source_of(stylesheets));
        ix.reads.invalidation.var_uses = Rc::new(sheets_var_uses(stylesheets));
        for (s, sheet) in stylesheets.iter().enumerate() {
            self.index_sheet(&mut ix, s as u32, sheet);
        }
        ix
    }

    /// File `sheet`'s rules (sheet `s` of the list) in `ix`, after those
    /// already there.
    pub(crate) fn index_sheet(&self, ix: &mut RuleIndex, s: u32, sheet: &Stylesheet) {
        for (r, rule) in sheet.rules.iter().enumerate() {
            let g = ix.rules.len() as u32;
            ix.rules.push((s, r as u32));
            let keys = self.subject_keys(&rule.selector);
            for key in keys.iter() {
                ix.main.file(key, g);
            }
            ix.keys.push(keys);
            let members = SelectorMatcher.list_member_specificity(rule.selector.trim());
            // `selector_specificity` splits a list with the same
            // `split_top_level_commas` and takes its members' max, so a
            // list's specificity is the max of the members just computed.
            // A single selector (no members) is scored whole.
            let whole = match members.iter().map(|&(_, spec)| spec).max() {
                Some(max) => max,
                None => SelectorMatcher.selector_specificity(&rule.selector),
            };
            ix.specificity.push(whole);
            ix.member_specificity.push(members);
            let prepared = SelectorMatcher.prepared_selector(rule.selector.trim());
            ix.reads.hover.note(rule.selector.trim(), ":hover", HOVER_MARK);
            ix.reads.active.note(rule.selector.trim(), ":active", ACTIVE_MARK);
            ix.reads.focus.note(rule.selector.trim(), ":focus", FOCUS_MARK);
            ix.reads.focus_within.note(rule.selector.trim(), ":focus-within", FOCUS_WITHIN_MARK);
            ix.reads.focus_visible.note(rule.selector.trim(), ":focus-visible", FOCUS_VISIBLE_MARK);
            ix.reads.invalidation
                .note_rule(rule.selector.trim(), rule.declarations.iter().map(|d| (d.property.as_str(), declaration_text(&d.value))));
            if rule.selector.contains(":defined") {
                ix.reads.invalidation.defined = true;
            }
            let positional = ix.reads.note(&prepared);
            ix.reads.positional.push(positional);
            ix.prepared.push(prepared);
            let mut pseudo_keys = [None, None];
            let mut pseudo_prepared = [None, None];
            let mut pseudo_members = [Vec::new(), Vec::new()];
            // Same test as create_pseudo_element's (the single-colon
            // form covers the double-colon one), per member of the
            // list. Filed under the keys of the BASE selectors, the ones
            // create_pseudo_element prefilters: a bare `::before` can
            // match any element; a base with no keys never passes
            // `rule_may_match`.
            for (which, (suffix, pseudo, buckets)) in [
                (":before", "::before", &mut ix.before),
                (":after", "::after", &mut ix.after),
            ]
            .into_iter()
            .enumerate()
            {
                let Some((base, bare, members)) =
                    pseudo_list_base(&rule.selector, pseudo, suffix)
                else {
                    continue;
                };
                pseudo_prepared[which] = Some(SelectorMatcher.prepared_selector(&base));
                pseudo_members[which] = members;
                if bare {
                    buckets.universal.push(g);
                } else {
                    let keys = self.subject_keys(&base);
                    for key in keys.iter() {
                        buckets.file(key, g);
                    }
                    pseudo_keys[which] = Some(keys);
                }
            }
            ix.pseudo_keys.push(pseudo_keys);
            ix.pseudo_prepared.push(pseudo_prepared);
            ix.pseudo_member_specificity.push(pseudo_members);
        }
    }

    /// `build_rule_index` from one index per sheet, each kept in
    /// [`RULE_INDEX_PARTS`] under the sheet's selectors and merged in
    /// document order: a build after one sheet arrived or changed indexes
    /// that sheet alone (SHEET-ADD-SCOPED-RESTYLE A). On YouTube each of the
    /// three sheets that arrive during the load rebuilt the index of all
    /// ~19k rules, ~160 ms each.
    ///
    /// A sheet's index is a function of its selectors alone (see
    /// `shared_rule_index`), so a sheet with the same selectors gets the
    /// same part, wherever it sits and however it came back (enabled
    /// again, its media matching again, moved). The merge numbers each
    /// part's rules after the ones before it and unions what the parts
    /// read, in the order `build_rule_index` would have met them, so the
    /// result is the index `build_rule_index` builds.
    pub(crate) fn rule_index_from_parts(&self, stylesheets: &[Stylesheet]) -> RuleIndex {
        let mut ix = RuleIndex::empty(RuleIndex::source_of(stylesheets));
        let (mut reused, mut indexed) = (0, 0);
        for (s, sheet) in stylesheets.iter().enumerate() {
            if sheet.rules.is_empty() {
                continue;
            }
            let key = RuleIndexPart::key(sheet);
            let part = match RULE_INDEX_PARTS.with(|c| c.borrow_mut().get(key, sheet)) {
                Some(part) => {
                    reused += 1;
                    part
                }
                None => {
                    indexed += 1;
                    let mut index = RuleIndex::empty((0, 0, 0));
                    self.index_sheet(&mut index, 0, sheet);
                    let part = Rc::new(RuleIndexPart {
                        selectors: sheet.rules.iter().map(|r| r.selector.clone()).collect(),
                        paint: sheet.rules.iter().map(rule_note).collect(),
                        index,
                    });
                    RULE_INDEX_PARTS.with(|c| c.borrow_mut().insert(key, part.clone()));
                    part
                }
            };
            ix.append(s as u32, &part.index);
        }
        // STYLE-PAINT-CHECK: what custom property uses read follows declarations, keyframes and
        // container preludes, which a part (keyed on its selectors) does not: it comes from its
        // own per-sheet cache, keyed on those (VAR-USES-PER-SHEET).
        ix.reads.invalidation.var_uses = cached_sheets_var_uses(stylesheets);
        RULE_INDEX_PARTS.with(|c| c.borrow_mut().end_build());
        rule_index_sheets_count(reused, indexed);
        ix
    }
}


impl layout_ctx::LayoutCtx {
    /// The identity of the sheets a build is about to index, when it can
    /// vouch for them: the cached `<style>` sheets (immutable while shared)
    /// and the view's external list (likewise), the adopted sheets' text,
    /// plus the viewport the `@media` filter will use. `None` when the external sheets are not
    /// the building view's own list or the cache is off; the rule index
    /// then compares selectors.
    pub(crate) fn sheets_fingerprint(
        &self,
        inline: &[Rc<Stylesheet>],
        external: &[Stylesheet],
        adopted: &[String],
        viewport: Option<(f32, f32)>,
        order: &[(SheetRef, String)],
    ) -> Option<SheetsFingerprint> {
        if !sheet_cache_enabled() {
            return None;
        }
        let external = match external.is_empty() {
            true => None,
            false => {
                let building = self.building.borrow();
                let own = &building.as_ref()?.external_sheets;
                if !std::ptr::eq(own.as_slice(), external) {
                    return None;
                }
                Some(own.clone())
            }
        };
        Some(SheetsFingerprint {
            viewport,
            inline: inline.to_vec(),
            external,
            adopted: adopted.to_vec(),
            order: order.to_vec(),
        })
    }
}


/// STYLE-PAINT-CHECK: what each custom property's uses in `stylesheets` read: every rule's
/// declarations, every `@keyframes` frame and every `@container` prelude.
pub(crate) fn sheets_var_uses(stylesheets: &[Stylesheet]) -> crate::style_paint_check::VarUses {
    let mut uses = crate::style_paint_check::VarUses::default();
    for sheet in stylesheets {
        for frame in sheet.keyframes.iter().flat_map(|k| &k.frames) {
            for declaration in &frame.declarations {
                uses.note_declaration(&declaration.property, &declaration.value);
            }
        }
        for rule in &sheet.rules {
            for declaration in &rule.declarations {
                if let rustkit_css::PropertyValue::Specified(value) = &declaration.value {
                    uses.note_declaration(&declaration.property, value);
                }
            }
            for prelude in &rule.container {
                uses.note_prelude(prelude);
            }
        }
    }
    uses
}

/// VAR-USES-PER-SHEET: what one sheet gives `sheets_var_uses`, in the order it meets them: each
/// `@keyframes` frame's and each rule's declaration whose value names a custom property (`--`),
/// with its property, and each `@container` prelude that names one (property `None`). Nothing
/// else in the sheet changes what its uses read: `note_declaration` and `note_prelude` skip text
/// without `--`.
pub(crate) fn var_inputs(sheet: &Stylesheet) -> Vec<(Option<&str>, &str)> {
    let mut inputs = Vec::new();
    for frame in sheet.keyframes.iter().flat_map(|k| &k.frames) {
        for declaration in &frame.declarations {
            if declaration.value.contains("--") {
                inputs.push((Some(declaration.property.as_str()), declaration.value.as_str()));
            }
        }
    }
    for rule in &sheet.rules {
        for declaration in &rule.declarations {
            if let rustkit_css::PropertyValue::Specified(value) = &declaration.value {
                if value.contains("--") {
                    inputs.push((Some(declaration.property.as_str()), value.as_str()));
                }
            }
        }
        for prelude in &rule.container {
            if prelude.contains("--") {
                inputs.push((None, prelude.as_str()));
            }
        }
    }
    inputs
}

/// VAR-USES-PER-SHEET: what one sheet's custom property uses read, with the inputs
/// (`var_inputs`) it was noted from.
pub(crate) struct VarUsesPart {
    pub(crate) inputs: Vec<(Option<String>, String)>,
    pub(crate) uses: Rc<crate::style_paint_check::VarUses>,
}

impl VarUsesPart {
    /// Where [`VarUsesParts`] files a sheet's part: a hash of its inputs, in order. Content only:
    /// no URL, owner or position.
    pub(crate) fn key(inputs: &[(Option<&str>, &str)]) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        inputs.hash(&mut h);
        h.finish()
    }

    /// Notes `inputs` as `sheets_var_uses` notes the sheet they came from.
    pub(crate) fn note(inputs: &[(Option<&str>, &str)]) -> Self {
        let mut uses = crate::style_paint_check::VarUses::default();
        for (property, value) in inputs {
            match property {
                Some(property) => uses.note_declaration(property, value),
                None => uses.note_prelude(value),
            }
        }
        VarUsesPart {
            inputs: inputs.iter().map(|(p, v)| (p.map(str::to_string), v.to_string())).collect(),
            uses: Rc::new(uses),
        }
    }

    /// Whether this part was noted from exactly `inputs` (a hash match is checked in full).
    pub(crate) fn noted_from(&self, inputs: &[(Option<&str>, &str)]) -> bool {
        self.inputs.len() == inputs.len()
            && self.inputs.iter().zip(inputs).all(|((p, v), (q, w))| p.as_deref() == *q && v == w)
    }
}

/// The per-sheet `var_uses` of this thread's recent builds, by [`VarUsesPart::key`], and the
/// last merge. Bounded like [`RuleIndexParts`]: past [`VarUsesParts::MAX_INPUTS`], a build
/// drops every part it did not use.
#[derive(Default)]
pub(crate) struct VarUsesParts {
    /// Each part with the build that last used it.
    pub(crate) entries: HashMap<u64, Vec<(Rc<VarUsesPart>, u64)>>,
    pub(crate) inputs: usize,
    pub(crate) build: u64,
    /// The parts the last build merged, in order, and what the merge answered: the same parts
    /// in the same order answer the same.
    pub(crate) last: Option<(Vec<Rc<VarUsesPart>>, Rc<crate::style_paint_check::VarUses>)>,
}

impl VarUsesParts {
    /// Several times the custom property uses of the largest board site's sheets.
    pub(crate) const MAX_INPUTS: usize = 200_000;

    pub(crate) fn get(&mut self, key: u64, inputs: &[(Option<&str>, &str)]) -> Option<Rc<VarUsesPart>> {
        let build = self.build;
        let (part, used) = self.entries.get_mut(&key)?.iter_mut().find(|(part, _)| part.noted_from(inputs))?;
        *used = build;
        Some(part.clone())
    }

    pub(crate) fn insert(&mut self, key: u64, part: Rc<VarUsesPart>) {
        self.inputs += part.inputs.len();
        self.entries.entry(key).or_default().push((part, self.build));
    }

    pub(crate) fn end_build(&mut self) {
        if self.inputs > Self::MAX_INPUTS {
            let build = self.build;
            self.entries.retain(|_, parts| {
                parts.retain(|(_, used)| *used == build);
                !parts.is_empty()
            });
            self.inputs = self.entries.values().flatten().map(|(part, _)| part.inputs.len()).sum();
        }
        self.build += 1;
    }
}

thread_local! {
    /// The per-sheet `var_uses` `cached_sheets_var_uses` merges.
    pub(crate) static VAR_USES_PARTS: std::cell::RefCell<VarUsesParts> =
        std::cell::RefCell::new(VarUsesParts::default());
}

/// VAR-USES-PER-SHEET: `sheets_var_uses`, from one part per sheet, each kept under a hash of
/// what the sheet says (`var_inputs`) and merged in document order, so a build notes only the
/// sheets whose content it has not met. Noting YouTube's whole list cost ~5.5 ms of extract per
/// build (#1779). Any change to a sheet's declarations, keyframes or container preludes (by
/// CSSOM or new text) is other content, so another part; a disabled or removed sheet is not in
/// `stylesheets`. The answer is the one `sheets_var_uses` gives (checked on every test build).
pub(crate) fn cached_sheets_var_uses(stylesheets: &[Stylesheet]) -> Rc<crate::style_paint_check::VarUses> {
    let merged = VAR_USES_PARTS.with(|c| {
        let mut cache = c.borrow_mut();
        let (mut reused, mut noted) = (0, 0);
        let mut parts = Vec::with_capacity(stylesheets.len());
        for sheet in stylesheets {
            let inputs = var_inputs(sheet);
            // No inputs, no uses: nothing to merge.
            if inputs.is_empty() {
                continue;
            }
            let key = VarUsesPart::key(&inputs);
            let part = match cache.get(key, &inputs) {
                Some(part) => {
                    reused += 1;
                    part
                }
                None => {
                    noted += 1;
                    let part = Rc::new(VarUsesPart::note(&inputs));
                    cache.insert(key, part.clone());
                    part
                }
            };
            parts.push(part);
        }
        var_uses_sheets_count(reused, noted);
        let same = |last: &[Rc<VarUsesPart>]| {
            last.len() == parts.len() && last.iter().zip(&parts).all(|(a, b)| Rc::ptr_eq(a, b))
        };
        let merged = match &cache.last {
            Some((last, uses)) if same(last) => uses.clone(),
            _ => match parts.as_slice() {
                [] => Rc::default(),
                [one] => one.uses.clone(),
                [first, rest @ ..] => {
                    let mut uses = (*first.uses).clone();
                    for part in rest {
                        uses.append(&part.uses);
                    }
                    Rc::new(uses)
                }
            },
        };
        cache.last = Some((parts, merged.clone()));
        cache.end_build();
        merged
    });
    #[cfg(test)]
    assert_eq!(*merged, sheets_var_uses(stylesheets), "VAR-USES-PER-SHEET: the cached answer is the whole-list one");
    merged
}

#[cfg(test)]
thread_local! {
    /// The sheets the `var_uses` notes on this thread took from the per-sheet cache, and the
    /// sheets they noted.
    pub(crate) static VAR_USES_SHEETS: Cell<[usize; 2]> = const { Cell::new([0; 2]) };
}

pub(crate) fn var_uses_sheets_count(_reused: usize, _noted: usize) {
    #[cfg(test)]
    VAR_USES_SHEETS.with(|c| {
        let [reused, noted] = c.get();
        c.set([reused + _reused, noted + _noted]);
    });
}

/// [`VAR_USES_SHEETS`] so far on this thread: (taken from the cache, noted).
#[cfg(test)]
pub(crate) fn var_uses_sheets_for_test() -> [usize; 2] {
    VAR_USES_SHEETS.with(|c| c.get())
}

impl layout_ctx::LayoutCtx {
    /// `build_rule_index`, reused while the selectors don't change. A page
    /// load lays out 2-3 times over a freshly extracted copy of the same
    /// sheets, and rebuilding the index each time was ~38% of github's
    /// cascade. The index is a function of the selectors alone (their
    /// keys, specificity and prepared form are pure, and rules are found
    /// by position), so the same selectors in the same sheets in the same
    /// order get the same index.
    ///
    /// Two ways to know they are the same: `fingerprint` equal to the one
    /// the index was last reused or built under (a pointer compare per
    /// sheet: the sheets themselves are the same, see `SheetsFingerprint`),
    /// or, failing that, a compare of every selector.
    pub(crate) fn shared_rule_index(
        &self,
        stylesheets: &[Stylesheet],
        fingerprint: Option<SheetsFingerprint>,
    ) -> Rc<RuleIndex> {
        let same = |built: &[Vec<String>], paint: &[Vec<u8>]| {
            built.len() == stylesheets.len()
                && paint.len() == stylesheets.len()
                && built
                    .iter()
                    .zip(paint)
                    .zip(stylesheets)
                    .all(|((selectors, paint), sheet)| same_rules(selectors, paint, sheet))
        };
        let reused = LAST_RULE_INDEX.with(|c| {
            let mut last = c.borrow_mut();
            let last = last.as_mut()?;
            let identical = matches!(
                (&fingerprint, &last.fingerprint),
                (Some(now), Some(then)) if now.same_as(then)
            );
            if identical {
                rule_index_reuse_count(0);
                return Some(last.index.clone());
            }
            if !same(&last.selectors, &last.paint) {
                return None;
            }
            // STYLE-PAINT-CHECK: the index also holds what each custom property's uses read,
            // which follows the declarations, keyframes and container preludes, not the
            // selectors (#1779 R2): the same selectors over other declarations build again.
            let uses = cached_sheets_var_uses(stylesheets);
            if !Rc::ptr_eq(&uses, &last.index.reads.invalidation.var_uses)
                && *uses != *last.index.reads.invalidation.var_uses
            {
                return None;
            }
            rule_index_reuse_count(1);
            last.fingerprint = fingerprint.clone();
            Some(last.index.clone())
        });
        if let Some(ix) = reused {
            return ix;
        }
        rule_index_reuse_count(2);
        let index = Rc::new(self.rule_index_from_parts(stylesheets));
        let selectors = stylesheets
            .iter()
            .map(|sheet| sheet.rules.iter().map(|r| r.selector.clone()).collect())
            .collect();
        let paint = stylesheets.iter().map(|sheet| sheet.rules.iter().map(rule_note).collect()).collect();
        LAST_RULE_INDEX.with(|c| {
            *c.borrow_mut() = Some(LastRuleIndex {
                selectors,
                paint,
                fingerprint,
                index: index.clone(),
            })
        });
        index
    }

    pub(crate) fn rule_may_match(
        &self,
        selector: &str,
        tag_name: &str,
        attributes: &rustkit_dom::AttrMap,
    ) -> bool {
        Engine::keys_may_match(&self.subject_keys(selector), tag_name, attributes)
    }
}

impl Engine {

    /// `rule_may_match` with the subject keys already in hand (the rule
    /// index stores them per rule).
    pub(crate) fn keys_may_match(
        keys: &[SubjectKey],
        tag_name: &str,
        attributes: &rustkit_dom::AttrMap,
    ) -> bool {
        Self::keys_may_match_keyed(keys, &KeyedElement::of(tag_name, attributes))
    }

    /// `keys_may_match` for a caller that tests many rules against one
    /// element: `KeyedElement::of` looks the element's `id` and `class` up
    /// once, instead of once per key of every candidate rule (11% of
    /// wikipedia's cascade went to those repeated attribute lookups).
    pub(crate) fn keys_may_match_keyed(keys: &[SubjectKey], element: &KeyedElement) -> bool {
        keys.iter().any(|k| {
            k.id.as_deref().is_none_or(|id| element.id == Some(id))
                && k.tag
                    .as_deref()
                    .is_none_or(|t| t.eq_ignore_ascii_case(element.tag_name))
                && k.class.as_deref().is_none_or(|c| {
                    element
                        .class
                        .is_some_and(|cl| cl.split_whitespace().any(|x| x == c))
                })
                && k.attr
                    .as_deref()
                    .is_none_or(|a| element.attributes.contains_key(a))
        })
    }

}

impl layout_ctx::LayoutCtx {
    /// The subject requirements of each member of a selector list, cached
    /// per selector string. `rule_may_match` is true for an element only if
    /// some key's id/tag/class all hold, and the rule index buckets rules by
    /// the same keys, so the two can never disagree about a candidate.
    pub(crate) fn subject_keys(&self, selector: &str) -> Rc<Vec<SubjectKey>> {
        thread_local! {
            // HASHER-SWAP: keyed by a page's selector text, so seeded.
            static KEYS: std::cell::RefCell<rustkit_layout::hashers::SeededMap<String, Rc<Vec<SubjectKey>>>> =
                std::cell::RefCell::new(rustkit_layout::hashers::SeededMap::default());
        }

        // Mirrors the per-branch requirements of
        // simple_selector_matches_with_pseudo for the subject compound. The
        // compound matches an element only if one of the keys pushed holds;
        // pushing none means the matcher can never accept it.
        fn keys_for_compound(engine: &layout_ctx::LayoutCtx, compound: &str, out: &mut Vec<SubjectKey>) {
            if compound == "*" {
                return out.push(SubjectKey::default());
            }
            let stop = |c: char| c == '.' || c == '#' || c == ':' || c == '[';
            if let Some(id) = compound.strip_prefix('#') {
                // A bare id is the whole remainder; in a longer compound
                // (#x.c, #x:hover) the leading id is still required.
                let end = if is_bare_id(id) { id.len() } else { id.find(stop).unwrap_or(id.len()) };
                return out.push(SubjectKey {
                    id: Some(css_ident(&id[..end]).into_owned()),
                    ..Default::default()
                });
            }
            if compound.starts_with('.')
                && !compound.contains(['#', '[', ':'])
            {
                // Every listed class is required; the first one suffices.
                return out.push(SubjectKey {
                    class: compound[1..]
                        .split('.')
                        .find(|s| !s.is_empty())
                        .map(|c| css_ident(c).into_owned()),
                    ..Default::default()
                });
            }
            let tag_end = compound.find(stop).unwrap_or(compound.len());
            // `*:hover`, `*.a`: the universal selector names no tag (CH2.E22).
            let tag_part = Some(&compound[..tag_end]).filter(|t| *t != "*").unwrap_or("");
            let rest = &compound[tag_end..];
            let class = rest.strip_prefix('.').map(|r| {
                let end = r.find(stop).unwrap_or(r.len());
                css_ident(&r[..end]).into_owned()
            });
            let mut key = SubjectKey {
                tag: (!tag_part.is_empty()).then(|| tag_part.to_ascii_lowercase()),
                class,
                ..Default::default()
            };
            if let Some(r) = rest.strip_prefix('[') {
                // The matcher's first check after the tag: the element must
                // carry the attribute match_attribute_selector looks up.
                let end = SelectorMatcher::attr_bracket_end(r);
                key.attr = Some(SelectorMatcher::attr_selector_name(&r[..end]).to_string());
            } else if key.tag.is_none() {
                if let Some(r) = rest.strip_prefix(':') {
                    // The matcher's first check: this pseudo-class.
                    let (name, arg, _) = SelectorMatcher.parse_pseudo_class(r);
                    match (name.as_str(), arg) {
                        ("root" | "scope", _) => key.tag = Some("html".to_string()),
                        ("is" | "where" | "matches" | "-webkit-any", Some(arg)) => {
                            // Some member must match the element
                            // (`SubjectPart::List`): a compound member on
                            // the element, a complex member with the
                            // element as its subject, so its keys are its
                            // subject compound's (`.dark *` files under
                            // the universal bucket).
                            for member in SelectorMatcher::split_top_level_commas(&arg) {
                                if SelectorMatcher::selector_has_combinator(member) {
                                    keys_for(engine, &SelectorMatcher.prepared_selector(member.trim()), out);
                                } else {
                                    keys_for_compound(engine, member, out);
                                }
                            }
                            return;
                        }
                        _ => {}
                    }
                }
            }
            out.push(key)
        }

        // Read off the prepared selector, which has already validated, split
        // and tokenized the string the way the matcher does (`Never` for an
        // invalid, pseudo-element or subject-less selector), so the index
        // no longer repeats that work per rule (~150 ms of github's index).
        fn keys_for(engine: &layout_ctx::LayoutCtx, prepared: &PreparedSelector, out: &mut Vec<SubjectKey>) {
            match prepared {
                PreparedSelector::Never => {}
                PreparedSelector::List(members) => {
                    for m in members {
                        keys_for(engine, m, out);
                    }
                }
                PreparedSelector::Complex { tokens, .. } => {
                    if let Some((compound, _)) = tokens.last() {
                        keys_for_compound(engine, compound, out)
                    }
                }
            }
        }

        KEYS.with(|cache| {
            if let Some(k) = cache.borrow().get(selector) {
                return k.clone();
            }
            let mut v = Vec::new();
            keys_for(self, &SelectorMatcher.prepared_selector(selector.trim()), &mut v);
            let v = Rc::new(v);
            let mut cache = cache.borrow_mut();
            // Selectors are page-controlled; keep a runaway page from
            // growing this without bound.
            if cache.len() > 100_000 {
                cache.clear();
            }
            cache.insert(selector.to_string(), v.clone());
            v
        })
    }
}

/// The rules of one layout build, bucketed by their subject keys.
///
/// Real sites ship tens of thousands of rules (facebook: 30,705 in one
/// atomic-CSS sheet) and the cascade used to test every rule against every
/// element, three times over (the element plus `::before` and `::after`):
/// 6–10 s per relayout on facebook, microsoft, apple and wikipedia, and past
/// the 30 s load budget on github and cnn. An element can only match a rule
/// through one of its subject keys (see `Engine::subject_keys`), so the rules
/// filed under the element's id, classes, attribute names, tag and the universal bucket are a
/// superset of the rules `rule_may_match` admits. Each candidate still goes
/// through the same `rule_may_match` + `selector_matches`, in rule order, so
/// the cascade's answer does not change; only the rules it could never have
/// admitted are skipped.
pub(crate) struct RuleIndex {
    /// Identity of the stylesheet slice the index was built from: address,
    /// sheet count and rule count. The index is only consulted for that slice.
    pub(crate) source: (usize, usize, usize),
    /// Global rule index -> (sheet, rule within sheet).
    pub(crate) rules: Vec<(u32, u32)>,
    /// Global rule index -> the subject keys of its selector, and (for a
    /// `:before`/`:after` rule with a non-empty base) of its base selector.
    /// Computed once here so `rule_may_match` doesn't re-hash the selector
    /// string for every candidate of every element (24% of github's cascade).
    pub(crate) keys: Vec<Rc<Vec<SubjectKey>>>,
    /// Both per pseudo, `[::before, ::after]`: one list can hold both.
    pub(crate) pseudo_keys: Vec<[Option<Rc<Vec<SubjectKey>>>; 2]>,
    /// Global rule index -> for a `:before`/`:after` rule, its prepared
    /// (trimmed) base selector, empty base included. `pseudo_element_style`
    /// matched the base by string, re-hashing it into the prepared cache for
    /// every candidate of every element (~20% of wikipedia's cascade).
    pub(crate) pseudo_prepared: Vec<[Option<Rc<PreparedSelector>>; 2]>,
    /// Global rule index -> per pseudo, the specificity of each member that
    /// names it (see `pseudo_list_base`); empty where `pseudo_prepared` is
    /// None.
    pub(crate) pseudo_member_specificity: Vec<[PseudoMemberSpecificity; 2]>,
    /// Global rule index -> `selector_specificity` of its selector, so a
    /// matched rule doesn't re-scan its selector string on every element.
    pub(crate) specificity: Vec<(usize, usize, usize)>,
    /// Global rule index -> `list_member_specificity` of its selector (empty
    /// unless it is a top-level list), for `matched_specificity`.
    pub(crate) member_specificity: Vec<Vec<(usize, (usize, usize, usize))>>,
    /// Global rule index -> its prepared selector, so the cascade doesn't
    /// SipHash the selector string into the prepared cache on every
    /// candidate of every element.
    pub(crate) prepared: Vec<Rc<PreparedSelector>>,
    /// What the prepared selectors read, for match sharing.
    pub(crate) reads: SelectorReads,
    /// Every rule, by its subject keys.
    pub(crate) main: RuleBuckets,
    /// Rules whose selector ends in `:before`/`::before` (resp. after), the
    /// only rules `create_pseudo_element` can use, by the subject keys of
    /// their base selector (`pseudo_base_selector`).
    pub(crate) before: RuleBuckets,
    pub(crate) after: RuleBuckets,
}

/// Global rule indices filed by subject key. Each list is ascending.
#[derive(Default)]
pub(crate) struct RuleBuckets {
    pub(crate) by_id: HashMap<String, Vec<u32>>,
    pub(crate) by_class: HashMap<String, Vec<u32>>,
    /// Keyed by the attribute name an attribute-first subject requires.
    pub(crate) by_attr: HashMap<String, Vec<u32>>,
    pub(crate) by_tag: HashMap<String, Vec<u32>>,
    pub(crate) universal: Vec<u32>,
}

impl RuleBuckets {
    /// File rule `g` under one of `key`'s required fields. Any one is
    /// enough: an element lacking it fails that key in rule_may_match.
    pub(crate) fn file(&mut self, key: &SubjectKey, g: u32) {
        let bucket = if let Some(id) = &key.id {
            self.by_id.entry(id.clone()).or_default()
        } else if let Some(class) = &key.class {
            self.by_class.entry(class.clone()).or_default()
        } else if let Some(attr) = &key.attr {
            self.by_attr.entry(attr.clone()).or_default()
        } else if let Some(tag) = &key.tag {
            self.by_tag.entry(tag.clone()).or_default()
        } else {
            &mut self.universal
        };
        if bucket.last() != Some(&g) {
            bucket.push(g);
        }
    }

    /// File `part`'s rules, numbered from `base`: every one of them after
    /// every rule filed here, so each list stays ascending.
    pub(crate) fn append(&mut self, part: &RuleBuckets, base: u32) {
        for (into, from) in [
            (&mut self.by_id, &part.by_id),
            (&mut self.by_class, &part.by_class),
            (&mut self.by_attr, &part.by_attr),
            (&mut self.by_tag, &part.by_tag),
        ] {
            for (key, rules) in from {
                into.entry(key.clone()).or_default().extend(rules.iter().map(|g| g + base));
            }
        }
        self.universal.extend(part.universal.iter().map(|g| g + base));
    }

    /// Candidate global rule indices for an element, ascending, no repeats.
    pub(crate) fn candidates(&self, tag_name: &str, attributes: &rustkit_dom::AttrMap) -> Vec<u32> {
        let mut out: Vec<u32> = self.universal.clone();
        if !self.by_id.is_empty() {
            if let Some(v) = attributes.get("id").and_then(|id| self.by_id.get(id)) {
                out.extend_from_slice(v);
            }
        }
        if !self.by_class.is_empty() {
            if let Some(classes) = attributes.get("class") {
                for c in classes.split_whitespace() {
                    if let Some(v) = self.by_class.get(c) {
                        out.extend_from_slice(v);
                    }
                }
            }
        }
        if !self.by_attr.is_empty() {
            for name in attributes.keys() {
                if let Some(v) = self.by_attr.get(name.as_str()) {
                    out.extend_from_slice(v);
                }
            }
        }
        if !self.by_tag.is_empty() {
            let folded;
            let tag = if tag_name.bytes().any(|b| b.is_ascii_uppercase()) {
                folded = tag_name.to_ascii_lowercase();
                &folded[..]
            } else {
                tag_name
            };
            if let Some(v) = self.by_tag.get(tag) {
                out.extend_from_slice(v);
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }
}

/// What a rule's subject keys are tested against, read off an element once:
/// its tag, its `id` and `class` attribute values, and (for a key that names
/// an attribute) the attribute map itself.
pub(crate) struct KeyedElement<'a> {
    pub(crate) tag_name: &'a str,
    pub(crate) id: Option<&'a str>,
    pub(crate) class: Option<&'a str>,
    pub(crate) attributes: &'a rustkit_dom::AttrMap,
}

impl<'a> KeyedElement<'a> {
    pub(crate) fn of(tag_name: &'a str, attributes: &'a rustkit_dom::AttrMap) -> Self {
        KeyedElement {
            tag_name,
            id: attributes.get("id").map(String::as_str),
            class: attributes.get("class").map(String::as_str),
            attributes,
        }
    }
}

/// The order `!important` declarations cascade in when layers are involved:
/// layer order reversed (CSS Cascade 5 §6.4), then specificity and source
/// order as usual. `rules` is already in normal order. `None` when that order
/// serves both passes: no matched rule is layered, or none has an important
/// declaration.
pub(crate) fn layered_important_order<'a>(
    rules: &[(&'a Rule, (usize, usize, usize), usize)],
) -> Option<Vec<(&'a Rule, (usize, usize, usize), usize)>> {
    let layered = rules.iter().any(|r| r.0.layer_order != rustkit_css::UNLAYERED);
    if !layered || !rules.iter().any(|r| r.0.declarations.iter().any(|d| d.important)) {
        return None;
    }
    let mut out = rules.to_vec();
    out.sort_by(|a, b| {
        (std::cmp::Reverse(a.0.layer_order), a.1, a.2)
            .cmp(&(std::cmp::Reverse(b.0.layer_order), b.1, b.2))
    });
    Some(out)
}

/// CSS Cascade 5 §7.3.3, `revert-layer`: the (layer, property) pairs one
/// importance pass must skip. When the declaration that wins a property
/// WITHIN a layer is `revert-layer`, that layer contributes nothing for the
/// property and the result of the layers below it stands. In the unlayered
/// rules it rolls back to the layered result. `rules` is in the pass's cascade
/// order, so the last declaration seen for a pair is its winner.
///
/// The keyword was dropped as an unknown value, which left the same layer's
/// earlier declaration in force: linkedin hides its hero with
/// `.h { display: none }` and shows it on desktop with
/// `@media (min-width: 768px) { .d { display: revert-layer } }`, both in one
/// layer, so the hero never appeared.
///
/// Pairs are matched by property name, so a `revert-layer` longhand does not
/// roll back a shorthand declared in the same layer. Empty (no allocation) on
/// any element no `revert-layer` declaration reaches.
pub(crate) fn reverted_layer_properties<'a>(
    rules: impl Iterator<Item = &'a Rule>,
    important: bool,
) -> Vec<(u32, &'a str)> {
    let mut winners: Vec<((u32, &'a str), bool)> = Vec::new();
    for rule in rules {
        for decl in &rule.declarations {
            if decl.important != important {
                continue;
            }
            let reverts = matches!(
                &decl.value,
                rustkit_css::PropertyValue::Specified(s)
                    if s.len() >= 12 && s.trim().eq_ignore_ascii_case("revert-layer")
            );
            if !reverts && winners.is_empty() {
                continue;
            }
            let key = (rule.layer_order, decl.property.as_str());
            match winners.iter_mut().find(|w| w.0 == key) {
                Some(w) => w.1 = reverts,
                None if reverts => winners.push((key, true)),
                None => {}
            }
        }
    }
    winners.into_iter().filter(|w| w.1).map(|w| w.0).collect()
}

/// The selector a `…::before`/`…:before` rule matches its host with, as
/// `create_pseudo_element` computes it. The rule index files pseudo rules
/// by the keys of this same string, so the two cannot disagree.
pub(crate) fn pseudo_base_selector<'a>(selector: &'a str, pseudo: &str, single_colon: &str) -> &'a str {
    selector
        .trim_end_matches(pseudo)
        .trim_end_matches(single_colon)
        .trim()
}

/// For the members of a selector list that end in one pseudo-element: each
/// one's `(position among them, specificity)`, pseudo-element counted, most
/// specific first (ties keep source order), as `matched_specificity` takes
/// them. Never empty.
pub(crate) type PseudoMemberSpecificity = Vec<(usize, (usize, usize, usize))>;

/// The base selectors of the members of a selector list that end in `pseudo`
/// (`single_colon` covers both spellings), as one list, whether one of
/// them is bare (`::before` alone styles every element's), and each one's
/// own specificity: the rule cascades with that of the most specific member
/// that matches, never with a member's that names no pseudo-element or
/// another one. None when no member ends in it. The list was taken whole,
/// so only its last member could carry the pseudo: `*, :before, :after {
/// box-sizing: inherit }` never reached a `::before`, and `a::before,
/// b::after` styled one of two.
pub(crate) fn pseudo_list_base(
    selector: &str,
    pseudo: &str,
    single_colon: &str,
) -> Option<(String, bool, PseudoMemberSpecificity)> {
    if !selector.contains(single_colon) {
        return None;
    }
    let mut bases: Vec<&str> = Vec::new();
    let mut specs: PseudoMemberSpecificity = Vec::new();
    let mut bare = false;
    for member in SelectorMatcher::split_top_level_commas(selector) {
        let member = member.trim();
        if !member.ends_with(single_colon) {
            continue;
        }
        let base = pseudo_base_selector(member, pseudo, single_colon);
        bare |= base.is_empty() || base == "*";
        specs.push((bases.len(), SelectorMatcher.selector_specificity(member)));
        bases.push(if base.is_empty() { "*" } else { base });
    }
    specs.sort_by(|a, b| b.1.cmp(&a.1));
    (!bases.is_empty()).then(|| (bases.join(", "), bare, specs))
}

impl RuleIndex {
    pub(crate) fn empty(source: (usize, usize, usize)) -> Self {
        RuleIndex {
            source,
            rules: Vec::new(),
            keys: Vec::new(),
            pseudo_keys: Vec::new(),
            pseudo_prepared: Vec::new(),
            pseudo_member_specificity: Vec::new(),
            specificity: Vec::new(),
            member_specificity: Vec::new(),
            prepared: Vec::new(),
            reads: SelectorReads::default(),
            main: RuleBuckets::default(),
            before: RuleBuckets::default(),
            after: RuleBuckets::default(),
        }
    }

    /// Add `part`, the index of one sheet alone, as sheet `s`: its rules
    /// numbered after those already here, what they read merged as
    /// `index_sheet` would have filed it.
    pub(crate) fn append(&mut self, s: u32, part: &RuleIndex) {
        let base = self.rules.len() as u32;
        self.rules.extend(part.rules.iter().map(|&(_, r)| (s, r)));
        self.keys.extend(part.keys.iter().cloned());
        self.pseudo_keys.extend(part.pseudo_keys.iter().cloned());
        self.pseudo_prepared.extend(part.pseudo_prepared.iter().cloned());
        self.pseudo_member_specificity.extend(part.pseudo_member_specificity.iter().cloned());
        self.specificity.extend_from_slice(&part.specificity);
        self.member_specificity.extend(part.member_specificity.iter().cloned());
        self.prepared.extend(part.prepared.iter().cloned());
        self.reads.append(&part.reads);
        self.main.append(&part.main, base);
        self.before.append(&part.before, base);
        self.after.append(&part.after, base);
    }

    pub(crate) fn source_of(stylesheets: &[Stylesheet]) -> (usize, usize, usize) {
        (
            stylesheets.as_ptr() as usize,
            stylesheets.len(),
            stylesheets.iter().map(|s| s.rules.len()).sum(),
        )
    }

    /// Candidate global rule indices for an element, ascending, no repeats.
    pub(crate) fn candidates(&self, tag_name: &str, attributes: &rustkit_dom::AttrMap) -> Vec<u32> {
        self.main.candidates(tag_name, attributes)
    }

    pub(crate) fn rule<'a>(&self, stylesheets: &'a [Stylesheet], g: u32) -> &'a Rule {
        let (s, r) = self.rules[g as usize];
        &stylesheets[s as usize].rules[r as usize]
    }
}

/// An installed index and the identity (`RuleIndex::source_of`) of the
/// stylesheet slice it is installed for.
pub(crate) type InstalledRuleIndex = ((usize, usize, usize), Rc<RuleIndex>);

thread_local! {
    /// The index for the layout build in progress on this thread; set and
    /// cleared by `RuleIndexScope`.
    pub(crate) static RULE_INDEX: std::cell::RefCell<Option<InstalledRuleIndex>> =
        const { std::cell::RefCell::new(None) };
    /// The last index `shared_rule_index` built on this thread.
    pub(crate) static LAST_RULE_INDEX: std::cell::RefCell<Option<LastRuleIndex>> =
        const { std::cell::RefCell::new(None) };
    /// The per-sheet indexes `rule_index_from_parts` merges.
    pub(crate) static RULE_INDEX_PARTS: std::cell::RefCell<RuleIndexParts> =
        std::cell::RefCell::new(RuleIndexParts::default());
    /// The `<style>` sheet cache of builds that have no view.
    pub(crate) static ADHOC_SHEET_CACHE: std::cell::RefCell<SheetCache> =
        std::cell::RefCell::new(SheetCache::default());
    /// What the builds on this thread did with their sheets, summed.
    pub(crate) static SHEET_EXTRACT_TOTALS: Cell<SheetExtract> = const {
        Cell::new(SheetExtract { builds: 0, parsed: 0, reused: 0, prepared_built: 0, prepared_reused: 0, extract_us: 0 })
    };
}

/// What layout builds did with their sheets (the "Extracted stylesheets"
/// line), summed over builds: how many sheets each parsed and how many it
/// took as already parsed, and whether its prepared set (the copies kept
/// for the viewport, ranked by `@layer`, and the custom properties) was
/// built or taken from the view's cache.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SheetExtract {
    pub builds: usize,
    pub parsed: usize,
    pub reused: usize,
    pub prepared_built: usize,
    pub prepared_reused: usize,
    /// Time from the start of the sheet extraction to the start of the
    /// element walk, microseconds.
    pub extract_us: u64,
}

impl SheetExtract {
    /// The totals since `earlier`.
    #[cfg(test)]
    pub(crate) fn since(self, earlier: SheetExtract) -> SheetExtract {
        SheetExtract {
            builds: self.builds - earlier.builds,
            parsed: self.parsed - earlier.parsed,
            reused: self.reused - earlier.reused,
            prepared_built: self.prepared_built - earlier.prepared_built,
            prepared_reused: self.prepared_reused - earlier.prepared_reused,
            extract_us: self.extract_us - earlier.extract_us,
        }
    }

    pub(crate) fn add(one: SheetExtract) {
        SHEET_EXTRACT_TOTALS.with(|t| {
            let sum = t.get();
            t.set(SheetExtract {
                builds: sum.builds + one.builds,
                parsed: sum.parsed + one.parsed,
                reused: sum.reused + one.reused,
                prepared_built: sum.prepared_built + one.prepared_built,
                prepared_reused: sum.prepared_reused + one.prepared_reused,
                extract_us: sum.extract_us + one.extract_us,
            })
        });
    }

    /// The totals of this thread's builds so far.
    pub(crate) fn totals() -> SheetExtract {
        SHEET_EXTRACT_TOTALS.with(Cell::get)
    }
}

/// The index `shared_rule_index` last built or reused, with the selectors
/// it was built from (one list per sheet, in order) and the identity of
/// the sheets it was last used for.
/// The index of one sheet alone (`index_sheet` as sheet 0), with the
/// selectors it was built from.
pub(crate) struct RuleIndexPart {
    pub(crate) selectors: Vec<String>,
    /// C2X-ROOT-CLASS-PAINT: each rule's [`rule_note`]. The index records which classes
    /// only paint rules name, so a declaration edit that keeps the selectors needs a new index.
    pub(crate) paint: Vec<u8>,
    pub(crate) index: RuleIndex,
}

/// C2X-ROOT-CLASS-PAINT: what `InvalidationIndex::note_rule` records of `rule`'s declarations:
/// 1 when they are paint properties only (`restyle_invalidation::PAINT_DECLARATIONS`), 2 when one
/// reads the `class` attribute (#1825 R2).
pub(crate) fn rule_note(rule: &rustkit_css::Rule) -> u8 {
    let paint = rule
        .declarations
        .iter()
        .all(|d| restyle_invalidation::PAINT_DECLARATIONS.iter().any(|p| d.property.trim().eq_ignore_ascii_case(p)));
    let reads_class = rule
        .declarations
        .iter()
        .any(|d| restyle_invalidation::reads_class_attribute(declaration_text(&d.value)));
    u8::from(paint) | (u8::from(reads_class) << 1)
}

/// A declaration's value as written (`""` for a bare `inherit` or `initial`).
pub(crate) fn declaration_text(value: &rustkit_css::PropertyValue) -> &str {
    match value {
        rustkit_css::PropertyValue::Specified(text) => text,
        _ => "",
    }
}

/// The rules of `sheet` as an index records them: each selector, and whether the rule paints only.
pub(crate) fn same_rules(selectors: &[String], paint: &[u8], sheet: &Stylesheet) -> bool {
    selectors.len() == sheet.rules.len()
        && paint.len() == sheet.rules.len()
        && selectors
            .iter()
            .zip(paint)
            .zip(&sheet.rules)
            .all(|((s, p), rule)| *s == rule.selector && *p == rule_note(rule))
}

impl RuleIndexPart {
    /// Where [`RuleIndexParts`] files `sheet`'s part: a hash of its
    /// selectors, in order.
    pub(crate) fn key(sheet: &Stylesheet) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        sheet.rules.len().hash(&mut h);
        for rule in &sheet.rules {
            rule.selector.hash(&mut h);
        }
        h.finish()
    }

    pub(crate) fn indexes(&self, sheet: &Stylesheet) -> bool {
        same_rules(&self.selectors, &self.paint, sheet)
    }
}

/// The per-sheet indexes of this thread's recent builds, by
/// [`RuleIndexPart::key`]. Bounded by the rules they hold: past
/// [`RuleIndexParts::MAX_RULES`], a build drops every part it did not use.
#[derive(Default)]
pub(crate) struct RuleIndexParts {
    /// Each part with the build that last used it.
    pub(crate) entries: HashMap<u64, Vec<(Rc<RuleIndexPart>, u64)>>,
    pub(crate) rules: usize,
    pub(crate) build: u64,
}

impl RuleIndexParts {
    /// About three times the rules of the largest board site's sheets
    /// (YouTube's ~19k).
    pub(crate) const MAX_RULES: usize = 60_000;

    pub(crate) fn get(&mut self, key: u64, sheet: &Stylesheet) -> Option<Rc<RuleIndexPart>> {
        let build = self.build;
        let (part, used) = self.entries.get_mut(&key)?.iter_mut().find(|(part, _)| part.indexes(sheet))?;
        *used = build;
        Some(part.clone())
    }

    pub(crate) fn insert(&mut self, key: u64, part: Rc<RuleIndexPart>) {
        self.rules += part.selectors.len();
        self.entries.entry(key).or_default().push((part, self.build));
    }

    pub(crate) fn end_build(&mut self) {
        if self.rules > Self::MAX_RULES {
            let build = self.build;
            self.entries.retain(|_, parts| {
                parts.retain(|(_, used)| *used == build);
                !parts.is_empty()
            });
            self.rules = self.entries.values().flatten().map(|(part, _)| part.selectors.len()).sum();
        }
        self.build += 1;
    }
}

pub(crate) struct LastRuleIndex {
    pub(crate) selectors: Vec<Vec<String>>,
    /// Each rule's [`rule_note`], per sheet (C2X-ROOT-CLASS-PAINT).
    pub(crate) paint: Vec<Vec<u8>>,
    pub(crate) fingerprint: Option<SheetsFingerprint>,
    pub(crate) index: Rc<RuleIndex>,
}

/// What a layout build's sheet list is made of, by identity: the `<style>`
/// sheets as the sheet cache holds them, the view's external list, the
/// adopted sheets' text, and the viewport that decides which `@media`
/// rules stay. The build's sheets
/// are a pure function of these (copies, filtered by the viewport), so two
/// equal fingerprints mean the same selectors in the same places.
///
/// Holding the `Rc`s is what makes a pointer compare sound: an address
/// cannot be reused for other sheets while this keeps the old ones alive,
/// and nothing can change a shared sheet in place (`Rc::make_mut` copies).
#[derive(Clone)]
pub(crate) struct SheetsFingerprint {
    pub(crate) viewport: Option<(f32, f32)>,
    pub(crate) inline: Vec<Rc<Stylesheet>>,
    /// `None` when the build has no external sheets.
    pub(crate) external: Option<Rc<Vec<Stylesheet>>>,
    /// The text of each adopted sheet (`document.adoptedStyleSheets`),
    /// which the build parses after the others.
    pub(crate) adopted: Vec<String>,
    /// Where each `<style>` and `<link>` sheet went and under which `media`
    /// list (`sheet_document_order`): a link moved past a `<style>`, or
    /// its `media` changed, changes the cascade with the same sheets.
    pub(crate) order: Vec<(SheetRef, String)>,
}

/// CNN-REPLAY-30S: add the attribute names `value`'s `attr()` functions read to `names`, or make it
/// `None` when a name cannot be told.
pub(crate) fn note_attr_function_reads(value: &str, names: &mut Option<Vec<String>>) {
    let lower = value.to_ascii_lowercase();
    let mut rest = lower.as_str();
    while let Some(at) = rest.find("attr(") {
        // Not the tail of another function's name (`xattr(`).
        let before = rest[..at].chars().last();
        rest = &rest[at + 5..];
        if before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            continue;
        }
        let name: String = rest
            .trim_start()
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '|' | ':'))
            .collect();
        let name = name.rsplit('|').next().unwrap_or("").to_string();
        let Some(list) = names.as_mut() else { return };
        if name.is_empty() {
            *names = None;
            return;
        }
        if !list.contains(&name) {
            list.push(name);
        }
    }
}

/// A build's sheets as the cascade reads them, kept on the view
/// (`ViewLayout::prepared_sheets`) for the next build made `from` the same
/// sheets: copies of the `<style>`, `<link>` and adopted sheets with the
/// `@media` rules the viewport rejects dropped and the `@layer`s ranked,
/// the custom properties declared on the root, and whether any rule is an
/// `@container` one. Immutable once made; a build that changes a sheet
/// makes a new one.
#[derive(Clone)]
pub(crate) struct PreparedSheets {
    /// `None`: made by a build that could not vouch for its sheets (not
    /// kept).
    pub(crate) from: Option<SheetsFingerprint>,
    pub(crate) sheets: Rc<Vec<Stylesheet>>,
    pub(crate) css_vars: Rc<HashMap<String, String>>,
    pub(crate) any_container_rule: bool,
    /// CQ-UNITS: some declaration holds a container query length unit.
    pub(crate) any_cq_unit: bool,
    /// CNN-REPLAY-30S: the attribute names `attr()` reads in the sheets' values (lowercased);
    /// `None` when one cannot be told (`attr(var(--n))`).
    pub(crate) attr_reads: Rc<Option<Vec<String>>>,
    pub(crate) container_first_letter: bool,
    /// The registered custom properties of these sheets (TRANS-F).
    pub(crate) registry: Option<Arc<rustkit_css::PropertyRegistry>>,
}

impl SheetsFingerprint {
    pub(crate) fn same_as(&self, other: &SheetsFingerprint) -> bool {
        self.viewport == other.viewport
            && self.inline.len() == other.inline.len()
            && self.inline.iter().zip(&other.inline).all(|(a, b)| Rc::ptr_eq(a, b))
            && match (&self.external, &other.external) {
                (None, None) => true,
                (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                _ => false,
            }
            && self.adopted == other.adopted
            && self.order == other.order
    }
}

/// Parsed `<style>` sheets by their text, so a relayout over the same
/// document (a script's style write, a timer, an image arriving) does not
/// parse every sheet again. Entries are immutable once cached. Bounded:
/// past `MAX_ENTRIES` sheets or `MAX_BYTES` of text, a lookup pass drops
/// every entry it did not use.
#[derive(Default)]
pub(crate) struct SheetCache {
    /// Text -> parsed sheet (`None`: the text does not parse), and the
    /// lookup pass that last used it.
    pub(crate) entries: HashMap<String, (Option<Rc<Stylesheet>>, u64)>,
    /// The lookup pass in progress.
    pub(crate) pass: u64,
    /// Text bytes held.
    pub(crate) bytes: usize,
    /// Lookups answered from the cache and parsed, for tests.
    pub(crate) hits: usize,
    pub(crate) misses: usize,
    /// `misses` as the last build's `take_parsed` saw it.
    pub(crate) reported: usize,
}

impl SheetCache {
    pub(crate) const MAX_ENTRIES: usize = 256;
    pub(crate) const MAX_BYTES: usize = 32 << 20;

    pub(crate) fn get_or_parse(&mut self, text: String) -> Option<Rc<Stylesheet>> {
        let pass = self.pass;
        if let Some((sheet, used)) = self.entries.get_mut(text.as_str()) {
            *used = pass;
            self.hits += 1;
            return sheet.clone();
        }
        self.misses += 1;
        let sheet = parse_style_sheet(&text).map(Rc::new);
        self.bytes += text.len();
        self.entries.insert(text, (sheet.clone(), pass));
        sheet
    }

    /// Ends one document's lookups: enforce the bound, start a new pass.
    pub(crate) fn end_lookup(&mut self) {
        if self.entries.len() > Self::MAX_ENTRIES || self.bytes > Self::MAX_BYTES {
            let pass = self.pass;
            self.entries.retain(|_, (_, used)| *used == pass);
            self.bytes = self.entries.keys().map(String::len).sum();
        }
        self.pass += 1;
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }

    /// The sheets parsed since the last call: by this build, or for it by
    /// the steps of its relayout that ran first (the svg paint styles).
    pub(crate) fn take_parsed(&mut self) -> usize {
        let parsed = self.misses - self.reported;
        self.reported = self.misses;
        parsed
    }
}

/// `Stylesheet::parse` for a `<style>` element's text, logged as before.
pub(crate) fn parse_style_sheet(css_text: &str) -> Option<Stylesheet> {
    match Stylesheet::parse(css_text) {
        Ok(stylesheet) => {
            debug!(rules = stylesheet.rules.len(), "Parsed stylesheet");
            Some(stylesheet)
        }
        Err(e) => {
            warn!(?e, "Failed to parse stylesheet");
            None
        }
    }
}

/// Sheet caching is always on in production; tests can override it per thread
/// via `SHEET_CACHE_TEST_MODE` for cache-on/off equivalence checks.
pub(crate) fn sheet_cache_enabled() -> bool {
    #[cfg(test)]
    if let Some(on) = SHEET_CACHE_TEST_MODE.with(|m| m.get()) {
        return on;
    }
    true
}

#[cfg(test)]
thread_local! {
    /// Overrides sheet caching for the builds of one test.
    pub(crate) static SHEET_CACHE_TEST_MODE: Cell<Option<bool>> = const { Cell::new(None) };
    /// How `shared_rule_index` answered on this thread: by fingerprint, by
    /// comparing selectors, by building.
    pub(crate) static RULE_INDEX_REUSE: Cell<[usize; 3]> = const { Cell::new([0; 3]) };
}

pub(crate) fn rule_index_reuse_count(_how: usize) {
    #[cfg(test)]
    RULE_INDEX_REUSE.with(|c| {
        let mut counts = c.get();
        counts[_how] += 1;
        c.set(counts);
    });
}

#[cfg(test)]
thread_local! {
    /// The sheets the rule index builds on this thread took from the
    /// per-sheet cache, and the sheets they indexed.
    pub(crate) static RULE_INDEX_SHEETS: Cell<[usize; 2]> = const { Cell::new([0; 2]) };
}

pub(crate) fn rule_index_sheets_count(_reused: usize, _indexed: usize) {
    #[cfg(test)]
    RULE_INDEX_SHEETS.with(|c| {
        let [reused, indexed] = c.get();
        c.set([reused + _reused, indexed + _indexed]);
    });
}

/// [`RULE_INDEX_SHEETS`] so far on this thread: (taken from the cache, indexed).
#[cfg(test)]
pub(crate) fn rule_index_sheets_for_test() -> [usize; 2] {
    RULE_INDEX_SHEETS.with(|c| c.get())
}

/// Installs a rule index for the duration of one layout build. Dropping it
/// (also on unwind) restores the previous one, so an index can never outlive
/// the stylesheet slice it describes.
pub(crate) struct RuleIndexScope(#[allow(dead_code)] TlsRefCellGuard<Option<InstalledRuleIndex>>);

impl RuleIndexScope {
    #[cfg(test)]
    pub(crate) fn install(index: RuleIndex) -> Self {
        Self::install_for(index.source, Rc::new(index))
    }

    /// Install `index` for the slice whose `source_of` is `source`. The index
    /// must have been built from the same selectors in the same sheets.
    pub(crate) fn install_for(source: (usize, usize, usize), index: Rc<RuleIndex>) -> Self {
        Self(TlsRefCellGuard::replace(&RULE_INDEX, Some((source, index))))
    }
}

/// The installed index, if it was built from exactly this stylesheet slice.
pub(crate) fn active_rule_index(stylesheets: &[Stylesheet]) -> Option<Rc<RuleIndex>> {
    document_rule_index(stylesheets).or_else(|| tree_rule_index(stylesheets))
}

/// The index installed for the build's document sheets, if `stylesheets`
/// is that slice.
pub(crate) fn document_rule_index(stylesheets: &[Stylesheet]) -> Option<Rc<RuleIndex>> {
    RULE_INDEX.with(|c| {
        c.borrow()
            .as_ref()
            .filter(|(source, _)| *source == RuleIndex::source_of(stylesheets))
            .map(|(_, ix)| ix.clone())
    })
}

thread_local! {
    /// LAT22: the rule indexes of the shadow trees' sheets met by the build
    /// in progress, by the identity of each tree's sheet slice
    /// (`RuleIndex::source_of`). Until 2026-11-12 an element in a shadow
    /// tree was matched against every rule of its tree's sheets: a build of
    /// 300 hosts sharing 1500 rules took 595 ms, 11.5 ms with none.
    // HASHER-SWAP: addresses and counts, engine-made: Fx.
    pub(crate) static TREE_RULE_INDEXES: std::cell::RefCell<rustkit_layout::hashers::FxHashMap<(usize, usize, usize), TreeRuleIndexEntry>> =
        std::cell::RefCell::new(rustkit_layout::hashers::FxHashMap::default());
    /// Test switch: build without the shadow trees' indexes.
    pub(crate) static TREE_RULE_INDEX_OFF: Cell<bool> = const { Cell::new(false) };
    /// LAT22 probe: element cascades of the build in progress that had no
    /// rule index for their sheets (every rule visited).
    pub(crate) static UNINDEXED_CASCADES: Cell<u32> = const { Cell::new(0) };
}

pub(crate) fn tree_rule_index(stylesheets: &[Stylesheet]) -> Option<Rc<RuleIndex>> {
    TREE_RULE_INDEXES.with(|c| c.borrow().get(&RuleIndex::source_of(stylesheets)).map(|(_, index)| index.clone()))
}

#[cfg(test)]
pub(crate) fn set_tree_rule_index_off_for_test(off: bool) {
    TREE_RULE_INDEX_OFF.with(|c| c.set(off));
}

/// Alive for one build: the shadow trees' indexes it registers are dropped
/// with it (they name sheet slices the build's trees own), and an outer
/// build's come back.
/// The sheets an index was built from (kept alive so their address, the
/// key, names them until the build ends) and the index.
pub(crate) type TreeRuleIndexEntry = (Rc<Vec<Stylesheet>>, Rc<RuleIndex>);

pub(crate) struct TreeRuleIndexScope(
    #[allow(dead_code)]
    TlsRefCellGuard<rustkit_layout::hashers::FxHashMap<(usize, usize, usize), TreeRuleIndexEntry>>,
);

impl TreeRuleIndexScope {
    pub(crate) fn install() -> Self {
        UNINDEXED_CASCADES.with(|c| c.set(0));
        Self(TlsRefCellGuard::take_default(&TREE_RULE_INDEXES))
    }
}
