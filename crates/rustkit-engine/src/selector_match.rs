use super::*;

/// The selector matcher. It reads no `Engine` state (its caches are
/// thread-locals), so it is a zero-sized type: the cascade reaches it
/// through `Engine`'s `Deref`, and the DOM bindings hold a copy for
/// `querySelector`/`matches`/`closest` without borrowing the `Engine`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SelectorMatcher;

impl SelectorMatcher {
    /// Does the element `node` match `selector`, read from the live DOM?
    /// `None` when the selector list is invalid (script throws
    /// `SyntaxError`). This is the DOM bindings' `querySelector`/`matches`
    /// matcher: it builds the same ancestor, sibling and position context
    /// the cascade threads down, from the node's current place in the tree,
    /// so a script query and the style that paints agree on what matches.
    /// `checked` is the checkedness script holds for the controls that no
    /// longer follow their `checked` attribute, by raw NodeId.
    pub(crate) fn node_matches(
        &self,
        node: &Rc<Node>,
        selector: &str,
        checked: &HashMap<usize, bool>,
    ) -> Option<bool> {
        #[cfg(test)]
        QUERY_NODE_VISITS.with(|n| n.set(n.get() + 1));
        let selector = selector.trim();
        // A query asks this for every node of the tree with one selector, so
        // the selector is validated and prepared once, not once per node.
        let (valid, prepared) = Self::query_selector_prepared(selector);
        if selector.is_empty() || !valid {
            return None;
        }
        let NodeType::Element { tag_name, attributes, .. } = &node.node_type else {
            return Some(false);
        };
        // The name lowercased; borrowed when it is lowercase already (an HTML document's always
        // are), so a query does not copy every element's name (ALLOC-SOURCES).
        let tag: std::borrow::Cow<'_, str> =
            if tag_name.chars().all(|c| c.to_lowercase().eq(std::iter::once(c))) {
                std::borrow::Cow::Borrowed(tag_name.as_str())
            } else {
                #[cfg(test)]
                QUERY_TAG_COPIES.with(|n| n.set(n.get() + 1));
                std::borrow::Cow::Owned(tag_name.to_lowercase())
            };
        // `:checked` reads the attribute map; a control whose checkedness
        // has left its attribute is matched with the attribute as it would
        // be (the cascade does the same, `Engine::live_attributes`).
        let attr = checkedness_attribute(&tag);
        let mut live_own = query_live_attributes(node.id.raw(), attributes, attr, checked);
        // The element state of the scope (CH2.E19: the inline svg paint
        // pass), as the build marks it (`live_attributes`).
        let own_marks = walk_marks(node.id.raw());
        if !own_marks.is_empty() {
            let marked = live_own.get_or_insert_with(|| attributes.clone());
            for mark in own_marks {
                marked.insert(mark.to_string(), String::new());
            }
        }
        // `:indeterminate` and `:default` on the element itself, for a query whose selector names them.
        let _form_state = FormStateScope::enter(FORM_STATE_ON.with(|f| f.get()) || mentions_form_state(selector));
        let query_checked = |other: &Node, own: &rustkit_dom::AttrMap| {
            checked.get(&other.id.raw()).copied().unwrap_or_else(|| own.contains_key("checked"))
        };
        let scripted = checked.get(&(node.id.raw() | rustkit_bindings::INDETERMINATE_KEY_BIT)) == Some(&true);
        let (indeterminate, default) = form_state_marks(node, &tag, attributes, &query_checked, scripted);
        if indeterminate || default {
            let marked = live_own.get_or_insert_with(|| attributes.clone());
            if indeterminate {
                marked.insert(INDETERMINATE_MARK.to_string(), String::new());
            }
            if default {
                marked.insert(DEFAULT_MARK.to_string(), String::new());
            }
        }
        let attributes = live_own.as_ref().unwrap_or(attributes);
        let _relational = RelationalNodeScope::enter(Some(node.clone()));
        // A selector that reads neither the ancestors nor the siblings (`.a`,
        // `div`, `#id`, `[data-x]`, `div.a.b`, and lists of those) needs
        // neither: building them walked every ancestor and every sibling of
        // every node a query visited, which on a wide page made one
        // `querySelector('x-tag')` cost milliseconds.
        if prepared.is_context_free() {
            return Some(SelectorMatcher.selector_matches_prepared(
                &prepared,
                &tag,
                attributes,
                &[],
                &[],
                SiblingContext::SOLE.with_children(Engine::node_has_children(node)),
            ));
        }
        // QUERY-SCOPE: an element its own compound turns away (`div p` at a
        // <span>) needs no ancestor or sibling context to say so.
        if prepared.subject_rejects(self, &tag, attributes) {
            return Some(false);
        }
        #[cfg(test)]
        QUERY_CONTEXT_BUILDS.with(|n| n.set(n.get() + 1));
        // An ancestor's earlier siblings are read from the DOM, with this
        // checkedness (`dom_sibling_key`).
        let _walk_checked = WalkCheckedScope::enter((!checked.is_empty()).then(|| checked.clone()), None);

        // ancestors[0] is the parent, as in the cascade. Each carries its
        // attributes, as the cascade's do (`ancestor_entry_attributes`): an
        // ancestor without them leaves a compound's `[...]`, `:not()` and
        // `:is()` parts permissive, and `#tabs .tab[data-id="1"] .title`
        // matched every tab's title (CH2.E50). Only a compound with `[` or
        // `:` reads them; a selector without either does not pay the copy.
        // Within one script query the keys are shared (`QueryKeys`,
        // NODE-MATCHES-NO-COPY): a query built every ancestor's key again for
        // each descendant, and every earlier sibling's for each sibling.
        let carry = selector.contains(['[', ':']);
        let ancestors = QueryKeys::ancestors(node, carry, attr, checked);

        let has_children = Engine::node_has_children(node);
        // Placing the element among its siblings reads every child of its
        // parent, so a query that visits each of N siblings pays N^2 (Suits'
        // `#shape-k path` over a few thousand particles: seconds). Only a
        // sibling combinator and the `*-child` / `*-of-type` pseudo-classes
        // read the place; `:has()` and an escape are kept on the full path
        // rather than parsed here. An attribute value that happens to hold
        // one of these only costs the walk.
        let reads_siblings = selector.contains(['+', '~', '\\'])
            || selector.contains("child")
            || selector.contains("of-type")
            || selector.contains(":has");
        let mut siblings: Option<Rc<SiblingKeys>> = None;
        let sib = match node.parent() {
            None => SiblingContext::SOLE.with_children(has_children),
            Some(_) if !reads_siblings => SiblingContext::SOLE.with_children(has_children),
            Some(parent) => {
                let list = QueryKeys::siblings(&parent, attr, checked);
                let place = list.place(node, &tag, has_children);
                siblings = Some(list);
                place
            }
        };
        let siblings_before = siblings.as_ref().map_or(&[][..], |list| &list.keys[..sib.index.min(list.keys.len())]);
        let ancestors = ancestors.as_deref().unwrap_or(&[]);
        Some(self.selector_matches(selector, &tag, attributes, ancestors, siblings_before, sib))
    }

    /// Whether `selector` is a valid selector list, with its prepared form,
    /// for the one selector a query keeps asking about. The last answer is
    /// kept: a query visits every node with the same string.
    pub(crate) fn query_selector_prepared(selector: &str) -> (bool, Rc<PreparedSelector>) {
        thread_local! {
            static LAST: std::cell::RefCell<Option<(String, bool, Rc<PreparedSelector>)>> =
                const { std::cell::RefCell::new(None) };
        }
        if let Some(hit) = LAST.with(|l| {
            l.borrow()
                .as_ref()
                .filter(|(s, _, _)| s == selector)
                .map(|(_, valid, prepared)| (*valid, prepared.clone()))
        }) {
            return hit;
        }
        let valid = !selector.is_empty() && Self::selector_list_is_valid(selector);
        let prepared = SelectorMatcher.prepared_selector(selector);
        LAST.with(|l| *l.borrow_mut() = Some((selector.to_string(), valid, prepared.clone())));
        (valid, prepared)
    }

    pub(crate) fn selector_matches(
        &self,
        selector: &str,
        tag_name: &str,
        attributes: &rustkit_dom::AttrMap,
        ancestors: &[Ancestor],
        siblings_before: &[SiblingKey],
        sib: SiblingContext,
    ) -> bool {
        let prepared = SelectorMatcher.prepared_selector(selector.trim());
        SelectorMatcher.selector_matches_prepared(
            &prepared,
            tag_name,
            attributes,
            ancestors,
            siblings_before,
            sib,
        )
    }

    /// `selector_matches` for an already-prepared selector (the rule index
    /// keeps one per rule).
    pub(crate) fn selector_matches_prepared(
        &self,
        prepared: &PreparedSelector,
        tag_name: &str,
        attributes: &rustkit_dom::AttrMap,
        ancestors: &[Ancestor],
        siblings_before: &[SiblingKey],
        sib: SiblingContext,
    ) -> bool {
        #[cfg(test)]
        FULL_SELECTOR_MATCHES.with(|n| n.set(n.get() + 1));
        let (tokens, compounds) = match prepared {
            PreparedSelector::Never => return false,
            PreparedSelector::List(members) => {
                return members.iter().any(|m| {
                    self.selector_matches_prepared(
                        m,
                        tag_name,
                        attributes,
                        ancestors,
                        siblings_before,
                        sib,
                    )
                });
            }
            PreparedSelector::Complex { tokens, compounds, subject, ancestor_keys } => {
                // A compound such as :is(.a *) has no required keys of its
                // own, but its members can query suffixes during the walk.
                if tokens.len() > 1 && !ancestor_filter_admits(ancestors, ancestor_keys) {
                    #[cfg(test)]
                    ANCESTOR_FILTER_REJECTS.with(|n| n.set(n.get() + 1));
                    return false;
                }
                if !subject.matches(self, tag_name, attributes, ancestors, siblings_before, sib) {
                    return false;
                }
                (tokens, compounds)
            }
        };

        // If there's only one token, we're done
        if tokens.len() == 1 {
            return true;
        }

        // Handle combinators by walking backwards through tokens
        // Track current position in ancestor chain
        let mut ancestor_idx = 0;
        // A compound with `:has()` is decided against the DOM element its
        // chain entry stands for, found from the subject's (still the one
        // in `RELATIONAL_NODE`: each scope below ends with its test).
        let subject_node = || RELATIONAL_NODE.with(|n| n.borrow().clone());
        let at_ancestor = |compound: &AncestorCompound, idx: usize, anc: &AncestorKey| {
            let _relational = compound.needs_node().then(|| {
                RelationalNodeScope::enter(subject_node().and_then(|n| chain_ancestor_node(&n, idx, anc)))
            });
            compound.matches_ancestor_in_chain(ancestors, idx)
        };
        let at_sibling = |compound: &AncestorCompound, idx: usize, prev: &SiblingKey| {
            let _relational = compound.needs_node_as_sibling().then(|| {
                RelationalNodeScope::enter(subject_node().and_then(|n| chain_sibling_node(&n, idx, prev)))
            });
            compound.matches_sibling_in_chain(prev, ancestors)
        };

        // Where `+` and `~` look. The walk stands at the subject until a
        // " " or ">" step moves it up to `ancestors[k]` (`level = Some(k)`);
        // from there they read THAT element's earlier siblings, from the DOM
        // (`up`: the element the next sibling step looks back from, the
        // ancestor itself at the first), not the subject's: eBay's
        // `.ctrl:checked + .icon .off` relates the icon span to its control.
        // A sibling step that matched the one at j leaves only those before
        // j to the next (`.t + .u + .v`; `sibling_end` at the subject).
        // Like the ancestor steps, a `~` takes the nearest match and does
        // not try a farther one. The DOM steps walk `previous_sibling`
        // lazily: `+` reads one element, `~` stops at its match and is
        // memoised (`nearest_earlier_sibling_matching`), so N siblings cost
        // O(N), not O(N^2) (#878 batch 13 hold).
        let mut level: Option<usize> = None;
        let mut up: Option<Rc<Node>> = None;
        let mut sibling_end = siblings_before.len();

        for i in (0..tokens.len() - 1).rev() {
            let combinator = &tokens[i].1;
            let compound = &compounds[i];

            match combinator.as_str() {
                " " => {
                    // Descendant combinator: some ancestor (from current position) must match
                    let mut found = false;
                    let mut found_idx = ancestor_idx;
                    for (idx, anc) in ancestors.iter().enumerate().skip(ancestor_idx) {
                        if at_ancestor(compound, idx, anc) {
                            found = true;
                            found_idx = idx + 1; // Next position after this ancestor
                            break;
                        }
                    }
                    if !found {
                        return false;
                    }
                    ancestor_idx = found_idx;
                    level = Some(found_idx - 1);
                    up = None;
                }
                ">" => {
                    // Child combinator: immediate parent (at current position) must match
                    if let Some(parent) = ancestors.get(ancestor_idx) {
                        if !at_ancestor(compound, ancestor_idx, parent) {
                            return false;
                        }
                        level = Some(ancestor_idx);
                        up = None;
                        ancestor_idx += 1; // Move to next ancestor
                    } else {
                        return false;
                    }
                }
                "+" | "~" => {
                    if let Some(k) = level {
                        let from = match up.take() {
                            Some(at) => at,
                            None => match subject_node().and_then(|n| chain_ancestor_node(&n, k, &ancestors[k])) {
                                Some(a) => a,
                                None => return false,
                            },
                        };
                        let above = &ancestors[k + 1..];
                        let test = |node: &Rc<Node>| {
                            let Some(key) = dom_sibling_key(node) else {
                                return false;
                            };
                            let _relational = compound
                                .needs_node_as_sibling()
                                .then(|| RelationalNodeScope::enter(Some(node.clone())));
                            compound.matches_sibling_in_chain(&key, above)
                        };
                        let matched = match combinator.as_str() {
                            "+" => previous_element_sibling(&from).filter(|p| test(p)),
                            _ => nearest_earlier_sibling_matching(&from, compound, &test),
                        };
                        match matched {
                            Some(at) => up = Some(at),
                            None => return false,
                        }
                        continue;
                    }
                    let test = |j: usize| at_sibling(compound, j, &siblings_before[j]);
                    let matched = match combinator.as_str() {
                        // Adjacent: the sibling right before must match.
                        "+" => sibling_end.checked_sub(1).filter(|&j| test(j)),
                        // General: some earlier sibling must.
                        _ => (0..sibling_end).rev().find(|&j| test(j)),
                    };
                    match matched {
                        Some(j) => sibling_end = j,
                        None => return false,
                    }
                }
                _ => {
                    // Unknown combinator, skip
                }
            }
        }

        true
    }

    /// Everything `selector_matches` derives from the selector string alone,
    /// computed once per string. The cascade asks about the same few thousand
    /// selectors for every element; re-validating, re-splitting and
    /// re-tokenizing each one per call (and re-parsing each compound once per
    /// ancestor walked) is what kept github's cascade at 11 s after the rule
    /// index (#256, #257).
    pub(crate) fn prepared_selector(&self, selector: &str) -> Rc<PreparedSelector> {
        thread_local! {
            // HASHER-SWAP: keyed by a page's selector text, so seeded.
            static PREPARED: std::cell::RefCell<rustkit_layout::hashers::SeededMap<String, Rc<PreparedSelector>>> =
                std::cell::RefCell::new(rustkit_layout::hashers::SeededMap::default());
        }

        let prepare = || {
            // Selectors 4 §3.9: a selector list containing an invalid selector is
            // invalid as a whole and the rule is dropped — `.a:frobnicate, .b {}`
            // styles NOTHING, not `.b`. An unknown pseudo-class used to fall to
            // the matcher's `_ => true` arm and match every element instead.
            if !SelectorMatcher::selector_list_is_valid(selector) {
                return PreparedSelector::Never;
            }

            // Handle multiple selectors (comma-separated at the top level —
            // `:is(a, b)` is one member).
            if selector.contains(',') {
                let members = SelectorMatcher::split_top_level_commas(selector);
                if members.len() != 1 || members[0] != selector {
                    // Prepare the members here, once. Matching them by string
                    // re-hashed each member into this cache per candidate
                    // element (~15% of github's cascade). No cache borrow is
                    // held while `prepare` runs, so the recursion is safe.
                    return PreparedSelector::List(
                        members
                            .into_iter()
                            .map(|m| self.prepared_selector(m.trim()))
                            .collect(),
                    );
                }
            }

            // A pseudo-ELEMENT selector styles a generated box, never its host:
            // `.card::before { position:absolute }` must not absolutize `.card`.
            // Before this guard, pseudo rules bled onto host elements — harmless
            // while box.position was never honored, catastrophic the day it was
            // (about.html: every card/feature/quote left normal flow at once).
            // Pseudo boxes get these rules through create_pseudo_element's own
            // suffix-matching path; the normal cascade must skip them entirely.
            if selector.contains("::")
                || selector.ends_with(":before")
                || selector.ends_with(":after")
                || selector.contains(":before ")
                || selector.contains(":after ")
            {
                return PreparedSelector::Never;
            }

            // Tokenize selector into parts and combinators
            let tokens = SelectorMatcher.tokenize_selector(selector);
            // The last token must be the subject, with no combinator after it.
            match tokens.last() {
                Some((_, combinator)) if combinator.is_empty() => {}
                _ => return PreparedSelector::Never,
            }
            let compounds: Vec<AncestorCompound> = tokens
                .iter()
                .map(|(part, _)| AncestorCompound::parse(part))
                .collect();
            let subject = SubjectCompound::parse(self, &tokens[tokens.len() - 1].0);
            let mut ancestor_keys = Vec::new();
            for ((_, combinator), compound) in tokens.iter().zip(&compounds) {
                if combinator == " " || combinator == ">" {
                    ancestor_compound_keys(compound, &mut ancestor_keys);
                }
            }
            ancestor_keys.sort_unstable();
            ancestor_keys.dedup();
            PreparedSelector::Complex { tokens, compounds, subject, ancestor_keys }
        };

        PREPARED.with(|cache| {
            if let Some(p) = cache.borrow().get(selector) {
                return p.clone();
            }
            let p = Rc::new(prepare());
            let mut cache = cache.borrow_mut();
            // Selectors are page-controlled; keep a runaway page from
            // growing this without bound.
            if cache.len() > 100_000 {
                cache.clear();
            }
            cache.insert(selector.to_string(), p.clone());
            p
        })
    }

    /// Tokenize a selector into (simple_selector, combinator) pairs.
    /// The combinator is the one that follows this selector part.
    pub(crate) fn tokenize_selector(&self, selector: &str) -> Vec<(String, String)> {
        #[cfg(test)]
        SELECTOR_TOKENIZATIONS.with(|n| n.set(n.get() + 1));
        let mut tokens = Vec::new();
        let mut current = String::new();
        let mut chars = selector.chars().peekable();
        let mut in_brackets = false;
        let mut in_quotes = false;
        let mut quote_char = ' ';
        // Functional pseudo-class arguments (`:is(a, b)`, `:not(.x > .y)`)
        // are part of the compound: whitespace and combinator characters
        // inside parentheses must not split the token.
        let mut paren_depth = 0usize;

        while let Some(c) = chars.next() {
            if in_quotes {
                current.push(c);
                if c == quote_char {
                    in_quotes = false;
                }
                continue;
            }

            if c == '"' || c == '\'' {
                in_quotes = true;
                quote_char = c;
                current.push(c);
                continue;
            }

            if c == '[' {
                in_brackets = true;
                current.push(c);
                continue;
            }

            if c == ']' {
                in_brackets = false;
                current.push(c);
                continue;
            }

            if in_brackets {
                current.push(c);
                continue;
            }

            if c == '(' {
                paren_depth += 1;
                current.push(c);
                continue;
            }

            if c == ')' {
                paren_depth = paren_depth.saturating_sub(1);
                current.push(c);
                continue;
            }

            if paren_depth > 0 {
                current.push(c);
                continue;
            }

            // Check for combinators
            if c == '>' || c == '+' || c == '~' {
                if !current.trim().is_empty() {
                    tokens.push((current.trim().to_string(), c.to_string()));
                    current = String::new();
                }
                continue;
            }

            if c.is_whitespace() {
                // Could be a descendant combinator or just whitespace around other combinators
                if !current.trim().is_empty() {
                    // Peek ahead to see if there's a combinator
                    while chars.peek().map(|c| c.is_whitespace()).unwrap_or(false) {
                        chars.next();
                    }

                    if let Some(&next) = chars.peek() {
                        if next == '>' || next == '+' || next == '~' {
                            // Don't push yet - the actual combinator character will be handled
                            // when we process it. Keep current intact for the combinator handler.
                        } else if next.is_alphanumeric()
                            || next == '.'
                            || next == '#'
                            || next == '['
                            || next == ':'
                            || next == '*'
                        {
                            // Descendant combinator (space between selectors)
                            tokens.push((current.trim().to_string(), " ".to_string()));
                            current = String::new();
                        }
                    }
                }
                continue;
            }

            current.push(c);
        }

        // Add the last token with empty combinator
        if !current.trim().is_empty() {
            tokens.push((current.trim().to_string(), String::new()));
        }

        tokens
    }

    /// Check if a simple selector matches an element with pseudo-class context.
    pub(crate) fn simple_selector_matches_with_pseudo(
        &self,
        selector: &str,
        tag_name: &str,
        attributes: &rustkit_dom::AttrMap,
        sib: SiblingContext,
    ) -> bool {
        // Universal selector
        if selector == "*" {
            return true;
        }

        // :root pseudo-class matches html element
        if selector == ":root" {
            return tag_name.eq_ignore_ascii_case("html");
        }

        // ID selector: #id (a longer compound like #id.class goes below)
        if let Some(id) = selector.strip_prefix('#').filter(|id| is_bare_id(id)) {
            if let Some(el_id) = attributes.get("id") {
                return *el_id == css_ident(id);
            }
            return false;
        }

        // Class selector: .class (can be chained: .a.b)
        if selector.starts_with('.') && !selector.contains(['#', '[', ':']) {
            if let Some(el_class) = attributes.get("class") {
                let el_classes: Vec<&str> = el_class.split_whitespace().collect();
                return selector[1..]
                    .split('.')
                    .filter(|s| !s.is_empty())
                    .all(|c| el_classes.contains(&&*css_ident(c)));
            }
            return false;
        }

        // Type selector (element name)
        // May have class, ID, attribute, or pseudo-class attached: div.class or div#id or div[attr] or div:first-child
        let mut remaining = selector;

        // Extract tag part
        let tag_end = remaining
            .find(['.', '#', ':', '['])
            .unwrap_or(remaining.len());
        let tag_part = &remaining[..tag_end];
        remaining = &remaining[tag_end..];

        // Check tag name (if specified). The universal selector with more
        // after it (`*:focus`, `*:hover`, `*.a`) names none: it matched no
        // element at all (CH2.E22, an R1 hold on #954).
        if !tag_part.is_empty() && tag_part != "*" && !tag_part.eq_ignore_ascii_case(tag_name) {
            return false;
        }

        // Check remaining parts (classes, IDs, attributes, pseudo-classes)
        while !remaining.is_empty() {
            if let Some(rest) = remaining.strip_prefix('.') {
                // Class
                let class_end = rest
                    .find(['.', '#', ':', '['])
                    .unwrap_or(rest.len());
                let class_name = css_ident(&rest[..class_end]);
                remaining = &rest[class_end..];

                if let Some(el_class) = attributes.get("class") {
                    if !el_class.split_whitespace().any(|c| c == class_name) {
                        return false;
                    }
                } else {
                    return false;
                }
            } else if let Some(rest) = remaining.strip_prefix('#') {
                // ID
                let id_end = rest
                    .find(['.', '#', ':', '['])
                    .unwrap_or(rest.len());
                let id_name = css_ident(&rest[..id_end]);
                remaining = &rest[id_end..];

                if attributes.get("id").map(|s| s.as_str()) != Some(&*id_name) {
                    return false;
                }
            } else if let Some(rest) = remaining.strip_prefix('[') {
                // Attribute selector with operators
                let bracket_end = SelectorMatcher::attr_bracket_end(rest);
                let attr_selector = &rest[..bracket_end];
                remaining = if bracket_end < rest.len() {
                    &rest[bracket_end + 1..]
                } else {
                    ""
                };

                if !SelectorMatcher.match_attribute_selector(attr_selector, attributes) {
                    return false;
                }
            } else if let Some(rest) = remaining.strip_prefix(':') {
                // Pseudo-class
                let (pseudo_name, pseudo_arg, consumed) = SelectorMatcher.parse_pseudo_class(rest);
                remaining = &rest[consumed..];

                if !SelectorMatcher.match_pseudo_class(
                    &pseudo_name,
                    pseudo_arg.as_deref(),
                    tag_name,
                    sib,
                    attributes,
                ) {
                    return false;
                }
            } else {
                // Unknown, skip
                break;
            }
        }

        true
    }

    /// Match an attribute selector with operators.
    pub(crate) fn match_attribute_selector(
        &self,
        attr_selector: &str,
        attributes: &rustkit_dom::AttrMap,
    ) -> bool {
        let attr_name = SelectorMatcher::attr_selector_name(attr_selector);
        match Self::attr_selector_test(attr_selector) {
            Some((op, attr_value)) => attributes
                .get(attr_name)
                .is_some_and(|el_attr| Self::attr_test_passes(op, &attr_value, el_attr)),
            // Just [attr] - check presence
            None => attributes.contains_key(attr_name),
        }
    }

    /// The operators, and the same with the `i` case flag (Selectors 4
    /// §6.3: `[a="v" i]` compares ASCII case-insensitively).
    pub(crate) const ATTR_OPERATORS: [&'static str; 6] = ["~=", "|=", "^=", "$=", "*=", "="];
    pub(crate) const ATTR_OPERATORS_I: [&'static str; 6] = ["~=i", "|=i", "^=i", "$=i", "*=i", "=i"];
    /// The operator of a test with a flag other than `i`. Chromium 143 takes
    /// no other (not even `s`): the selector is invalid, and this never passes.
    pub(crate) const ATTR_INVALID_FLAG: &'static str = "!";

    /// Where the operator of an `[...]` selector starts and which it is:
    /// the first `=` and the one character before it. A name holds no `=`,
    /// so an operator inside a quoted value (`[a="x~=y"]`) is not taken.
    pub(crate) fn attr_operator(attr_selector: &str) -> Option<(usize, usize)> {
        let eq = attr_selector.find('=')?;
        match attr_selector[..eq].chars().next_back() {
            Some('~' | '|' | '^' | '$' | '*') => Some((eq - 1, eq + 1)),
            _ => Some((eq, eq + 1)),
        }
    }

    /// The operator of an `[...]` selector and the value it compares with
    /// (trimmed, quotes removed); with an `i` flag after the value, the
    /// operator is its `ATTR_OPERATORS_I` form. None for a bare `[name]`.
    pub(crate) fn attr_selector_test(attr_selector: &str) -> Option<(&'static str, Cow<'_, str>)> {
        let (start, end) = Self::attr_operator(attr_selector)?;
        let at = Self::ATTR_OPERATORS.iter().position(|op| *op == &attr_selector[start..end])?;
        let rest = attr_selector[end..].trim();
        // The value's escapes resolve as a string token's or an ident's
        // (CSS Syntax §4.3.7): `CSS.escape("0.1.1")` is `\30 \.1\.1`, and
        // the Inspector's `[data-path="…"]` query matched nothing while
        // the raw text was compared. An escaped quote does not close the
        // string; an escape's trailing space does not end an ident.
        let (attr_value, flag): (Cow<'_, str>, &str) = match rest.chars().next() {
            Some(q @ ('"' | '\'')) => match Self::string_close(&rest[1..], q) {
                Some(close) => (
                    rustkit_css::css_string_value(&rest[1..1 + close]),
                    rest[2 + close..].trim(),
                ),
                // CSS Syntax: EOF closes a string.
                None => (rustkit_css::css_string_value(&rest[1..]), ""),
            },
            _ => {
                let token_end = Self::ident_end(rest);
                let token = rustkit_css::css_ident(&rest[..token_end]);
                let value = match token {
                    Cow::Borrowed(t) => rustkit_css::css_string_value(t),
                    Cow::Owned(t) => Cow::Owned(rustkit_css::css_string_value(&t).into_owned()),
                };
                (value, rest[token_end..].trim())
            }
        };
        let op = match flag {
            "" => Self::ATTR_OPERATORS[at],
            "i" | "I" => Self::ATTR_OPERATORS_I[at],
            _ => Self::ATTR_INVALID_FLAG,
        };
        Some((op, attr_value))
    }

    /// Byte offset of the quote that closes a string whose contents start
    /// `s` (the opening quote already consumed); an escaped quote is part
    /// of the string. None when EOF closes it.
    pub(crate) fn string_close(s: &str, quote: char) -> Option<usize> {
        let mut escaped = false;
        for (i, c) in s.char_indices() {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == quote {
                return Some(i);
            }
        }
        None
    }

    /// Byte length of the ident token at the start of `s`: up to the first
    /// unescaped whitespace, where a hex escape owns one whitespace after
    /// its digits (`\30 \.1` is one ident).
    pub(crate) fn ident_end(s: &str) -> usize {
        let mut chars = s.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            if c.is_whitespace() {
                return i;
            }
            if c != '\\' {
                continue;
            }
            let mut digits = 0;
            while digits < 6 && chars.peek().is_some_and(|(_, d)| d.is_ascii_hexdigit()) {
                chars.next();
                digits += 1;
            }
            if digits > 0 {
                if chars.peek().is_some_and(|(_, d)| d.is_whitespace()) {
                    chars.next();
                }
            } else {
                chars.next();
            }
        }
        s.len()
    }

    /// Byte offset of the `]` that ends an attribute selector whose
    /// contents start `s` (the `[` already consumed), skipping quoted
    /// strings and escaped characters; `s.len()` when EOF closes it.
    pub(crate) fn attr_bracket_end(s: &str) -> usize {
        let mut quote: Option<char> = None;
        let mut escaped = false;
        for (i, c) in s.char_indices() {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if let Some(q) = quote {
                if c == q {
                    quote = None;
                }
            } else if c == '"' || c == '\'' {
                quote = Some(c);
            } else if c == ']' {
                return i;
            }
        }
        s.len()
    }

    /// Whether an `[...]` selector's flag is one the engine takes.
    pub(crate) fn attr_selector_is_valid(attr_selector: &str) -> bool {
        Self::attr_selector_test(attr_selector).is_none_or(|(op, _)| op != Self::ATTR_INVALID_FLAG)
    }

    /// Whether the element's value `el_attr` passes `op` against `attr_value`.
    pub(crate) fn attr_test_passes(op: &str, attr_value: &str, el_attr: &str) -> bool {
        if let Some(op) = op.strip_suffix('i') {
            return Self::attr_test_passes(
                op,
                &attr_value.to_ascii_lowercase(),
                &el_attr.to_ascii_lowercase(),
            );
        }
        match op {
            "=" => el_attr == attr_value,
            "~=" => el_attr.split_whitespace().any(|w| w == attr_value),
            "|=" => {
                el_attr == attr_value
                    || el_attr
                        .strip_prefix(attr_value)
                        .is_some_and(|rest| rest.starts_with('-'))
            }
            "^=" => el_attr.starts_with(attr_value),
            "$=" => el_attr.ends_with(attr_value),
            "*=" => el_attr.contains(attr_value),
            _ => false,
        }
    }

    /// The attribute an `[...]` selector looks up. Every form, with or
    /// without an operator, fails on an element that lacks it, which is
    /// what lets the rule index file attribute-first rules under it.
    pub(crate) fn attr_selector_name(attr_selector: &str) -> &str {
        Self::attr_operator(attr_selector)
            .map_or(attr_selector, |(start, _)| &attr_selector[..start])
            .trim()
    }

    /// Parse a pseudo-class, returning (name, optional_arg, chars_consumed).
    pub(crate) fn parse_pseudo_class(&self, rest: &str) -> (String, Option<String>, usize) {
        // Handle :not(...) and :nth-child(...) with parentheses
        let name_end = rest
            .find(|c: char| !c.is_alphanumeric() && c != '-')
            .unwrap_or(rest.len());
        let name = rest[..name_end].to_string();

        if rest[name_end..].starts_with('(') {
            // Find matching closing paren
            let paren_start = name_end + 1;
            let mut depth = 1;
            // CSS Syntax §5.4.8: EOF closes an unclosed block. Without a
            // `)`, the argument runs to the end and all of `rest` is
            // consumed; `paren_end + 1` would point past it (`div:not(`).
            let mut close = None;
            // `i` must be a byte offset: it slices `rest` below.
            for (i, c) in rest[paren_start..].char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            close = Some(paren_start + i);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let (paren_end, consumed) = match close {
                Some(end) => (end, end + 1),
                None => (rest.len(), rest.len()),
            };
            let arg = rest[paren_start..paren_end].to_string();
            (name, Some(arg), consumed)
        } else {
            (name, None, name_end)
        }
    }

    /// Pseudo-classes that are false for every element of the first static
    /// frame: nothing is hovered, pressed, focused, or fragment-targeted,
    /// and no link has been visited. Shared by the subject matcher and the
    /// ancestor/sibling matcher so a compound like `.card:focus` fails in
    /// either position. `:hover` and `:active` are listed for the first
    /// frame only: both matchers decide them from [`HOVER_MARK`] and
    /// [`ACTIVE_MARK`] before they ask here.
    pub(crate) fn pseudo_class_is_static_false(name: &str) -> bool {
        matches!(
            name,
            "hover"
                | "focus"
                | "focus-within"
                | "focus-visible"
                | "active"
                | "visited"
                | "target"
                | "target-within"
        )
    }

    /// Pseudo-classes the matcher can decide. Anything else makes the
    /// selector invalid (see `selector_list_is_valid`).
    pub(crate) fn pseudo_class_is_supported(name: &str) -> bool {
        SelectorMatcher::pseudo_class_is_static_false(name)
            || matches!(
                name,
                "root"
                    | "scope"
                    | "first-child"
                    | "last-child"
                    | "only-child"
                    | "nth-child"
                    | "nth-last-child"
                    | "first-of-type"
                    | "last-of-type"
                    | "only-of-type"
                    | "nth-of-type"
                    | "nth-last-of-type"
                    | "empty"
                    | "not"
                    | "is"
                    | "where"
                    | "matches"
                    | "-webkit-any"
                    | "has"
                    | "link"
                    | "any-link"
                    | "disabled"
                    | "enabled"
                    | "checked"
                    | "indeterminate"
                    | "default"
                    | "required"
                    | "optional"
                    | "read-only"
                    | "read-write"
                    | "placeholder-shown"
                    | "valid"
                    | "invalid"
                    | "user-valid"
                    | "user-invalid"
                    | "in-range"
                    | "out-of-range"
                    | "autofill"
                    | "defined"
                    | "lang"
                    | "dir"
                    | "fullscreen"
                    | "modal"
                    | "popover-open"
                    | "picture-in-picture"
                    | "playing"
                    | "paused"
                    | "muted"
                    | "host"
                    | "host-context"
                    | "first-line"
                    | "first-letter"
            )
    }

    /// How deep functional pseudo-classes may nest (`:is(:is(:is(...`)
    /// before the list is invalid. This gate is iterative, but
    /// `SubjectCompound::parse`, `AncestorCompound::parse` and
    /// `selector_specificity` recurse once per level, so a selector no
    /// author writes must not take the stack down.
    pub(crate) const SELECTOR_NESTING_CAP: usize = 32;

    /// Selectors 4 §3.9 validity, restricted to what the matcher decides
    /// here: every pseudo-class in the list (outside `:is()`/`:where()`,
    /// which are forgiving) must be one the engine knows, and parentheses
    /// nest at most [`Self::SELECTOR_NESTING_CAP`] deep. Pseudo-elements
    /// (`::x`) and attribute/quoted content are skipped. Chrome drops a rule
    /// whose selector list carries an unknown pseudo-class, including a
    /// vendor-prefixed one from another engine (`:-moz-focusring`). Every
    /// selector the engine matches passes here first: a rule's through
    /// `prepared_selector` (invalid means `PreparedSelector::Never`, the
    /// rule is dropped) and a script's through `query_selector_prepared`
    /// (`querySelector`/`matches`/`closest` throw `SyntaxError`).
    pub(crate) fn selector_list_is_valid(selector: &str) -> bool {
        let chars: Vec<char> = selector.chars().collect();
        let mut i = 0;
        let mut in_brackets = false;
        let mut quote: Option<char> = None;
        // Depth inside a forgiving selector list (`:is(...)`/`:where(...)`),
        // where unknown names are ignored rather than fatal.
        let mut forgiving_depth = 0usize;
        let mut paren_depth: Vec<bool> = Vec::new(); // true = this paren is forgiving
        // Parallel to `paren_depth`: true = this paren is a `:has(`.
        let mut has_parens: Vec<bool> = Vec::new();
        let mut bracket_start = 0;
        while i < chars.len() {
            let c = chars[i];
            // An escaped character (`\"` in a string, `\]` in a value) has
            // no syntax of its own here.
            if c == '\\' {
                i += 2;
                continue;
            }
            if let Some(q) = quote {
                if c == q {
                    quote = None;
                }
                i += 1;
                continue;
            }
            match c {
                '"' | '\'' => quote = Some(c),
                '[' => {
                    in_brackets = true;
                    bracket_start = i + 1;
                }
                ']' => {
                    // `[a="v" s]`: Chromium 143 takes no case flag but `i`.
                    if in_brackets
                        && forgiving_depth == 0
                        && !Self::attr_selector_is_valid(
                            &chars[bracket_start..i].iter().collect::<String>(),
                        )
                    {
                        return false;
                    }
                    in_brackets = false;
                }
                '(' => {
                    paren_depth.push(false);
                    has_parens.push(false);
                    if paren_depth.len() > Self::SELECTOR_NESTING_CAP {
                        return false;
                    }
                }
                ')' => {
                    has_parens.pop();
                    if paren_depth.pop() == Some(true) {
                        forgiving_depth -= 1;
                    }
                }
                ':' if !in_brackets => {
                    if chars.get(i + 1) == Some(&':') {
                        // Pseudo-element: skip its name.
                        i += 2;
                        while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '-') {
                            i += 1;
                        }
                        continue;
                    }
                    let start = i + 1;
                    let mut end = start;
                    while end < chars.len() && (chars[end].is_alphanumeric() || chars[end] == '-')
                    {
                        end += 1;
                    }
                    let name: String = chars[start..end].iter().collect();
                    let functional = chars.get(end) == Some(&'(');
                    let name_l = name.to_ascii_lowercase();
                    // Legacy single-colon pseudo-elements are valid selectors
                    // (they style a generated box; the host guard above
                    // keeps them off the element itself).
                    let known = SelectorMatcher::pseudo_class_is_supported(&name_l)
                        || matches!(name_l.as_str(), "before" | "after");
                    if !known && forgiving_depth == 0 {
                        return false;
                    }
                    if functional {
                        let forgiving = matches!(
                            name_l.as_str(),
                            "is" | "where" | "matches" | "-webkit-any"
                        );
                        if forgiving {
                            forgiving_depth += 1;
                        }
                        // Selectors 4 §4.5: `:has()` takes a non-empty
                        // relative selector list and does not nest.
                        let has = name_l == "has";
                        if has && forgiving_depth == 0 {
                            let empty = chars[end + 1..].iter().find(|c| !c.is_whitespace()) == Some(&')');
                            if empty || has_parens.contains(&true) {
                                return false;
                            }
                        }
                        paren_depth.push(forgiving);
                        has_parens.push(has);
                        if paren_depth.len() > Self::SELECTOR_NESTING_CAP {
                            return false;
                        }
                        i = end + 1;
                        continue;
                    }
                    i = end;
                    continue;
                }
                _ => {}
            }
            i += 1;
        }
        true
    }

    /// Split a selector list on the commas that are not inside parentheses,
    /// brackets, or quotes — `:is(a, b), c` is two members, not three.
    pub(crate) fn split_top_level_commas(selector: &str) -> Vec<&str> {
        let mut out = Vec::new();
        let mut depth = 0i32;
        let mut in_brackets = false;
        let mut quote: Option<char> = None;
        let mut start = 0;
        let mut escaped = false;
        for (i, c) in selector.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if c == '\\' {
                escaped = true;
                continue;
            }
            if let Some(q) = quote {
                if c == q {
                    quote = None;
                }
                continue;
            }
            match c {
                '"' | '\'' => quote = Some(c),
                '[' => in_brackets = true,
                ']' => in_brackets = false,
                '(' => depth += 1,
                ')' => depth -= 1,
                ',' if depth == 0 && !in_brackets => {
                    let part = selector[start..i].trim();
                    if !part.is_empty() {
                        out.push(part);
                    }
                    start = i + 1;
                }
                _ => {}
            }
        }
        let part = selector[start..].trim();
        if !part.is_empty() {
            out.push(part);
        }
        out
    }

    /// `:is()`/`:where()`/`:not()` argument: a selector list evaluated
    /// against the subject, on the string path, which carries no ancestor
    /// chain or siblings. A member with a combinator is matched as a
    /// complex selector against an empty chain (the compiled path,
    /// `SubjectCompound`, has the real one: `ListMember::Complex`).
    pub(crate) fn any_compound_in_list_matches(
        &self,
        list: &str,
        tag_name: &str,
        attributes: &rustkit_dom::AttrMap,
        sib: SiblingContext,
    ) -> bool {
        SelectorMatcher::split_top_level_commas(list).into_iter().any(|member| {
            if SelectorMatcher::selector_has_combinator(member) {
                let prepared = SelectorMatcher.prepared_selector(member.trim());
                return SelectorMatcher.selector_matches_prepared(&prepared, tag_name, attributes, &[], &[], sib);
            }
            SelectorMatcher.simple_selector_matches_with_pseudo(member, tag_name, attributes, sib)
        })
    }

    /// True when a selector has a descendant/child/sibling combinator
    /// outside parentheses and brackets.
    pub(crate) fn selector_has_combinator(selector: &str) -> bool {
        let mut depth = 0i32;
        let mut in_brackets = false;
        for c in selector.trim().chars() {
            match c {
                '[' => in_brackets = true,
                ']' => in_brackets = false,
                '(' => depth += 1,
                ')' => depth -= 1,
                ' ' | '>' | '+' | '~' if depth == 0 && !in_brackets => return true,
                _ => {}
            }
        }
        false
    }

    pub(crate) fn is_form_control_tag(tag_name: &str) -> bool {
        matches!(tag_name, "input" | "textarea" | "select" | "button")
    }

    /// Match a pseudo-class. A state pseudo-class that reads another attribute here (or an ancestor's) must
    /// be added to `InvalidationIndex::state_reads` (restyle_invalidation.rs), which lists what each reads.
    pub(crate) fn match_pseudo_class(
        &self,
        name: &str,
        arg: Option<&str>,
        tag_name: &str,
        sib: SiblingContext,
        attributes: &rustkit_dom::AttrMap,
    ) -> bool {
        // DOM tag names are already lowercase; allocate only when not.
        let tag: std::borrow::Cow<str> = if tag_name.bytes().any(|b| b.is_ascii_uppercase()) {
            tag_name.to_ascii_lowercase().into()
        } else {
            tag_name.into()
        };
        let tag = tag.as_ref();
        let is_control = SelectorMatcher::is_form_control_tag(tag);
        let value_is_empty = attributes.get("value").is_none_or(|v| v.is_empty());
        match name {
            "first-child" => sib.index == 0,
            "last-child" => sib.index == sib.count.saturating_sub(1),
            "only-child" => sib.count == 1,
            "nth-child" => arg.is_some_and(|a| SelectorMatcher.match_nth(a, sib.index + 1)),
            "nth-last-child" => arg.is_some_and(|a| SelectorMatcher.match_nth(a, sib.count - sib.index)),
            // Typed variants (Selectors 4 §14.4): position among siblings
            // that share the element's tag. These used to fall to the
            // catch-all and match EVERY element — `h2:first-of-type` styled
            // every h2, `li:nth-of-type(2n)` every li.
            "first-of-type" => sib.type_index == 0,
            "last-of-type" => sib.type_index == sib.type_count.saturating_sub(1),
            "only-of-type" => sib.type_count == 1,
            "nth-of-type" => arg.is_some_and(|a| SelectorMatcher.match_nth(a, sib.type_index + 1)),
            "nth-last-of-type" => {
                arg.is_some_and(|a| SelectorMatcher.match_nth(a, sib.type_count - sib.type_index))
            }
            // :not() takes a selector list; none of the members may match.
            "not" => arg.is_none_or(|a| {
                !SelectorMatcher.any_compound_in_list_matches(a, tag_name, attributes, sib)
            }),
            // :is()/:where() select exactly their arguments. They used to
            // match everything, so `:where(ul, ol) { padding: 0 }` (every
            // modern reset) zeroed padding on every element.
            "is" | "where" | "matches" | "-webkit-any" => arg.is_some_and(|a| {
                SelectorMatcher.any_compound_in_list_matches(a, tag_name, attributes, sib)
            }),
            // Relational: searched from the element the compound is for
            // (`RELATIONAL_NODE`), in its subtree or among its later
            // siblings.
            "has" => arg.is_some_and(relational_has),
            // User-action and target pseudo-classes: nothing is hovered,
            // focused, or targeted in the first static frame. `focus-within`
            // and `focus-visible` used to fall to the catch-all below and
            // MATCH EVERYTHING, so `.wrapper:focus-within .icon { color }`
            // styled every icon as if its input were focused.
            // The build marks the element under the pointer and the elements
            // above it (`Engine::live_attributes`).
            "hover" => attributes.contains_key(HOVER_MARK),
            "active" => attributes.contains_key(ACTIVE_MARK),
            // The focused element and its ancestors, as the build marks
            // them (`live_attributes`, `WalkState::focus`; CH2.E19/E22).
            "focus" => attributes.contains_key(FOCUS_MARK),
            "focus-within" => attributes.contains_key(FOCUS_WITHIN_MARK),
            "focus-visible" => attributes.contains_key(FOCUS_VISIBLE_MARK),
            n if SelectorMatcher::pseudo_class_is_static_false(n) => false,
            // Link pseudo-classes: an <a>/<area> with an href.
            "link" | "any-link" => matches!(tag, "a" | "area") && attributes.contains_key("href"),
            // One definition with the sibling path (`ElementState`).
            "disabled" => {
                let s = ElementState::of(tag, attributes);
                s.control && s.disabled
            }
            "enabled" => {
                let s = ElementState::of(tag, attributes);
                s.control && !s.disabled
            }
            "checked" => ElementState::of(tag, attributes).checked,
            "indeterminate" => attributes.contains_key(INDETERMINATE_MARK),
            "default" => attributes.contains_key(DEFAULT_MARK),
            "autofill" | "user-valid" | "user-invalid" => false,
            "required" => is_control && attributes.contains_key("required"),
            "optional" => is_control && !attributes.contains_key("required"),
            "read-write" => {
                (matches!(tag, "input" | "textarea")
                    && !attributes.contains_key("readonly")
                    && !attributes.contains_key("disabled"))
                    || attributes
                        .get("contenteditable")
                        .is_some_and(|v| v.is_empty() || v.eq_ignore_ascii_case("true"))
            }
            "read-only" => !SelectorMatcher.match_pseudo_class("read-write", None, tag_name, sib, attributes),
            // A text control showing its placeholder: has one and no value.
            "placeholder-shown" => {
                attributes.get("placeholder").is_some_and(|p| !p.is_empty())
                    && ((tag == "input" && value_is_empty)
                        || (tag == "textarea" && !sib.has_children))
            }
            // Constraint validation on the static frame: the only constraint
            // the parser sees is `required` on an empty control.
            "invalid" => is_control && attributes.contains_key("required") && value_is_empty,
            "valid" => is_control && !(attributes.contains_key("required") && value_is_empty),
            "in-range" => {
                tag == "input" && (attributes.contains_key("min") || attributes.contains_key("max"))
            }
            "out-of-range" => false,
            // Selectors 4 §14.5: no children at all (whitespace text counts
            // as a child; comments do not).
            "empty" => !sib.has_children,
            // HTML §4.13 / Selectors 4 `:defined`: every element except one
            // with a valid custom element name whose name script has not
            // defined (`customElements.define`, recorded in the DOM). A page
            // whose definitions never run keeps `x:not(:defined)` rules in
            // force, as Chrome does, except in the cascade for the names a
            // load that lost a script settled (`shadow_tree::is_defined`).
            "defined" => {
                !rustkit_dom::is_valid_custom_element_name(tag) || shadow_tree::is_defined(tag)
            }
            "lang" => arg.is_some_and(|a| {
                let want = a
                    .trim()
                    .trim_matches('"')
                    .trim_matches('\'')
                    .to_ascii_lowercase();
                attributes.get("lang").is_some_and(|l| {
                    let l = l.to_ascii_lowercase();
                    l == want || l.starts_with(&format!("{want}-"))
                })
            }),
            "dir" => arg.is_some_and(|a| {
                let want = a.trim().to_ascii_lowercase();
                let own = attributes
                    .get("dir")
                    .map(|d| d.to_ascii_lowercase())
                    .unwrap_or_else(|| "ltr".to_string());
                own == want
            }),
            "fullscreen" | "modal" | "popover-open" | "picture-in-picture" | "playing"
            | "muted" | "host" | "host-context" => false,
            "paused" => matches!(tag, "audio" | "video"),
            // Legacy single-colon pseudo-elements style a generated box, not
            // the host (`p:first-line { color }` must not recolor the p).
            "first-line" | "first-letter" => false,
            "root" | "scope" => tag == "html",
            // Unknown pseudo-classes never reach here: the selector list is
            // rejected as invalid up front (Selectors 4 §3.9), which is what
            // Chrome does with the rule.
            _ => false,
        }
    }

    /// Match an nth-child expression like "2n+1", "odd", "even", or a number.
    pub(crate) fn match_nth(&self, expr: &str, n: usize) -> bool {
        let expr = expr.trim().to_lowercase();

        if expr == "odd" {
            return n % 2 == 1;
        }
        if expr == "even" {
            return n % 2 == 0;
        }

        // Try parsing as a simple number
        if let Ok(num) = expr.parse::<usize>() {
            return n == num;
        }

        // Parse An+B formula
        // Examples: 2n, 2n+1, -n+3, n+2
        let mut a = 0i32;
        let mut b = 0i32;

        if let Some(n_pos) = expr.find('n') {
            let a_part = &expr[..n_pos].trim();
            a = if a_part.is_empty() || *a_part == "+" {
                1
            } else if *a_part == "-" {
                -1
            } else {
                a_part.parse().unwrap_or(0)
            };

            let b_part = expr[n_pos + 1..].trim();
            if !b_part.is_empty() {
                b = b_part.replace('+', "").trim().parse().unwrap_or(0);
            }
        } else {
            // Just a number
            b = expr.parse().unwrap_or(0);
        }

        // Check if n matches An+B for some non-negative integer
        let n = n as i32;
        if a == 0 {
            return n == b;
        }

        // n = a*k + b for some k >= 0
        // k = (n - b) / a
        let diff = n - b;
        if a > 0 {
            diff >= 0 && diff % a == 0
        } else {
            diff <= 0 && diff % a == 0
        }
    }

    /// For a top-level selector list, each member's `(position, specificity)`,
    /// highest specificity first (ties keep source order). Positions index the
    /// members of `prepared_selector(selector)`'s `List`, which splits the same
    /// way. Empty for a single complex selector.
    pub(crate) fn list_member_specificity(&self, selector: &str) -> Vec<(usize, (usize, usize, usize))> {
        if !selector.contains(',') {
            return Vec::new();
        }
        let members = SelectorMatcher::split_top_level_commas(selector);
        if members.len() < 2 {
            return Vec::new();
        }
        let mut specs: Vec<_> = members
            .iter()
            .enumerate()
            .map(|(i, m)| (i, self.selector_specificity(m.trim())))
            .collect();
        specs.sort_by(|a, b| b.1.cmp(&a.1));
        specs
    }

    /// The specificity a matched rule cascades with, or `None` if it doesn't
    /// match. Selectors 4 §17: a selector list's specificity is that of the
    /// most specific member THAT MATCHES the element, not of the whole list.
    /// `a, a:hover { color: blue }` is (0,0,1) on a link that isn't hovered,
    /// so `.nav-link { color: gray }` beats it. `whole` is the list's (max)
    /// specificity, used for a single complex selector. Members are tried
    /// most specific first, so the first match is the answer.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn matched_specificity(
        &self,
        prepared: &PreparedSelector,
        member_specificity: &[(usize, (usize, usize, usize))],
        whole: (usize, usize, usize),
        tag_name: &str,
        attributes: &rustkit_dom::AttrMap,
        ancestors: &[Ancestor],
        siblings_before: &[SiblingKey],
        sib: SiblingContext,
    ) -> Option<(usize, usize, usize)> {
        if let PreparedSelector::List(members) = prepared {
            if members.len() == member_specificity.len() {
                return member_specificity.iter().find_map(|&(i, spec)| {
                    self.selector_matches_prepared(
                        &members[i],
                        tag_name,
                        attributes,
                        ancestors,
                        siblings_before,
                        sib,
                    )
                    .then_some(spec)
                });
            }
        }
        self.selector_matches_prepared(prepared, tag_name, attributes, ancestors, siblings_before, sib)
            .then_some(whole)
    }

    /// Calculate selector specificity for ordering.
    /// Returns (a, b, c) where:
    /// - a = number of ID selectors
    /// - b = number of class selectors, attribute selectors, and pseudo-classes
    /// - c = number of type selectors and pseudo-elements
    pub(crate) fn selector_specificity(&self, selector: &str) -> (usize, usize, usize) {
        self.selector_specificity_nested(selector, 0)
    }

    /// [`Self::selector_specificity`] `depth` functional pseudo-classes
    /// in. Past [`Self::SELECTOR_NESTING_CAP`] an argument scores nothing:
    /// such a list is invalid and its rule never matches, but the index
    /// scores every rule's selector, dropped or not, and this walk recurses
    /// once per level, so it must stop where the validity gate does.
    pub(crate) fn selector_specificity_nested(&self, selector: &str, depth: usize) -> (usize, usize, usize) {
        if depth > Self::SELECTOR_NESTING_CAP {
            return (0, 0, 0);
        }
        let mut ids = 0; // (a)
        let mut classes = 0; // (b)
        let mut tags = 0; // (c)

        // The end of the identifier starting at `i` (CSS Syntax §4.3.11),
        // escapes included: Tailwind's `.dark\:bg-black:is(.dark *)` is one
        // class then `:is()`, (0,2,0) in Chrome, not a class, a `:bg-black`
        // pseudo-class and `:is()`. An escape is `\` and either 1-6 hex
        // digits plus one optional whitespace, or any other character.
        fn skip_css_ident(chars: &[char], mut i: usize) -> usize {
            while i < chars.len() {
                let c = chars[i];
                if c == '\\' {
                    // `\` then a newline (or the end) is not an escape
                    // (§4.3.8): the identifier ends before the backslash.
                    if chars.get(i + 1).is_none_or(|&n| matches!(n, '\n' | '\r' | '\u{c}')) {
                        break;
                    }
                    i += 1;
                    if chars[i].is_ascii_hexdigit() {
                        let start = i;
                        while i < chars.len() && i - start < 6 && chars[i].is_ascii_hexdigit() {
                            i += 1;
                        }
                        if i < chars.len() && chars[i].is_whitespace() {
                            i += 1;
                        }
                    } else {
                        i += 1;
                    }
                } else if c.is_alphanumeric() || c == '-' || c == '_' || !c.is_ascii() {
                    i += 1;
                } else {
                    break;
                }
            }
            i
        }

        // A selector list takes the specificity of its most specific member.
        // Split on top-level commas only: `:is( a, b)` is one member, and a
        // plain `split(',')` cut it into `:is( a` and `b)`. Then the
        // whitespace split below severed `:is(` from its argument, and the
        // functional-pseudo-class branch sliced an inverted range and
        // panicked. Five of the top-80 live sites (nytimes, hbo, uber,
        // caranddriver, salesforce) put whitespace or newlines inside `:is()`.
        // Only a list of two or more members recurses: a lone `:is(a, b)`
        // splits to itself and would recurse without end.
        let members = SelectorMatcher::split_top_level_commas(selector);
        if members.len() > 1 {
            let mut max_spec = (0, 0, 0);
            for part in members {
                let spec = SelectorMatcher.selector_specificity_nested(part, depth);
                if spec > max_spec {
                    max_spec = spec;
                }
            }
            return max_spec;
        }

        // Walk the whole member. Whitespace and the combinators fall through
        // the `_` arm, and the functional pseudo-class arms consume their
        // parenthesised argument whole, whitespace included, so no
        // pre-splitting on whitespace is needed (or safe).
        {
            let chars: Vec<char> = selector.chars().collect();
            let mut i = 0;

            while i < chars.len() {
                match chars[i] {
                    '#' => {
                        // ID selector
                        ids += 1;
                        i = skip_css_ident(&chars, i + 1);
                    }
                    '.' => {
                        // Class selector
                        classes += 1;
                        i = skip_css_ident(&chars, i + 1);
                    }
                    '[' => {
                        // Attribute selector
                        classes += 1;
                        i += 1;
                        // Skip until ]
                        while i < chars.len() && chars[i] != ']' {
                            i += 1;
                        }
                        if i < chars.len() {
                            i += 1; // Skip ]
                        }
                    }
                    ':' => {
                        i += 1;
                        if i < chars.len() && chars[i] == ':' {
                            // Pseudo-element (::before, ::after, etc.)
                            tags += 1;
                            i += 1;
                            // Skip the pseudo-element name
                            while i < chars.len()
                                && (chars[i].is_alphanumeric()
                                    || chars[i] == '-'
                                    || chars[i] == '_')
                            {
                                i += 1;
                            }
                        } else {
                            // Pseudo-class
                            // Check for functional pseudo-classes
                            let start = i;
                            while i < chars.len()
                                && (chars[i].is_alphanumeric()
                                    || chars[i] == '-'
                                    || chars[i] == '_')
                            {
                                i += 1;
                            }
                            let name: String = chars[start..i].iter().collect();

                            if i < chars.len() && chars[i] == '(' {
                                // Functional pseudo-class
                                if name == "not" || name == "is" || name == "has" {
                                    // :not(), :is() and :has() - add specificity of argument
                                    i += 1; // Skip (
                                    let mut paren_depth = 1;
                                    let arg_start = i;
                                    while i < chars.len() && paren_depth > 0 {
                                        if chars[i] == '(' {
                                            paren_depth += 1;
                                        } else if chars[i] == ')' {
                                            paren_depth -= 1;
                                        }
                                        i += 1;
                                    }
                                    // An unclosed `:is(` ends the walk at
                                    // `i == arg_start`; the range must not
                                    // run backwards.
                                    let arg_end = i.saturating_sub(1).max(arg_start);
                                    let arg: String = chars[arg_start..arg_end].iter().collect();
                                    let (a, b, c) = SelectorMatcher.selector_specificity_nested(&arg, depth + 1);
                                    ids += a;
                                    classes += b;
                                    tags += c;
                                } else if name == "where" {
                                    // :where() has zero specificity
                                    i += 1; // Skip (
                                    let mut paren_depth = 1;
                                    while i < chars.len() && paren_depth > 0 {
                                        if chars[i] == '(' {
                                            paren_depth += 1;
                                        } else if chars[i] == ')' {
                                            paren_depth -= 1;
                                        }
                                        i += 1;
                                    }
                                } else {
                                    // Other functional pseudo-class (e.g., :nth-child(n))
                                    classes += 1;
                                    i += 1; // Skip (
                                    let mut paren_depth = 1;
                                    while i < chars.len() && paren_depth > 0 {
                                        if chars[i] == '(' {
                                            paren_depth += 1;
                                        } else if chars[i] == ')' {
                                            paren_depth -= 1;
                                        }
                                        i += 1;
                                    }
                                }
                            } else if matches!(
                                name.as_str(),
                                "before" | "after" | "first-line" | "first-letter"
                            ) {
                                // The CSS2 pseudo-elements in their one-colon
                                // spelling count as `::before` does: a bare
                                // `:before` reset was (0,1,0) and beat
                                // `p::before` (0,0,2).
                                tags += 1;
                            } else {
                                // Simple pseudo-class (:hover, :first-child, etc.)
                                classes += 1;
                            }
                        }
                    }
                    '*' => {
                        // Universal selector - no specificity
                        i += 1;
                    }
                    _ if chars[i].is_alphabetic() || chars[i] == '_' => {
                        // Type selector (element name)
                        tags += 1;
                        i = skip_css_ident(&chars, i + 1);
                    }
                    _ => {
                        i += 1;
                    }
                }
            }
        }

        (ids, classes, tags)
    }
}
