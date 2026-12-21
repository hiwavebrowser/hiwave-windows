use super::*;

/// A selector string as `Engine::selector_matches` uses it, prepared once
/// (see `Engine::prepared_selector`).
pub(crate) enum PreparedSelector {
    /// Invalid, a pseudo-element selector, or no subject: matches nothing.
    Never,
    /// A top-level selector list; matches if any member does.
    List(Vec<Rc<PreparedSelector>>),
    /// One complex selector: `(compound, following combinator)` tokens, the
    /// subject last, and each token's compound parsed for the ancestor and
    /// sibling walk (same index).
    Complex {
        tokens: Vec<(String, String)>,
        compounds: Vec<AncestorCompound>,
        subject: SubjectCompound,
        /// [`ancestor_key_hash`]es that some ancestor must carry: the tag,
        /// classes and id of every compound left of a descendant or child
        /// combinator. Checked against the element's [`AncestorFilter`]
        /// before the walk.
        ancestor_keys: Vec<u32>,
    },
}

impl PreparedSelector {
    /// Some member has a `+` or `~` combinator (reads earlier siblings).
    pub(crate) fn has_sibling_combinator(&self) -> bool {
        match self {
            PreparedSelector::Never => false,
            PreparedSelector::List(members) => members.iter().any(|m| m.has_sibling_combinator()),
            PreparedSelector::Complex { tokens, .. } => tokens.iter().any(|(_, c)| c == "+" || c == "~"),
        }
    }

    /// True when no member can match an element with this tag and these
    /// attributes, decided from each member's subject compound alone where
    /// that compound reads no context. False when unsure.
    pub(crate) fn subject_rejects(&self, engine: &SelectorMatcher, tag: &str, attributes: &rustkit_dom::AttrMap) -> bool {
        match self {
            PreparedSelector::Never => true,
            PreparedSelector::List(members) => members.iter().all(|m| m.subject_rejects(engine, tag, attributes)),
            PreparedSelector::Complex { subject, .. } => {
                subject.is_context_free()
                    && !subject.matches(engine, tag, attributes, &[], &[], SiblingContext::SOLE)
            }
        }
    }

    /// True when matching reads only the element's own tag, attributes and
    /// child-ness: no combinator and no structural or state pseudo-class,
    /// so no ancestor or sibling is consulted.
    pub(crate) fn is_context_free(&self) -> bool {
        match self {
            PreparedSelector::Never => true,
            PreparedSelector::List(members) => members.iter().all(|m| m.is_context_free()),
            PreparedSelector::Complex { tokens, subject, .. } => {
                tokens.len() == 1 && subject.is_context_free()
            }
        }
    }
}

/// A key's hash for [`AncestorFilter`]: FNV-1a over a kind byte (`<` tag,
/// `.` class, `#` id) and the name, then a murmur3 finalizer so both of the
/// filter's bit indices come from well-mixed bits. Tags are ASCII-folded,
/// the way `AncestorCompound::matches` compares them.
pub(crate) fn ancestor_key_hash(kind: u8, name: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    let fold = kind == b'<';
    for b in std::iter::once(kind).chain(name.bytes()) {
        h ^= if fold { b.to_ascii_lowercase() } else { b } as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h ^= h >> 16;
    h = h.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 13;
    h = h.wrapping_mul(0xc2b2_ae35);
    h ^ (h >> 16)
}

/// What `AncestorCompound::matches` requires of the ancestor it matches, as
/// [`ancestor_key_hash`]es. Only hard requirements: a `never` compound fails
/// the walk anyway, and `:is()` alternatives, pseudo-classes and attributes
/// are left to the walk.
pub(crate) fn ancestor_compound_keys(compound: &AncestorCompound, out: &mut Vec<u32>) {
    if compound.never {
        return;
    }
    if let Some(tag) = compound.tag.as_deref().filter(|t| *t != "*") {
        out.push(ancestor_key_hash(b'<', tag));
    }
    out.extend(compound.classes.iter().map(|c| ancestor_key_hash(b'.', c)));
    out.extend(compound.id.iter().map(|id| ancestor_key_hash(b'#', id)));
}

/// One ancestor as the selector matcher sees it: lowercased tag, classes, id,
/// and its attributes where they are carried. The root element's are: it is
/// an ancestor of everything, so `html[dir=rtl] .x` and `html:not(.js) .x`
/// would otherwise match on every page. `None` leaves the attribute and
/// `:not()` parts of a compound permissive, as they were for every ancestor.
pub(crate) type AncestorKey = (String, Vec<String>, Option<String>, Option<Rc<rustkit_dom::AttrMap>>);

/// Chains share their entries, so building a child's chain (`ancestors[0]`
/// is the parent) copies one pointer per level instead of every string.
pub(crate) type Ancestor = Rc<AncestorKey>;

/// A Bloom filter over the tags, classes and ids of one element's
/// ancestors (Blink's ancestor filter, our own code). A descendant/child
/// selector whose ancestor compounds need a key no ancestor carries cannot
/// match, and is rejected without walking the chain. It only ever says
/// "maybe" or "no", so it can't turn a non-match into a match.
pub(crate) struct AncestorFilter {
    pub(crate) bits: [u64; 16],
}

impl AncestorFilter {
    pub(crate) fn of(ancestors: &[Ancestor]) -> Self {
        let mut f = AncestorFilter { bits: [0; 16] };
        for a in ancestors {
            let (tag, classes, id, _) = &**a;
            f.insert(ancestor_key_hash(b'<', tag));
            for c in classes {
                f.insert(ancestor_key_hash(b'.', c));
            }
            if let Some(id) = id {
                f.insert(ancestor_key_hash(b'#', id));
            }
        }
        f
    }

    pub(crate) fn bit_indices(h: u32) -> [u32; 2] {
        [h & 1023, (h >> 16) & 1023]
    }

    pub(crate) fn insert(&mut self, h: u32) {
        for b in Self::bit_indices(h) {
            self.bits[(b >> 6) as usize] |= 1 << (b & 63);
        }
    }

    pub(crate) fn may_contain(&self, h: u32) -> bool {
        Self::bit_indices(h)
            .iter()
            .all(|&b| self.bits[(b >> 6) as usize] & (1 << (b & 63)) != 0)
    }
}

pub(crate) struct CascadeAncestors {
    pub(crate) base: usize,
    pub(crate) len: usize,
    pub(crate) filter: std::cell::OnceCell<AncestorFilter>,
}

thread_local! {
    /// The chain being styled. Most simple rules never query the filter.
    pub(crate) static ANCESTOR_FILTER: std::cell::RefCell<Option<CascadeAncestors>> =
        const { std::cell::RefCell::new(None) };
}

/// Installs the [`AncestorFilter`] of one ancestor slice while one element
/// is styled. Dropping it (also on unwind) restores the previous one. The
/// filter only answers for that slice and its suffixes, which are borrowed
/// for the scope's whole life, so it can't describe a different chain.
pub(crate) struct AncestorFilterScope(#[allow(dead_code)] TlsRefCellGuard<Option<CascadeAncestors>>);

impl AncestorFilterScope {
    pub(crate) fn install(ancestors: &[Ancestor]) -> Self {
        let entry = CascadeAncestors {
            base: ancestors.as_ptr() as usize,
            len: ancestors.len(),
            filter: Default::default(),
        };
        Self(TlsRefCellGuard::replace(&ANCESTOR_FILTER, Some(entry)))
    }
}

/// False only when a filter is installed for the installed chain or a
/// suffix of it (`ancestors` ends where the installed slice ends) and it
/// lacks one of `keys`. A suffix's key set is a subset of the chain's, so a
/// key the filter lacks is absent from the suffix too: a complex `:is()`
/// member, matched with `ancestors[idx]` as subject against
/// `ancestors[idx + 1..]`, is rejected as early as the rule it sits in. For
/// any other slice it always says true.
pub(crate) fn ancestor_filter_admits(ancestors: &[Ancestor], keys: &[u32]) -> bool {
    ANCESTOR_FILTER.with(|c| match &*c.borrow() {
        Some(chain) => {
            let stride = std::mem::size_of::<Ancestor>();
            let end = chain.base + chain.len * stride;
            let ptr = ancestors.as_ptr() as usize;
            if ptr < chain.base || ptr + ancestors.len() * stride != end {
                return true;
            }
            // Only the full slice can seed the filter. A nested selector
            // asking about a suffix first must take the ordinary walk.
            let filter = if ptr == chain.base {
                Some(chain.filter.get_or_init(|| AncestorFilter::of(ancestors)))
            } else {
                chain.filter.get()
            };
            filter.is_none_or(|f| keys.iter().all(|&k| f.may_contain(k)))
        }
        None => true,
    })
}

/// The subject compound of a prepared selector, split once into the pieces
/// `simple_selector_matches_with_pseudo` used to re-scan out of the string on
/// every match: identifiers are already `css_ident`-decoded and pseudo-classes
/// already parsed. `SubjectCompound::parse` walks the string exactly the way
/// that function does, so the two agree on every input, quirks included (the
/// `#id` shape takes the whole rest as the id; an unknown character stops the
/// walk and ignores what follows).
pub(crate) enum SubjectCompound {
    /// `*`
    Universal,
    /// `:root`
    Root,
    /// `#id` (the whole rest of the string, decoded).
    IdOnly(String),
    /// `.a.b` with no `#`, `[` or `:`.
    ClassesOnly(Vec<String>),
    /// Anything else: an optional tag, then parts in source order.
    General { tag: String, parts: Vec<SubjectPart> },
}

pub(crate) enum SubjectPart {
    Class(String),
    Id(String),
    Attr(String),
    Pseudo(String, Option<String>),
    /// `:not(list)` (`negate`) or `:is`/`:where`/`:matches`/`-webkit-any`
    /// with its members compiled once, which `any_compound_in_list_matches`
    /// re-split and re-parsed for every candidate element.
    List { negate: bool, members: Vec<ListMember> },
}

/// One member of a `:is()`/`:where()`/`:not()` argument.
pub(crate) enum ListMember {
    /// A compound: tested against the element itself.
    Compound(SubjectCompound),
    /// A complex selector (one with a combinator), prepared like a rule's
    /// own selector and matched with the element as its subject, against
    /// the same ancestor chain and earlier siblings. Tailwind v4 spells its
    /// `dark:` variant `.dark\:x:is(.dark *)`; before this every such rule
    /// was lost (railway.com's whole first screen under `html.dark`).
    Complex(Rc<PreparedSelector>),
}

/// Whether the text after a leading `#` is the whole compound (`#id`), not
/// an id followed by more parts (`#id.class`, `#id:hover`, `#id[attr]`).
/// An escaped remainder (`#a\:b`) keeps the whole-id reading: the part
/// scanners split on delimiters without knowing escapes.
pub(crate) fn is_bare_id(rest: &str) -> bool {
    rest.contains('\\') || !rest.contains(['.', '#', ':', '['])
}

impl SubjectCompound {
    /// See [`PreparedSelector::is_context_free`]. Any pseudo-class makes the
    /// compound context-dependent (`:first-child`, `:nth-*`, `:hover`, ...);
    /// `:not()` and `:is()` are free only when every member is.
    pub(crate) fn is_context_free(&self) -> bool {
        match self {
            Self::Universal | Self::Root | Self::IdOnly(_) | Self::ClassesOnly(_) => true,
            Self::General { parts, .. } => parts.iter().all(|part| match part {
                SubjectPart::Class(_) | SubjectPart::Id(_) | SubjectPart::Attr(_) => true,
                SubjectPart::Pseudo(..) => false,
                SubjectPart::List { members, .. } => members.iter().all(|m| match m {
                    ListMember::Compound(m) => m.is_context_free(),
                    ListMember::Complex(p) => p.is_context_free(),
                }),
            }),
        }
    }

    pub(crate) fn parse(engine: &SelectorMatcher, selector: &str) -> Self {
        if selector == "*" {
            return Self::Universal;
        }
        if selector == ":root" {
            return Self::Root;
        }
        if let Some(id) = selector.strip_prefix('#').filter(|id| is_bare_id(id)) {
            return Self::IdOnly(css_ident(id).into_owned());
        }
        if selector.starts_with('.') && !selector.contains(['#', '[', ':']) {
            return Self::ClassesOnly(
                selector[1..]
                    .split('.')
                    .filter(|s| !s.is_empty())
                    .map(|c| css_ident(c).into_owned())
                    .collect(),
            );
        }

        let is_delim = |c| c == '.' || c == '#' || c == ':' || c == '[';
        let tag_end = selector.find(is_delim).unwrap_or(selector.len());
        // `*:focus`, `*:hover`, `*.a`: the universal selector names no tag;
        // kept as the tag `*`, it matched no element (CH2.E22, an R1 hold
        // on #954).
        let tag = Some(&selector[..tag_end]).filter(|t| *t != "*").unwrap_or("").to_string();
        let mut remaining = &selector[tag_end..];
        let mut parts = Vec::new();
        while !remaining.is_empty() {
            if let Some(rest) = remaining.strip_prefix('.') {
                let end = rest.find(is_delim).unwrap_or(rest.len());
                parts.push(SubjectPart::Class(css_ident(&rest[..end]).into_owned()));
                remaining = &rest[end..];
            } else if let Some(rest) = remaining.strip_prefix('#') {
                let end = rest.find(is_delim).unwrap_or(rest.len());
                parts.push(SubjectPart::Id(css_ident(&rest[..end]).into_owned()));
                remaining = &rest[end..];
            } else if let Some(rest) = remaining.strip_prefix('[') {
                let end = SelectorMatcher::attr_bracket_end(rest);
                parts.push(SubjectPart::Attr(rest[..end].to_string()));
                remaining = if end < rest.len() { &rest[end + 1..] } else { "" };
            } else if let Some(rest) = remaining.strip_prefix(':') {
                let (name, arg, consumed) = SelectorMatcher.parse_pseudo_class(rest);
                let negate = name == "not";
                parts.push(match arg {
                    Some(list)
                        if negate
                            || matches!(
                                name.as_str(),
                                "is" | "where" | "matches" | "-webkit-any"
                            ) =>
                    {
                        let members = SelectorMatcher::split_top_level_commas(&list)
                            .into_iter()
                            .map(|m| match SelectorMatcher::selector_has_combinator(m) {
                                // Prepared through the same cache as a rule's
                                // selector; `prepared_selector` holds no cache
                                // borrow while it prepares, so the recursion
                                // is safe (as for a selector list's members).
                                true => ListMember::Complex(engine.prepared_selector(m.trim())),
                                false => ListMember::Compound(SubjectCompound::parse(engine, m)),
                            })
                            .collect();
                        SubjectPart::List { negate, members }
                    }
                    arg => SubjectPart::Pseudo(name, arg),
                });
                remaining = &rest[consumed..];
            } else {
                break;
            }
        }
        Self::General { tag, parts }
    }

    /// Does the element match this compound? `ancestors` and
    /// `siblings_before` are the element's own (as `selector_matches`
    /// takes them); only a complex `:is()`/`:where()`/`:not()` member reads
    /// them, with the element as its subject.
    pub(crate) fn matches(
        &self,
        engine: &SelectorMatcher,
        tag_name: &str,
        attributes: &rustkit_dom::AttrMap,
        ancestors: &[Ancestor],
        siblings_before: &[SiblingKey],
        sib: SiblingContext,
    ) -> bool {
        match self {
            Self::Universal => true,
            Self::Root => tag_name.eq_ignore_ascii_case("html"),
            Self::IdOnly(id) => attributes.get("id").is_some_and(|el_id| el_id == id),
            Self::ClassesOnly(classes) => attributes.get("class").is_some_and(|el_class| {
                classes.iter().all(|c| el_class.split_whitespace().any(|e| e == c))
            }),
            Self::General { tag, parts } => {
                if !tag.is_empty() && !tag.eq_ignore_ascii_case(tag_name) {
                    return false;
                }
                parts.iter().all(|part| match part {
                    SubjectPart::Class(class) => attributes
                        .get("class")
                        .is_some_and(|el_class| el_class.split_whitespace().any(|c| c == class)),
                    SubjectPart::Id(id) => attributes.get("id") == Some(id),
                    SubjectPart::Attr(attr) => SelectorMatcher.match_attribute_selector(attr, attributes),
                    SubjectPart::Pseudo(name, arg) => {
                        SelectorMatcher.match_pseudo_class(name, arg.as_deref(), tag_name, sib, attributes)
                    }
                    SubjectPart::List { negate, members } => {
                        members.iter().any(|m| match m {
                            ListMember::Compound(m) => {
                                m.matches(engine, tag_name, attributes, ancestors, siblings_before, sib)
                            }
                            ListMember::Complex(p) => engine.selector_matches_prepared(
                                p,
                                tag_name,
                                attributes,
                                ancestors,
                                siblings_before,
                                sib,
                            ),
                        }) != *negate
                    }
                })
            }
        }
    }
}

/// What marks an element as hovered (pressed) for one build: an attribute
/// name on the element itself (the subject matcher reads attributes) and a
/// class on it as an ancestor or an earlier sibling (those are known by
/// tag, classes and id). A page can spell it only by writing U+0001 into a
/// class or an attribute name, and then styles that element as hovered.
pub(crate) const HOVER_MARK: &str = "\u{1}hover";
pub(crate) const ACTIVE_MARK: &str = "\u{1}active";
/// The focused element (`:focus`) and it and its ancestors
/// (`:focus-within`), marked like the two above: by the build
/// (`live_attributes`, CH2.E22) and the inline svg paint pass
/// (`WalkState::focus`, CH2.E19).
pub(crate) const FOCUS_MARK: &str = "\u{1}focus";
pub(crate) const FOCUS_WITHIN_MARK: &str = "\u{1}focus-within";
/// CH2.E22: the focused element when it matches `:focus-visible`.
pub(crate) const FOCUS_VISIBLE_MARK: &str = "\u{1}focus-visible";
/// INDETERMINATE-DEFAULT-PSEUDO: the element matches `:indeterminate` / `:default`. Decided by the build from the
/// tree and the control's live state (`form_state_marks`), because the matcher sees an element's attributes only.
pub(crate) const INDETERMINATE_MARK: &str = "\u{1}indeterminate";
pub(crate) const DEFAULT_MARK: &str = "\u{1}default";
thread_local! {
    /// Whether the build (or script query) running on this thread reads `:indeterminate` or `:default`:
    /// the tree walks behind their marks run only then (`FormStateScope`), and only for that document.
    pub(crate) static FORM_STATE_ON: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// One [`FormScan`] per tree root for one build (installed with [`HAS_MEMO`]).
    pub(crate) static FORM_SCANS: std::cell::RefCell<Option<HashMap<usize, Rc<FormScan>>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    /// Elements visited by [`FormScan::build`] and the scans built, for the test that bounds them.
    pub(crate) static FORM_SCAN_COUNTS: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
}

/// Turns the `:indeterminate` / `:default` marks on for its lifetime (or off), then puts the previous
/// setting back.
pub(crate) struct FormStateScope(#[allow(dead_code)] TlsCellGuard<bool>);

impl FormStateScope {
    pub(crate) fn enter(on: bool) -> Self {
        Self(TlsCellGuard::replace(&FORM_STATE_ON, on))
    }
}

/// Whether `selector` names `:indeterminate` or `:default` (ASCII case-insensitive; no allocation, it is asked
/// of every node a query visits).
pub(crate) fn mentions_form_state(selector: &str) -> bool {
    let bytes = selector.as_bytes();
    ["indeterminate", "default"].iter().any(|name| {
        let n = name.len() + 1;
        bytes.windows(n).any(|w| w[0] == b':' && w[1..].eq_ignore_ascii_case(name.as_bytes()))
    })
}

pub(crate) fn element_attributes(node: &Node) -> Option<&rustkit_dom::AttrMap> {
    match &node.node_type {
        NodeType::Element { attributes, .. } => Some(attributes),
        _ => None,
    }
}

pub(crate) fn node_addr(node: &Rc<Node>) -> usize {
    Rc::as_ptr(node) as usize
}

/// A submit button by tag and `type` (HTML 4.10.18.3): `<button>` unless typed `button` or `reset`; an `<input>`
/// typed `submit` or `image`.
pub(crate) fn is_submit_button(tag: &str, attributes: &rustkit_dom::AttrMap) -> bool {
    let kind = attributes.get("type").map(|t| t.trim().to_ascii_lowercase()).unwrap_or_default();
    match tag {
        "button" => !matches!(kind.as_str(), "button" | "reset"),
        "input" => matches!(kind.as_str(), "submit" | "image"),
        _ => false,
    }
}

/// What one pass over a tree says about its forms, for one build: the first submit button of each form (its
/// default button) and, per form owner and name, whether any radio button of the group is checked. Built once
/// per tree and build, so a lookup per element is O(1) and a page costs O(elements), not O(elements x form).
pub(crate) struct FormScan {
    /// The first element carrying each id, with whether it is a `<form>` (a `form` attribute names its owner by id).
    pub(crate) ids: HashMap<String, (usize, bool)>,
    /// Form address -> the address of its first submit button in tree order.
    pub(crate) first_button: HashMap<usize, usize>,
    /// (form address or 0, lowercased name) -> some radio button of the group is checked.
    pub(crate) radios: HashMap<(usize, String), bool>,
}

pub(crate) fn for_each_element(root: &Rc<Node>, visit: &mut dyn FnMut(&Rc<Node>)) {
    let mut stack: Vec<Rc<Node>> = root.children().into_iter().rev().collect();
    while let Some(n) = stack.pop() {
        if n.is_element() {
            visit(&n);
        }
        stack.extend(n.children().into_iter().rev());
    }
}

impl FormScan {
    pub(crate) fn build(root: &Rc<Node>, checked_of: &dyn Fn(&Node, &rustkit_dom::AttrMap) -> bool) -> FormScan {
        let mut scan = FormScan { ids: HashMap::new(), first_button: HashMap::new(), radios: HashMap::new() };
        for_each_element(root, &mut |n| {
            #[cfg(test)]
            FORM_SCAN_COUNTS.with(|c| c.set((c.get().0 + 1, c.get().1)));
            if let Some(id) = element_attributes(n).and_then(|a| a.get("id")).filter(|id| !id.is_empty()) {
                let is_form = n.tag_name().is_some_and(|t| t.eq_ignore_ascii_case("form"));
                scan.ids.entry(id.clone()).or_insert((node_addr(n), is_form));
            }
        });
        let mut found: Vec<(usize, String, bool)> = Vec::new();
        let mut buttons: Vec<(usize, usize)> = Vec::new();
        for_each_element(root, &mut |n| {
            #[cfg(test)]
            FORM_SCAN_COUNTS.with(|c| c.set((c.get().0 + 1, c.get().1)));
            let Some(attrs) = element_attributes(n) else {
                return;
            };
            let tag = n.tag_name().unwrap_or_default().to_ascii_lowercase();
            if is_submit_button(&tag, attrs) {
                let owner = scan.owner_of(n);
                if owner != 0 {
                    buttons.push((owner, node_addr(n)));
                }
            } else if tag == "input" && attrs.get("type").is_some_and(|t| t.trim().eq_ignore_ascii_case("radio")) {
                let name = attrs.get("name").map(String::as_str).unwrap_or_default();
                if !name.is_empty() {
                    found.push((scan.owner_of(n), name.to_ascii_lowercase(), checked_of(n, attrs)));
                }
            }
        });
        for (owner, button) in buttons {
            scan.first_button.entry(owner).or_insert(button);
        }
        for (owner, name, checked) in found {
            *scan.radios.entry((owner, name)).or_default() |= checked;
        }
        #[cfg(test)]
        FORM_SCAN_COUNTS.with(|c| c.set((c.get().0, c.get().1 + 1)));
        scan
    }

    /// The address of `node`'s form owner, 0 for none (HTML 4.10.18.3): a `form` attribute names it by id (and
    /// no form when the id is missing or not a form's); else the nearest form ancestor.
    pub(crate) fn owner_of(&self, node: &Rc<Node>) -> usize {
        if let Some(id) = element_attributes(node).and_then(|a| a.get("form")) {
            return match self.ids.get(id.as_str()) {
                Some((addr, true)) => *addr,
                _ => 0,
            };
        }
        let mut up = node.parent();
        while let Some(n) = up {
            if n.tag_name().is_some_and(|t| t.eq_ignore_ascii_case("form")) {
                return node_addr(&n);
            }
            up = n.parent();
        }
        0
    }
}

/// The scan of `node`'s tree for this build (kept in [`FORM_SCANS`] while a build runs; built fresh for a
/// script query outside one).
pub(crate) fn form_scan(node: &Rc<Node>, checked_of: &dyn Fn(&Node, &rustkit_dom::AttrMap) -> bool) -> Rc<FormScan> {
    let mut root = node.clone();
    while let Some(up) = root.parent() {
        root = up;
    }
    let key = node_addr(&root);
    if let Some(hit) = FORM_SCANS.with(|m| m.borrow().as_ref().and_then(|m| m.get(&key).cloned())) {
        return hit;
    }
    let scan = Rc::new(FormScan::build(&root, checked_of));
    FORM_SCANS.with(|m| {
        if let Some(m) = m.borrow_mut().as_mut() {
            m.insert(key, scan.clone());
        }
    });
    scan
}

/// (`:indeterminate`, `:default`) for `node`, from its own attributes `own` (not the live overlay: `:default` reads
/// the content attribute) and its tree. Chrome 148: a checkbox is indeterminate when script says so, a radio
/// button when its group has none checked, a `<progress>` without a `value`; `:default` is a checkbox or radio with
/// `checked`, an `<option>` with `selected`, a form's first submit button.
pub(crate) fn form_state_marks(
    node: &Rc<Node>,
    tag: &str,
    own: &rustkit_dom::AttrMap,
    checked_of: &dyn Fn(&Node, &rustkit_dom::AttrMap) -> bool,
    scripted_indeterminate: bool,
) -> (bool, bool) {
    if !FORM_STATE_ON.with(|f| f.get()) {
        return (false, false);
    }
    let kind = || own.get("type").map(|t| t.trim().to_ascii_lowercase()).unwrap_or_default();
    match tag {
        "progress" => (!own.contains_key("value"), false),
        "option" => (false, own.contains_key("selected")),
        "button" | "input" if is_submit_button(tag, own) => {
            let scan = form_scan(node, checked_of);
            let owner = scan.owner_of(node);
            (false, owner != 0 && scan.first_button.get(&owner) == Some(&node_addr(node)))
        }
        "input" => match kind().as_str() {
            "checkbox" => (scripted_indeterminate, own.contains_key("checked")),
            "radio" => {
                let name = own.get("name").map(String::as_str).unwrap_or_default();
                let indeterminate = if name.is_empty() {
                    // An unnamed radio button is its own group: indeterminate while it is unchecked.
                    !checked_of(node, own)
                } else {
                    let scan = form_scan(node, checked_of);
                    let checked = scan.radios.get(&(scan.owner_of(node), name.to_ascii_lowercase()));
                    !checked.copied().unwrap_or(false)
                };
                (indeterminate, own.contains_key("checked"))
            }
            _ => (false, false),
        },
        _ => (false, false),
    }
}

/// Every element-state mark.
pub(crate) const STATE_MARKS: [&str; 7] = [
    HOVER_MARK,
    ACTIVE_MARK,
    FOCUS_MARK,
    FOCUS_WITHIN_MARK,
    FOCUS_VISIBLE_MARK,
    INDETERMINATE_MARK,
    DEFAULT_MARK,
];

thread_local! {
    /// The DOM element the compound under test is matched against, for
    /// `:has()`: the subject while the subject compound is tested, the
    /// ancestor or sibling while the walk tests one. The rest of the matcher
    /// reads key tuples; `:has()` needs the element's subtree and siblings.
    pub(crate) static RELATIONAL_NODE: std::cell::RefCell<Option<Rc<Node>>> = const { std::cell::RefCell::new(None) };
    /// `:has()` answers by (anchor node address, argument), for one build:
    /// the DOM does not change inside a build, and `.a:has(.b) .c` asks the
    /// same anchor once for every `.c` under it. The address, not the
    /// NodeId: a frame's document built inside the build numbers its nodes
    /// from 1 too, and every node outlives the build.
    // HASHER-SWAP: the key carries a page's selector text, so seeded.
    pub(crate) static HAS_MEMO: std::cell::RefCell<Option<rustkit_layout::hashers::SeededMap<(usize, String), bool>>> =
        const { std::cell::RefCell::new(None) };
    /// Where each element the walk named sits among its siblings, by node address, for
    /// one build (CH2.E51; installed and cleared with [`HAS_MEMO`] by `HasMemoScope`).
    // HASHER-SWAP: node addresses, engine-made: Fx.
    pub(crate) static STRUCTURAL_CONTEXT: std::cell::RefCell<Option<rustkit_layout::hashers::FxHashMap<usize, SiblingContext>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    /// Compounds a `:has()` search tested, for the tests that bound it.
    pub(crate) static HAS_COMPOUND_TESTS: Cell<usize> = const { Cell::new(0) };
}

/// Sets [`RELATIONAL_NODE`] for its lifetime and puts the previous one back.
pub(crate) struct RelationalNodeScope(#[allow(dead_code)] TlsRefCellGuard<Option<Rc<Node>>>);

impl RelationalNodeScope {
    pub(crate) fn enter(node: Option<Rc<Node>>) -> Self {
        Self(TlsRefCellGuard::replace(&RELATIONAL_NODE, node))
    }
}

/// What a selector walk that reads an ancestor's earlier siblings from the
/// DOM needs for one build or script query ([`WalkCheckedScope`]).
#[derive(Default)]
pub(crate) struct WalkState {
    /// The checkedness that has left the `checked` attribute (a click, a
    /// script), by raw NodeId (`dom_sibling_key`). The subject's own
    /// siblings come with their live state from the build.
    pub(crate) checked: HashMap<usize, bool>,
    /// The hovered and the pressed chain (raw NodeIds): an earlier sibling
    /// read from the DOM carries [`HOVER_MARK`] / [`ACTIVE_MARK`] among its
    /// classes as one from the build does (`.a:hover ~ .b .c`, S22).
    pub(crate) hover: Vec<usize>,
    pub(crate) active: Vec<usize>,
    /// The focused element and the elements above it: the build's
    /// (`WalkFocusScope`, CH2.E22) and the inline svg paint pass's
    /// (`WalkCheckedScope::enter_for_svg_paint`, CH2.E19).
    pub(crate) focus: Option<usize>,
    pub(crate) focus_within: Vec<usize>,
    /// The focused element matches `:focus-visible` (CH2.E22).
    pub(crate) focus_visible: bool,
    /// `nearest_earlier_sibling_matching` by (compound address, raw NodeId
    /// it looks back from, inclusive): the nearest element at or before it
    /// that matches. Valid for one scope: the DOM, checkedness and the
    /// prepared selectors (kept by the rule index or the query) stand
    /// still in it. None outside a scope: nothing is kept.
    pub(crate) memo: Option<HashMap<(usize, usize), Option<Rc<Node>>>>,
}

thread_local! {
    pub(crate) static WALK: std::cell::RefCell<WalkState> = std::cell::RefCell::new(WalkState::default());
}

/// Sets [`WALK`] for its lifetime, with an empty memo, and puts the
/// previous state back: around a view's build (its `checked_states` and
/// its pointer chains) and a script query. `None` keeps the enclosing
/// scope's checkedness (chains).
pub(crate) struct WalkCheckedScope(WalkState);

impl WalkCheckedScope {
    pub(crate) fn enter(checked: Option<HashMap<usize, bool>>, pointer: Option<(Vec<usize>, Vec<usize>)>) -> Self {
        WalkCheckedScope(WALK.with(|w| {
            let checked = checked.unwrap_or_else(|| w.borrow().checked.clone());
            let (hover, active) = pointer.unwrap_or_else(|| {
                let w = w.borrow();
                (w.hover.clone(), w.active.clone())
            });
            let (focus, focus_within, focus_visible) = {
                let w = w.borrow();
                (w.focus, w.focus_within.clone(), w.focus_visible)
            };
            w.replace(WalkState {
                checked,
                hover,
                active,
                focus,
                focus_within,
                focus_visible,
                memo: Some(HashMap::new()),
            })
        }))
    }

    /// CH2.E19: the scope of the inline svg paint pass, with the view's
    /// element state: checkedness, the pointer chains and the focus.
    pub(crate) fn enter_for_svg_paint(state: &SvgElementState) -> Self {
        WalkCheckedScope(WALK.with(|w| {
            w.replace(WalkState {
                checked: state.checked.clone(),
                hover: state.hover.clone(),
                active: state.active.clone(),
                focus: state.focus,
                focus_within: state.focus_within.clone(),
                focus_visible: state.focus_visible,
                memo: Some(HashMap::new()),
            })
        }))
    }
}

/// The marks the scope's element state puts on element `raw`.
pub(crate) fn walk_marks(raw: usize) -> Vec<&'static str> {
    WALK.with(|w| {
        let w = w.borrow();
        let mut marks = Vec::new();
        if w.hover.contains(&raw) {
            marks.push(HOVER_MARK);
        }
        if w.active.contains(&raw) {
            marks.push(ACTIVE_MARK);
        }
        if w.focus == Some(raw) {
            marks.push(FOCUS_MARK);
        }
        if w.focus_within.contains(&raw) {
            marks.push(FOCUS_WITHIN_MARK);
        }
        if w.focus_visible && w.focus == Some(raw) {
            marks.push(FOCUS_VISIBLE_MARK);
        }
        marks
    })
}

/// CH2.E19: a view's element state as the inline svg paint pass matches
/// its rules against it (`cache_svg_paint_styles`).
#[derive(Default, Clone, PartialEq, Debug)]
pub(crate) struct SvgElementState {
    pub(crate) checked: HashMap<usize, bool>,
    pub(crate) hover: Vec<usize>,
    pub(crate) active: Vec<usize>,
    pub(crate) focus: Option<usize>,
    /// The focused element and the elements above it.
    pub(crate) focus_within: Vec<usize>,
    /// The focused element matches `:focus-visible` (CH2.E22).
    pub(crate) focus_visible: bool,
}

impl SvgElementState {
    /// HOVER-FULL-REBUILD: the elements whose marks or checkedness differ
    /// between this state and `now`, each with the bits that changed (the
    /// marks', and 32 for checkedness).
    pub(crate) fn state_changes(&self, now: &SvgElementState) -> Vec<(usize, u8)> {
        let bits = |s: &SvgElementState, raw: usize| {
            s.mark_bits(raw) | u8::from(s.checked.get(&raw).copied().unwrap_or(false)) << 5
        };
        let mut out: Vec<usize> = [self, now]
            .into_iter()
            .flat_map(|s| {
                s.hover.iter().chain(&s.active).chain(&s.focus_within).chain(&s.focus).chain(s.checked.keys()).copied()
            })
            .collect();
        out.sort_unstable();
        out.dedup();
        out.into_iter()
            .map(|raw| (raw, bits(self, raw) ^ bits(now, raw)))
            .filter(|(_, changed)| *changed != 0)
            .collect()
    }

    /// The marks this state puts on element `raw`, as bits.
    pub(crate) fn mark_bits(&self, raw: usize) -> u8 {
        u8::from(self.hover.contains(&raw))
            | u8::from(self.active.contains(&raw)) << 1
            | u8::from(self.focus == Some(raw)) << 2
            | u8::from(self.focus_within.contains(&raw)) << 3
            | u8::from(self.focus_visible && self.focus == Some(raw)) << 4
    }
}

impl Drop for WalkCheckedScope {
    fn drop(&mut self) {
        let previous = std::mem::take(&mut self.0);
        WALK.with(|w| *w.borrow_mut() = previous);
    }
}

/// CH2.E22: sets the focus of [`WALK`] for a view's build (its
/// `focus_chain`, innermost first, and whether the focused element matches
/// `:focus-visible`), and puts the previous focus back.
pub(crate) struct WalkFocusScope(Option<usize>, Vec<usize>, bool);

impl WalkFocusScope {
    pub(crate) fn enter(chain: Vec<usize>, visible: bool) -> Self {
        WALK.with(|w| {
            let mut w = w.borrow_mut();
            let focus = std::mem::replace(&mut w.focus, chain.first().copied());
            let within = std::mem::replace(&mut w.focus_within, chain);
            let was_visible = std::mem::replace(&mut w.focus_visible, visible);
            WalkFocusScope(focus, within, was_visible)
        })
    }
}

impl Drop for WalkFocusScope {
    fn drop(&mut self) {
        WALK.with(|w| {
            let mut w = w.borrow_mut();
            w.focus = self.0;
            w.focus_within = std::mem::take(&mut self.1);
            w.focus_visible = self.2;
        });
    }
}

/// The element sibling right before `node` in the DOM tree. Selectors read
/// the DOM tree, so a host's light children are siblings as they stand in it.
pub(crate) fn previous_element_sibling(node: &Rc<Node>) -> Option<Rc<Node>> {
    let mut at = node.previous_sibling();
    while let Some(n) = at {
        if n.is_element() {
            return Some(n);
        }
        at = n.previous_sibling();
    }
    None
}

/// An earlier sibling read from the DOM as `+` / `~` see it: what the walk
/// tests once a descendant or child step has moved it up to an ancestor
/// (`.ctrl:checked + .icon .off`), with the live checkedness of the scope.
pub(crate) fn dom_sibling_key(node: &Rc<Node>) -> Option<SiblingKey> {
    let NodeType::Element { tag_name, attributes, .. } = &node.node_type else {
        return None;
    };
    let tag = lower_tag(tag_name).into_owned();
    let live = WALK.with(|w| w.borrow().checked.get(&node.id.raw()).copied());
    let mut state = match live {
        Some(on) if tag == "input" && on != attributes.contains_key("checked") => {
            let mut attributes = attributes.clone();
            if on {
                attributes.insert("checked".to_string(), String::new());
            } else {
                attributes.remove("checked");
            }
            ElementState::of(&tag, &attributes)
        }
        _ => ElementState::of(&tag, attributes),
    };
    // `:indeterminate` and `:default` of an earlier sibling read from the DOM, as the build marks them.
    let checked_of = |other: &Node, own: &rustkit_dom::AttrMap| {
        WALK.with(|w| w.borrow().checked.get(&other.id.raw()).copied()).unwrap_or_else(|| own.contains_key("checked"))
    };
    let scripted_key = node.id.raw() | rustkit_bindings::INDETERMINATE_KEY_BIT;
    let scripted = WALK.with(|w| w.borrow().checked.get(&scripted_key).copied()) == Some(true);
    (state.indeterminate, state.default) = form_state_marks(node, &tag, attributes, &checked_of, scripted);
    let mut classes = element_classes(attributes);
    for mark in walk_marks(node.id.raw()) {
        if !classes.iter().any(|c| c == mark) {
            classes.push(mark.to_string());
        }
    }
    Some((tag, classes, attributes.get("id").cloned(), state))
}

/// The nearest element sibling before `from` that `test` (a `~` step's
/// compound, as the sibling) accepts. Memoised in the scope's [`WalkState`]:
/// every subject under one parent asks it, and a compound that matches no
/// sibling (`.absent ~ li span`) would rescan them all per subject. The
/// siblings share their ancestors, so the answer is the same for all.
pub(crate) fn nearest_earlier_sibling_matching(
    from: &Rc<Node>,
    compound: &AncestorCompound,
    test: &dyn Fn(&Rc<Node>) -> bool,
) -> Option<Rc<Node>> {
    let id = compound as *const AncestorCompound as usize;
    let mut visited: Vec<usize> = Vec::new();
    let mut at = previous_element_sibling(from);
    let found = loop {
        let Some(n) = at else { break None };
        let known = WALK.with(|w| w.borrow().memo.as_ref().and_then(|m| m.get(&(id, n.id.raw())).cloned()));
        if let Some(hit) = known {
            break hit;
        }
        visited.push(n.id.raw());
        if test(&n) {
            break Some(n);
        }
        at = previous_element_sibling(&n);
    };
    WALK.with(|w| {
        if let Some(memo) = w.borrow_mut().memo.as_mut() {
            for raw in visited {
                memo.insert((id, raw), found.clone());
            }
        }
    });
    found
}

/// Keeps [`HAS_MEMO`] for one build. An inner scope joins the outer one.
pub(crate) struct HasMemoScope(bool);

impl HasMemoScope {
    pub(crate) fn install() -> Self {
        HasMemoScope(HAS_MEMO.with(|m| {
            let mut m = m.borrow_mut();
            let fresh = m.is_none();
            if fresh {
                *m = Some(Default::default());
                STRUCTURAL_CONTEXT.with(|c| *c.borrow_mut() = Some(Default::default()));
                FORM_SCANS.with(|c| *c.borrow_mut() = Some(Default::default()));
            }
            fresh
        }))
    }
}

impl Drop for HasMemoScope {
    fn drop(&mut self) {
        if self.0 {
            HAS_MEMO.with(|m| *m.borrow_mut() = None);
            STRUCTURAL_CONTEXT.with(|c| *c.borrow_mut() = None);
            FORM_SCANS.with(|c| *c.borrow_mut() = None);
        }
    }
}

/// The tree-structural pseudo-classes (Selectors 4 §14), by name.
pub(crate) const STRUCTURAL_PSEUDOS: &[&str] = &[
    "first-child",
    "last-child",
    "only-child",
    "nth-child",
    "nth-last-child",
    "first-of-type",
    "last-of-type",
    "only-of-type",
    "nth-of-type",
    "nth-last-of-type",
];

/// Whether the structural pseudo-class `name(arg)` holds for `node`, its
/// position read from the tree by the one evaluator the subject uses
/// (`match_pseudo_class`). The position (`SiblingContext`, which costs a scan
/// of the parent's children) is memoised per node for the build, in
/// [`STRUCTURAL_CONTEXT`] (the DOM does not change inside a build):
/// `tr:nth-child(even) td` asks about the same `tr` once for every cell in
/// it, and does not allocate to ask.
pub(crate) fn structural_holds(node: &Rc<Node>, name: &str, arg: Option<&str>) -> bool {
    let NodeType::Element { tag_name, attributes, .. } = &node.node_type else {
        return true;
    };
    let address = Rc::as_ptr(node) as usize;
    let tag = lower_tag(tag_name);
    let known = STRUCTURAL_CONTEXT.with(|m| m.borrow().as_ref().and_then(|m| m.get(&address).copied()));
    let sib = known.unwrap_or_else(|| {
        let sib = dom_sibling_context(node, &tag, Engine::node_has_children(node));
        STRUCTURAL_CONTEXT.with(|m| {
            if let Some(m) = m.borrow_mut().as_mut() {
                m.insert(address, sib);
            }
        });
        sib
    });
    SelectorMatcher.match_pseudo_class(name, arg, &tag, sib, attributes)
}

/// Whether the element the compound under test is for matches
/// `:has(arg)`. No element known (a build without a DOM node): no match.
pub(crate) fn relational_has(arg: &str) -> bool {
    RELATIONAL_NODE.with(|n| n.borrow().clone()).is_some_and(|anchor| has_matches(&anchor, arg))
}

/// `:has(arg)` on `anchor`: some member of the relative selector list
/// matches, searched from the anchor (Selectors 4 §4.5).
pub(crate) fn has_matches(anchor: &Rc<Node>, arg: &str) -> bool {
    let key = (Rc::as_ptr(anchor) as usize, arg.to_string());
    if let Some(known) = HAS_MEMO.with(|m| m.borrow().as_ref().and_then(|m| m.get(&key).copied())) {
        return known;
    }
    let found = SelectorMatcher::split_top_level_commas(arg)
        .into_iter()
        .any(|member| relative_selector_matches(anchor, member));
    HAS_MEMO.with(|m| {
        if let Some(m) = m.borrow_mut().as_mut() {
            m.insert(key, found);
        }
    });
    found
}

/// One relative selector (`> .a .b`, `+ p`, `.x`): its steps, each the
/// combinator before a compound (a leading descendant one when none is
/// written), searched left to right from the anchor.
pub(crate) fn relative_selector_matches(anchor: &Rc<Node>, member: &str) -> bool {
    let member = member.trim();
    // `:has()` inside `:has()` is invalid; `selector_list_is_valid` drops
    // the rule unless a forgiving `:is()` keeps it, and then the member
    // matches nothing.
    if member.to_ascii_lowercase().contains(":has(") {
        return false;
    }
    let (first, rest) = match member.chars().next() {
        Some(c @ ('>' | '+' | '~')) => (c.to_string(), member[1..].trim_start()),
        _ => (" ".to_string(), member),
    };
    let tokens = SelectorMatcher.tokenize_selector(rest);
    if !tokens.last().is_some_and(|(_, combinator)| combinator.is_empty()) {
        return false;
    }
    let mut steps = Vec::with_capacity(tokens.len());
    let mut combinator = first;
    for (compound, next) in tokens {
        steps.push((combinator, compound));
        combinator = next;
    }
    relative_steps_match(anchor, &steps)
}

/// Whether `steps` match outward from `from`. Answers are kept per (node,
/// steps left, what was asked) for the one relative selector, so a failing
/// `:has(div div .x)` searches each subtree once, not once per `div` that
/// matched on the way down.
pub(crate) fn relative_steps_match(from: &Rc<Node>, steps: &[(String, String)]) -> bool {
    struct Search<'a> {
        steps: &'a [(String, String)],
        memo: std::cell::RefCell<HashMap<(usize, usize, u8), bool>>,
    }

    impl Search<'_> {
        fn memo(&self, node: &Rc<Node>, left: usize, kind: u8, compute: impl FnOnce() -> bool) -> bool {
            let key = (Rc::as_ptr(node) as usize, left, kind);
            if let Some(&known) = self.memo.borrow().get(&key) {
                return known;
            }
            let found = compute();
            self.memo.borrow_mut().insert(key, found);
            found
        }

        /// The last `left` steps match from `from`.
        fn from(&self, from: &Rc<Node>, left: usize) -> bool {
            if left == 0 {
                return true;
            }
            self.memo(from, left, 0, || {
                let combinator = self.steps[self.steps.len() - left].0.as_str();
                match combinator {
                    ">" => from.children().iter().filter(|c| c.is_element()).any(|c| self.at(c, left)),
                    "+" => next_element_sibling(from).is_some_and(|s| self.at(&s, left)),
                    "~" => self.later_sibling(from, left),
                    _ => self.descendant(from, left),
                }
            })
        }

        /// The first of the last `left` steps' compound matches `node`, and
        /// the rest match from it.
        fn at(&self, node: &Rc<Node>, left: usize) -> bool {
            self.memo(node, left, 1, || {
                has_compound_matches(node, &self.steps[self.steps.len() - left].1) && self.from(node, left - 1)
            })
        }

        fn descendant(&self, node: &Rc<Node>, left: usize) -> bool {
            self.memo(node, left, 2, || {
                node.children()
                    .iter()
                    .filter(|c| c.is_element())
                    .any(|c| self.at(c, left) || self.descendant(c, left))
            })
        }

        fn later_sibling(&self, node: &Rc<Node>, left: usize) -> bool {
            self.memo(node, left, 3, || {
                next_element_sibling(node).is_some_and(|s| self.at(&s, left) || self.later_sibling(&s, left))
            })
        }
    }

    let search = Search { steps, memo: Default::default() };
    search.from(from, steps.len())
}

pub(crate) fn next_element_sibling(node: &Rc<Node>) -> Option<Rc<Node>> {
    let mut next = node.next_sibling();
    while let Some(sibling) = next {
        if sibling.is_element() {
            return Some(sibling);
        }
        next = sibling.next_sibling();
    }
    None
}

/// One compound of a relative selector against a DOM element, with the
/// element's place among its siblings read from the tree.
pub(crate) fn has_compound_matches(node: &Rc<Node>, compound: &str) -> bool {
    #[cfg(test)]
    HAS_COMPOUND_TESTS.with(|n| n.set(n.get() + 1));
    let NodeType::Element { tag_name, attributes, .. } = &node.node_type else {
        return false;
    };
    let prepared = SelectorMatcher.prepared_selector(compound);
    // The hovered and pressed elements carry their marks here as they do
    // in the build (`live_attributes`): `.post:has(.btn:hover)` (LAT3).
    // The focus marks likewise (CH2.E22: `form:has(input:focus)`).
    let tag = tag_name.to_lowercase();
    let marks = walk_marks(node.id.raw());
    // The checkedness a click or a script set (`checked_states`) over the control's own attribute, as the
    // build reads it (`live_attributes`): `.row:has(input:checked)` follows `input.checked = true`.
    let checked = match tag.as_str() {
        "input" | "option" => WALK
            .with(|w| w.borrow().checked.get(&node.id.raw()).copied())
            .filter(|on| *on != attributes.contains_key(checkedness_attribute(&tag))),
        _ => None,
    };
    // `:indeterminate` and `:default`, from the tree and the same live checkedness.
    let form_state = form_state_marks(
        node,
        &tag,
        attributes,
        &|other, own| {
            let live = WALK.with(|w| w.borrow().checked.get(&other.id.raw()).copied());
            live.unwrap_or_else(|| own.contains_key("checked"))
        },
        WALK.with(|w| w.borrow().checked.get(&(node.id.raw() | rustkit_bindings::INDETERMINATE_KEY_BIT)).copied())
            == Some(true),
    );
    let marked;
    let attributes = match marks.is_empty() && checked.is_none() && form_state == (false, false) {
        true => attributes,
        false => {
            let mut live = attributes.clone();
            for mark in marks {
                live.insert(mark.to_string(), String::new());
            }
            if form_state.0 {
                live.insert(INDETERMINATE_MARK.to_string(), String::new());
            }
            if form_state.1 {
                live.insert(DEFAULT_MARK.to_string(), String::new());
            }
            match checked {
                Some(true) => {
                    live.insert(checkedness_attribute(&tag).to_string(), String::new());
                }
                Some(false) => {
                    live.remove(checkedness_attribute(&tag));
                }
                None => {}
            }
            marked = live;
            &marked
        }
    };
    let has_children = Engine::node_has_children(node);
    let sib = match prepared.is_context_free() {
        true => SiblingContext::SOLE.with_children(has_children),
        false => dom_sibling_context(node, &tag, has_children),
    };
    let _relational = RelationalNodeScope::enter(Some(node.clone()));
    SelectorMatcher.selector_matches_prepared(&prepared, &tag, attributes, &[], &[], sib)
}

/// `node`'s position among its parent's element children, from the tree.
pub(crate) fn dom_sibling_context(node: &Rc<Node>, tag: &str, has_children: bool) -> SiblingContext {
    let Some(parent) = node.parent() else {
        return SiblingContext::SOLE.with_children(has_children);
    };
    let (mut index, mut count, mut type_index, mut type_count) = (0, 0, 0, 0);
    let mut before = true;
    for c in parent.children() {
        let NodeType::Element { tag_name, .. } = &c.node_type else {
            continue;
        };
        if Rc::ptr_eq(&c, node) {
            before = false;
        }
        count += 1;
        let same_type = tag_name.eq_ignore_ascii_case(tag);
        type_count += same_type as usize;
        if before {
            index += 1;
            type_index += same_type as usize;
        }
    }
    SiblingContext { index, count, type_index, type_count, has_children }
}

/// The element `ancestors[idx]` stands for, from the subject `node`: the
/// chain holds one entry per element above it, in the DOM. A slotted node
/// is matched against its host's light chain, which is its DOM parents
/// too; a shadow tree's chain ends at its host, where the DOM walk meets
/// the shadow root (no tag) and gives none. The tag is checked besides.
pub(crate) fn chain_ancestor_node(node: &Rc<Node>, idx: usize, key: &AncestorKey) -> Option<Rc<Node>> {
    let mut at = node.parent()?;
    for _ in 0..idx {
        at = at.parent()?;
    }
    at.tag_name().is_some_and(|t| t.eq_ignore_ascii_case(&key.0)).then_some(at)
}

/// The element `siblings_before[idx]` stands for: the subject's
/// `idx`-th earlier element sibling, checked by tag. A shadow host's light
/// children are siblings only as their slot assigns them (a named slot
/// takes some of them), so their positions need not be the DOM's: none.
pub(crate) fn chain_sibling_node(node: &Rc<Node>, idx: usize, key: &SiblingKey) -> Option<Rc<Node>> {
    let parent = node.parent().filter(|p| p.shadow_root().is_none())?;
    let sibling = parent.children().into_iter().filter(|c| c.is_element()).nth(idx)?;
    sibling.tag_name().is_some_and(|t| t.eq_ignore_ascii_case(&key.0)).then_some(sibling)
}

/// An element's classes as its descendants and later siblings see them.
pub(crate) fn element_classes(attributes: &rustkit_dom::AttrMap) -> Vec<String> {
    let mut classes: Vec<String> = attributes
        .get("class")
        .map(|c| c.split_whitespace().map(|s| s.to_string()).collect())
        .unwrap_or_default();
    for mark in STATE_MARKS {
        if attributes.contains_key(mark) {
            classes.push(mark.to_string());
        }
    }
    classes
}

/// An earlier sibling as `+` / `~` see it: tag, classes, id, and the form
/// state its attributes decide.
pub(crate) type SiblingKey = (String, Vec<String>, Option<String>, ElementState);

/// `attributes` as a script query matches them when the checkedness script holds for element
/// `raw` has left its `attr` attribute (`checked`, or `selected` on an `<option>`); `None` when
/// it has not (the cascade does the same, `Engine::live_attributes`).
pub(crate) fn query_live_attributes(
    raw: usize,
    attributes: &rustkit_dom::AttrMap,
    attr: &'static str,
    checked: &HashMap<usize, bool>,
) -> Option<rustkit_dom::AttrMap> {
    match checked.get(&raw) {
        Some(&on) if on != attributes.contains_key(attr) => {
            let mut attributes = attributes.clone();
            if on {
                attributes.insert(attr.to_string(), String::new());
            } else {
                attributes.remove(attr);
            }
            Some(attributes)
        }
        _ => None,
    }
}

/// An ancestor's or an earlier sibling's classes, with the element-state marks the scope puts
/// on it (`walk_marks`).
pub(crate) fn query_marked_classes(raw: usize, attributes: &rustkit_dom::AttrMap) -> Vec<String> {
    let mut out: Vec<String> =
        attributes.get("class").map(|c| c.split_whitespace().map(str::to_string).collect()).unwrap_or_default();
    out.extend(walk_marks(raw).into_iter().map(str::to_string));
    out
}

/// NODE-MATCHES-NO-COPY: the ancestor and sibling keys one script query matches against. A query
/// asks `SelectorMatcher::node_matches` about every element with one selector, and each answer that
/// reads the tree built its element's ancestor chain (each ancestor's tag name, classes and id
/// copied, and its attributes when carried) and, for a sibling selector, a key for every earlier
/// sibling: copies once per descendant, and N^2/2 for N siblings. Inside one query
/// (`rustkit_dom::QueryScope`, which the bindings enter around `querySelector`/`querySelectorAll`
/// and `matches`) no script runs, so the tree and everything a key holds stand still: each
/// element's key is built once and shared, a parent's chain by all its children, a parent's
/// children's keys by all of them. Nothing is kept past the query: the next one starts empty, and
/// outside a query nothing is kept at all. Entries are found by the element's address, which
/// cannot change hands while the query's tree stands still.
#[derive(Default)]
pub(crate) struct QueryKeys {
    /// The query these belong to (`rustkit_dom::query_scope`).
    pub(crate) scope: u64,
    /// An element's key as an ancestor, by its address, whether attributes are carried, and the
    /// checkedness attribute (the subject's: `checkedness_attribute`).
    pub(crate) ancestor_keys: HashMap<(usize, bool, &'static str), Ancestor>,
    /// A parent's chain (itself first, then the elements above it), keyed the same way: its
    /// children's ancestors.
    pub(crate) chains: HashMap<(usize, bool, &'static str), Rc<[Ancestor]>>,
    /// A parent's element children's keys, by its address and the checkedness attribute.
    pub(crate) siblings: HashMap<(usize, &'static str), Rc<SiblingKeys>>,
}

thread_local! {
    pub(crate) static QUERY_KEYS: std::cell::RefCell<QueryKeys> = std::cell::RefCell::new(QueryKeys::default());
}

impl QueryKeys {
    /// The keys of query `scope`: an earlier query's are dropped.
    pub(crate) fn of(&mut self, scope: u64) -> &mut Self {
        if self.scope != scope {
            self.ancestor_keys.clear();
            self.chains.clear();
            self.siblings.clear();
            self.scope = scope;
        }
        self
    }

    /// `node`'s ancestors as a script query matches them (its parent first, up to the first node
    /// that is not an element); `None` when it has none.
    pub(crate) fn ancestors(
        node: &Rc<Node>,
        carry: bool,
        attr: &'static str,
        checked: &HashMap<usize, bool>,
    ) -> Option<Rc<[Ancestor]>> {
        let parent = node.parent()?;
        match rustkit_dom::query_scope() {
            Some(scope) => {
                QUERY_KEYS.with(|keys| keys.borrow_mut().of(scope).chain(parent, carry, attr, checked, true))
            }
            None => QueryKeys::default().chain(parent, carry, attr, checked, false),
        }
    }

    /// The chain from `parent` up. In a query (`keep`): the query's chain for `parent` if it has
    /// one; otherwise its keys, and new ones for the rest, up to the nearest chain it has above.
    pub(crate) fn chain(
        &mut self,
        parent: Rc<Node>,
        carry: bool,
        attr: &'static str,
        checked: &HashMap<usize, bool>,
        keep: bool,
    ) -> Option<Rc<[Ancestor]>> {
        let at = (Rc::as_ptr(&parent) as usize, carry, attr);
        if let Some(chain) = self.chains.get(&at) {
            return Some(chain.clone());
        }
        let mut chain: Vec<Ancestor> = Vec::new();
        let mut current = Some(parent);
        while let Some(n) = current {
            let NodeType::Element { tag_name, attributes, .. } = &n.node_type else {
                break;
            };
            let here = (Rc::as_ptr(&n) as usize, carry, attr);
            if here != at {
                if let Some(above) = self.chains.get(&here) {
                    chain.extend(above.iter().cloned());
                    break;
                }
            }
            let key = match self.ancestor_keys.get(&here) {
                Some(key) => key.clone(),
                None => {
                    #[cfg(test)]
                    QUERY_KEY_BUILDS.with(|k| k.set(k.get() + 1));
                    // The root element's attributes are always carried, as in the cascade
                    // (`html[dir=rtl] .x`).
                    let root = n.parent().is_none_or(|p| !matches!(p.node_type, NodeType::Element { .. }));
                    let key: Ancestor = Rc::new((
                        tag_name.to_lowercase(),
                        query_marked_classes(n.id.raw(), attributes),
                        attributes.get("id").cloned(),
                        (carry || root).then(|| {
                            Rc::new(
                                query_live_attributes(n.id.raw(), attributes, attr, checked)
                                    .unwrap_or_else(|| attributes.clone()),
                            )
                        }),
                    ));
                    if keep {
                        self.ancestor_keys.insert(here, key.clone());
                    }
                    key
                }
            };
            chain.push(key);
            current = n.parent();
        }
        if chain.is_empty() {
            return None;
        }
        let chain: Rc<[Ancestor]> = chain.into();
        if keep {
            self.chains.insert(at, chain.clone());
        }
        Some(chain)
    }

    /// `parent`'s element children as a sibling selector reads them.
    pub(crate) fn siblings(parent: &Rc<Node>, attr: &'static str, checked: &HashMap<usize, bool>) -> Rc<SiblingKeys> {
        let Some(scope) = rustkit_dom::query_scope() else {
            return Rc::new(SiblingKeys::build(parent, attr, checked));
        };
        QUERY_KEYS.with(|keys| {
            let mut keys = keys.borrow_mut();
            let keys = keys.of(scope);
            let at = (Rc::as_ptr(parent) as usize, attr);
            if let Some(list) = keys.siblings.get(&at) {
                return list.clone();
            }
            let list = Rc::new(SiblingKeys::build(parent, attr, checked));
            keys.siblings.insert(at, list.clone());
            list
        })
    }
}

/// One parent's element children, in order, as a sibling selector reads them (`QueryKeys`).
pub(crate) struct SiblingKeys {
    pub(crate) keys: Vec<SiblingKey>,
    /// Each child's position in `keys`, by its address.
    pub(crate) at: HashMap<usize, usize>,
    /// For each position: how many earlier siblings, and how many siblings in all, have its tag.
    pub(crate) type_index: Vec<usize>,
    pub(crate) type_count: Vec<usize>,
}

impl SiblingKeys {
    pub(crate) fn build(parent: &Node, attr: &'static str, checked: &HashMap<usize, bool>) -> Self {
        let mut keys: Vec<SiblingKey> = Vec::new();
        let mut at = HashMap::new();
        let mut type_index = Vec::new();
        let mut per_tag: HashMap<String, usize> = HashMap::new();
        for c in parent.children() {
            #[cfg(test)]
            QUERY_SIBLING_VISITS.with(|n| n.set(n.get() + 1));
            let NodeType::Element { tag_name, attributes, .. } = &c.node_type else {
                continue;
            };
            #[cfg(test)]
            QUERY_KEY_BUILDS.with(|k| k.set(k.get() + 1));
            let t = tag_name.to_lowercase();
            let seen = per_tag.entry(t.clone()).or_insert(0);
            type_index.push(*seen);
            *seen += 1;
            at.insert(Rc::as_ptr(&c) as usize, keys.len());
            let live = query_live_attributes(c.id.raw(), attributes, attr, checked);
            let mut state = ElementState::of(&t, live.as_ref().unwrap_or(attributes));
            let checked_of = |other: &Node, own: &rustkit_dom::AttrMap| {
                checked.get(&other.id.raw()).copied().unwrap_or_else(|| own.contains_key("checked"))
            };
            let scripted = checked.get(&(c.id.raw() | rustkit_bindings::INDETERMINATE_KEY_BIT)) == Some(&true);
            (state.indeterminate, state.default) = form_state_marks(&c, &t, attributes, &checked_of, scripted);
            keys.push((t, query_marked_classes(c.id.raw(), attributes), attributes.get("id").cloned(), state));
        }
        let type_count = keys.iter().map(|k| per_tag[&k.0]).collect();
        SiblingKeys { keys, at, type_index, type_count }
    }

    /// Where `node` (lowercased tag `tag`) sits among them: its earlier siblings are
    /// `keys[..index]`.
    pub(crate) fn place(&self, node: &Rc<Node>, tag: &str, has_children: bool) -> SiblingContext {
        let count = self.keys.len();
        match self.at.get(&(Rc::as_ptr(node) as usize)) {
            Some(&i) => SiblingContext {
                index: i,
                count,
                type_index: self.type_index[i],
                type_count: self.type_count[i],
                has_children,
            },
            // Not among its parent's children: every child reads as an earlier sibling, as the
            // walk this replaced read them.
            None => {
                let same = self.keys.iter().filter(|k| k.0 == tag).count();
                SiblingContext { index: count, count, type_index: same, type_count: same, has_children }
            }
        }
    }
}

/// The attribute that carries a control's default checkedness: `selected`
/// on an `<option>`, `checked` on an `<input>`.
pub(crate) fn checkedness_attribute(tag_lower: &str) -> &'static str {
    if tag_lower == "option" {
        "selected"
    } else {
        "checked"
    }
}

/// The form-control state an element's own attributes decide, for
/// `:checked` / `:disabled` / `:enabled` on a compound left of a sibling
/// combinator. Flags, not the attribute map: siblings are recorded for every
/// element in the cascade.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct ElementState {
    pub(crate) checked: bool,
    pub(crate) control: bool,
    pub(crate) disabled: bool,
    pub(crate) indeterminate: bool,
    pub(crate) default: bool,
}

impl ElementState {
    pub(crate) fn of(tag_lower: &str, attributes: &rustkit_dom::AttrMap) -> Self {
        let input_type = attributes.get("type").map(|t| t.trim().to_ascii_lowercase());
        ElementState {
            checked: (tag_lower == "input"
                && matches!(input_type.as_deref(), Some("checkbox" | "radio"))
                && attributes.contains_key("checked"))
                || (tag_lower == "option" && attributes.contains_key("selected")),
            control: SelectorMatcher::is_form_control_tag(tag_lower),
            disabled: attributes.contains_key("disabled"),
            indeterminate: attributes.contains_key(INDETERMINATE_MARK),
            default: attributes.contains_key(DEFAULT_MARK),
        }
    }
}

/// A state pseudo-class a sibling compound can decide from [`ElementState`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum StatePseudo {
    Checked,
    Default,
    Disabled,
    Enabled,
    Indeterminate,
}

/// What a compound left of a combinator requires of an ancestor or earlier
/// sibling, which is known only by tag, classes and id (plus, for a sibling,
/// its [`ElementState`]). Parsed once per selector instead of once per
/// element walked.
#[derive(Default, Clone)]
pub(crate) struct AncestorCompound {
    /// A user-action / target pseudo-class: nothing is hovered, focused or
    /// targeted in the static frame, so no element matches.
    pub(crate) never: bool,
    pub(crate) tag: Option<String>,
    pub(crate) classes: Vec<String>,
    pub(crate) id: Option<String>,
    /// `:checked` / `:disabled` / `:enabled`. Checked against a sibling's
    /// state; an ancestor carries none, so it stays permissive there.
    pub(crate) state: Vec<StatePseudo>,
    /// `:not(:checked)` / `:not(:disabled)` / `:not(:enabled)`: as `state`,
    /// decided for a sibling (eBay's `.ctrl:not(:checked) + .icon .on`)
    /// and permissive for an ancestor.
    pub(crate) not_state: Vec<StatePseudo>,
    /// One entry per `:is()`/`:where()` in the compound: some alternative
    /// must match.
    pub(crate) any_of: Vec<AnyOf>,
    /// The tree-structural pseudo-classes (`:first-child`, `:nth-child(2)`,
    /// ...), as (name, argument). The chain carries no sibling position, so
    /// they are decided against the DOM element the walk names
    /// (`RELATIONAL_NODE`), with the position read from the tree and
    /// memoised for the build (CH2.E51). Without a named element they stay
    /// permissive, as before.
    pub(crate) structural: Vec<(String, Option<String>)>,
    /// `:not(<one structural pseudo-class>)` members (`:not(:first-child)`):
    /// decided the same way, and none may hold. `undecided` too, as `structural`.
    pub(crate) not_structural: Vec<(String, Option<String>)>,
    /// The `[...]` parts, brackets off. Tested only against an ancestor
    /// that carries its attributes (`AncestorKey`).
    pub(crate) attrs: Vec<String>,
    /// The members of each `:not()` that can be decided here (no combinator,
    /// no part that is left permissive). As `attrs`: tested only against an
    /// ancestor that carries its attributes.
    pub(crate) none_of: Vec<AncestorCompound>,
    /// The `:not()` members left out of `none_of` (a combinator, a part
    /// left permissive), as written: the pointer index reads the
    /// pseudo-classes in them (`PointerReads::note_compound`).
    pub(crate) not_dropped: Vec<String>,
    /// Some part of the compound is left permissive (a structural or other
    /// pseudo-class, form state, a dropped `:is()` or `:not()` member), so
    /// a match is "maybe". Inside `:not()` a maybe must exclude nothing.
    pub(crate) undecided: bool,
    /// The argument of each `:has()`, decided against the element in
    /// [`RELATIONAL_NODE`].
    pub(crate) has: Vec<String>,
    /// Some part, here or in an `:is()`/`:not()` member, is a `:has()`: the
    /// walk names the element the compound is tested against.
    pub(crate) relational: bool,
}

impl AncestorCompound {
    pub(crate) fn parse(selector: &str) -> Self {
        let mut out = AncestorCompound::default();
        // Universal selector
        if selector == "*" {
            return out;
        }

        let chars: Vec<char> = selector.chars().collect();
        let text = |from: usize, to: usize| chars[from..to].iter().collect::<String>();
        let is_delimiter = |c: char| c == '.' || c == '#' || c == ':' || c == '[';
        let mut i = 0;
        let mut current_start = 0;

        while i <= chars.len() {
            let at_end = i == chars.len();
            if at_end || is_delimiter(chars[i]) {
                // Tag name at the start
                // `*` names no tag (`*:hover`: the pointer index filed it
                // under the tag `*`, which no element is; CH2.E22).
                if i > current_start && current_start == 0 && chars[0] != '.' && chars[0] != '#' {
                    out.tag = Some(text(0, i)).filter(|t| t != "*");
                }

                if !at_end {
                    if chars[i] == '.' || chars[i] == '#' {
                        // Class or id name
                        let start = i + 1;
                        i += 1;
                        while i < chars.len() && !is_delimiter(chars[i]) {
                            i += 1;
                        }
                        if i > start {
                            let name = css_ident(&text(start, i)).into_owned();
                            if chars[start - 1] == '.' {
                                out.classes.push(name);
                            } else {
                                out.id = Some(name);
                            }
                        }
                        current_start = i;
                        continue;
                    } else if chars[i] == ':' {
                        // Structural pseudo-classes need sibling context the
                        // ancestor tuple does not carry, so they stay
                        // permissive. User-action / target pseudo-classes
                        // are decidable here — nothing is hovered, focused
                        // or targeted in the static frame — and used to be
                        // skipped along with them, so `.card:hover .title`
                        // and `.wrapper:focus-within .icon` styled every
                        // descendant as if the state were on.
                        let start = i + 1;
                        let mut end = start;
                        while end < chars.len()
                            && (chars[end].is_alphanumeric() || chars[end] == '-')
                        {
                            end += 1;
                        }
                        let name = text(start, end).to_ascii_lowercase();
                        // A functional pseudo-class's argument runs to the
                        // matching paren. Scanning resumes after it: this
                        // used to stop at the first pseudo-class, so
                        // `:is(.a):focus-visible > div` put no constraint on
                        // the parent at all and styled every div (github's
                        // TreeView focus ring covered the whole page).
                        let mut next = end;
                        let mut arg = None;
                        if chars.get(end) == Some(&'(') {
                            let mut depth = 0usize;
                            let mut j = end;
                            while j < chars.len() {
                                match chars[j] {
                                    '(' => depth += 1,
                                    ')' => {
                                        depth -= 1;
                                        if depth == 0 {
                                            break;
                                        }
                                    }
                                    _ => {}
                                }
                                j += 1;
                            }
                            arg = Some(text(end + 1, j.min(chars.len())));
                            next = (j + 1).min(chars.len());
                        }
                        match (name.as_str(), &arg) {
                            // Form state is decidable for a sibling
                            // (wikipedia's dropdowns: `.checkbox:checked ~
                            // .content`).
                            ("checked", None) => {
                                out.state.push(StatePseudo::Checked);
                                out.undecided = true;
                            }
                            ("default", None) => {
                                out.state.push(StatePseudo::Default);
                                out.undecided = true;
                            }
                            ("indeterminate", None) => {
                                out.state.push(StatePseudo::Indeterminate);
                                out.undecided = true;
                            }
                            ("disabled", None) => {
                                out.state.push(StatePseudo::Disabled);
                                out.undecided = true;
                            }
                            ("enabled", None) => {
                                out.state.push(StatePseudo::Enabled);
                                out.undecided = true;
                            }
                            ("is" | "where" | "matches" | "-webkit-any", Some(a)) => {
                                let mut alternatives = AnyOf::default();
                                for m in SelectorMatcher::split_top_level_commas(a) {
                                    if SelectorMatcher::selector_has_combinator(m) {
                                        alternatives.complex.push(SelectorMatcher.prepared_selector(m.trim()));
                                        out.relational |= m.contains(":has(");
                                    } else {
                                        let parsed = AncestorCompound::parse(m);
                                        out.undecided |= parsed.undecided;
                                        out.relational |= parsed.relational;
                                        alternatives.compounds.push(parsed);
                                    }
                                }
                                // A complex member is decided only where
                                // the walk names the chain; inside `:not()`
                                // the compound stays permissive.
                                out.undecided |= !alternatives.complex.is_empty();
                                out.any_of.push(alternatives);
                            }
                            ("not", Some(a)) => {
                                for member in SelectorMatcher::split_top_level_commas(a) {
                                    let lone_state = match member.trim().to_ascii_lowercase().as_str() {
                                        ":checked" => Some(StatePseudo::Checked),
                                        ":default" => Some(StatePseudo::Default),
                                        ":indeterminate" => Some(StatePseudo::Indeterminate),
                                        ":disabled" => Some(StatePseudo::Disabled),
                                        ":enabled" => Some(StatePseudo::Enabled),
                                        _ => None,
                                    };
                                    if let Some(s) = lone_state {
                                        out.not_state.push(s);
                                        out.undecided = true;
                                        continue;
                                    }
                                    let parsed = match SelectorMatcher::selector_has_combinator(&member) {
                                        true => None,
                                        false => Some(AncestorCompound::parse(member.trim())),
                                    };
                                    match parsed {
                                        // `:not(:first-child)`: a member that is one structural
                                        // pseudo-class and nothing else is decided against the
                                        // DOM element the walk names (CH2.E51).
                                        Some(m) if m.is_one_structural_pseudo() => {
                                            out.not_structural.extend(m.structural);
                                            out.undecided = true;
                                        }
                                        // `:not(:hover)`: nothing is, so it excludes nothing.
                                        Some(m) if m.never => {}
                                        Some(m) if !m.undecided => {
                                            out.relational |= m.relational;
                                            out.none_of.push(m)
                                        }
                                        _ => {
                                            out.undecided = true;
                                            out.not_dropped.push(member.trim().to_string());
                                        }
                                    }
                                }
                            }
                            // Relational: decided against the element the
                            // walk names (`RELATIONAL_NODE`).
                            ("has", Some(a)) => {
                                out.has.push(a.clone());
                                out.relational = true;
                            }
                            ("has", None) => out.never = true,
                            // A hovered ancestor or sibling carries the
                            // mark among its classes (`element_classes`).
                            ("hover", None) => out.classes.push(HOVER_MARK.to_string()),
                            ("active", None) => out.classes.push(ACTIVE_MARK.to_string()),
                            ("focus", None) => out.classes.push(FOCUS_MARK.to_string()),
                            ("focus-within", None) => out.classes.push(FOCUS_WITHIN_MARK.to_string()),
                            ("focus-visible", None) => out.classes.push(FOCUS_VISIBLE_MARK.to_string()),
                            // The root of an HTML document is its `html`
                            // element, and the chain holds it by that tag.
                            ("root", None) if out.tag.is_none() => out.tag = Some("html".to_string()),
                            (n, _) if SelectorMatcher::pseudo_class_is_static_false(n) => out.never = true,
                            // Structural pseudo-classes: the position is not in
                            // the tuple, so it is read from the DOM element
                            // the walk names (CH2.E51). Still `undecided`
                            // (inside `:not()` a maybe excludes nothing),
                            // and `:nth-child(.. of S)` stays permissive.
                            (n, a) if STRUCTURAL_PSEUDOS.contains(&n)
                                && !a.as_deref().is_some_and(|a| a.to_ascii_lowercase().contains(" of ")) =>
                            {
                                out.structural.push((name.clone(), arg.clone()));
                                out.undecided = true;
                            }
                            // The rest need context the tuple does not
                            // carry: permissive.
                            _ => out.undecided = true,
                        }
                        i = next;
                        current_start = next;
                        continue;
                    } else {
                        // Attribute selectors: kept for the ancestor that
                        // carries its attributes, permissive for the rest.
                        // Read to the closing bracket and keep reading the
                        // compound.
                        let mut j = i;
                        let mut quote = None;
                        while j < chars.len() {
                            let c = chars[j];
                            match quote {
                                Some(q) if c == q => quote = None,
                                Some(_) => {}
                                None if c == '"' || c == '\'' => quote = Some(c),
                                None if c == ']' => break,
                                None => {}
                            }
                            j += 1;
                        }
                        out.attrs.push(text(i + 1, j.min(chars.len())).trim().to_string());
                        i = (j + 1).min(chars.len());
                        current_start = i;
                        continue;
                    }
                }
            }
            i += 1;
        }
        out
    }

    /// [`Self::matches`] for an ancestor, and its attribute and `:not()`
    /// parts too where the ancestor carries its attributes.
    pub(crate) fn matches_ancestor(&self, ancestor: &AncestorKey) -> bool {
        let (tag, classes, id, attributes) = ancestor;
        self.matches_carried(tag, classes, id.as_ref(), attributes.as_deref())
    }

    /// [`Self::matches_ancestor`] for an element known by its parts:
    /// `attributes` is `None` where they are not carried, and then the
    /// attribute and `:not()` parts stay permissive.
    pub(crate) fn matches_carried(
        &self,
        tag: &str,
        classes: &[String],
        id: Option<&String>,
        attributes: Option<&rustkit_dom::AttrMap>,
    ) -> bool {
        if !self.matches(tag, classes, id) {
            return false;
        }
        let Some(attributes) = attributes else {
            return !self.excluded_by_relational_not(tag, classes, id);
        };
        self.attrs.iter().all(|a| SelectorMatcher.match_attribute_selector(a, attributes))
            && !self.none_of.iter().any(|n| n.matches_carried(tag, classes, id, Some(attributes)))
            && self.any_of.iter().all(|alts| {
                alts.undecidable() || alts.compounds.iter().any(|a| a.matches_carried(tag, classes, id, Some(attributes)))
            })
    }

    /// [`Self::matches_ancestor`] for `ancestors[idx]`, with the complex
    /// `:is()` members decided against that ancestor's own chain.
    pub(crate) fn matches_ancestor_in_chain(&self, ancestors: &[Ancestor], idx: usize) -> bool {
        let ancestor = &ancestors[idx];
        self.matches_ancestor(ancestor)
            && self.structural_hold_for_the_named_node()
            && {
                let (tag, classes, id, attributes) = &**ancestor;
                self.complex_alternatives_hold(tag, classes, id.as_ref(), attributes.as_deref(), &ancestors[idx + 1..])
            }
    }

    /// [`Self::matches_sibling`], with the complex `:is()` members decided
    /// against the sibling's chain, which is the subject's.
    pub(crate) fn matches_sibling_in_chain(&self, prev: &SiblingKey, ancestors: &[Ancestor]) -> bool {
        self.matches_sibling(prev)
            && self.node_parts_hold(prev, true)
            && {
                let (tag, classes, id, _) = prev;
                self.complex_alternatives_hold(tag, classes, id.as_ref(), None, ancestors)
            }
    }

    /// Every `:is()` with a complex member holds for the element known by
    /// `tag`, `classes` and `id` (and `attributes` where carried), whose
    /// ancestors are `chain`: some compound member matches it, or some
    /// complex member does with it as subject. A complex member is NOT
    /// permissive the way the rest of the ancestor path is: it runs the
    /// full subject matcher over a stand-in for the element, so what the
    /// stand-in lacks reads as absent, not as "could be". With the element
    /// as the member's subject:
    /// - decided: its tag, classes and id; `:hover`/`:active` (the marks
    ///   ride in `classes` and come back as the attributes `key_attributes`
    ///   builds); `:has()` (against the DOM element the walk named in
    ///   `RELATIONAL_NODE`); the member's own combinators, against `chain`;
    ///   and, where the element carries its attributes, every attribute
    ///   selector;
    /// - read as false (under-match): where attributes are not carried, any
    ///   attribute selector other than `[class]`/`[id]` (the synthesized map
    ///   holds only those and the marks), and form state (`:checked`);
    ///   `+`/`~` to the subject where the walk names no DOM element (its
    ///   earlier siblings are read from the named one);
    /// - decided from the named DOM element: its place among its siblings
    ///   (`:first-child`, `:last-child`, `:only-child`, `:nth-*`, the
    ///   `-of-type` forms) and `:empty`; where the walk names none, the
    ///   stand-in is `SiblingContext::SOLE` (an only child with no
    ///   children) and those read as for one;
    /// - read as true: `:not([attr])` where attributes are not carried.
    /// Only a compound with such a member pays for this: the others return
    /// at the first check.
    pub(crate) fn complex_alternatives_hold(
        &self,
        tag: &str,
        classes: &[String],
        id: Option<&String>,
        attributes: Option<&rustkit_dom::AttrMap>,
        chain: &[Ancestor],
    ) -> bool {
        if self.any_of.iter().all(|alts| !alts.undecidable()) {
            return true;
        }
        // The compound members read the attributes and `:not()` as
        // `matches_ancestor` does, from the carried map only; read by tag,
        // classes and id alone, `[data-theme="dark"]` matched every element.
        let carried = attributes;
        // The complex members' subject reads `class` and `id` from the map.
        // A carried map holds only the attributes some rule's ancestor
        // compound reads (`ancestor_entry_attributes`), never the classes
        // and id, which ride in the tuple: so the tuple's go in beside it.
        // Taking the carried map alone made every member whose subject has
        // a class or id fail: ebay's `:is(.home-item-carousel
        // .carousel__container) .carousel__viewport`.
        let mut synthesized = key_attributes(classes, id);
        if let Some(carried) = attributes {
            for (name, value) in carried.iter() {
                if synthesized.get(name).is_none() {
                    synthesized.insert(name.to_string(), value.to_string());
                }
            }
        }
        let attributes = &synthesized;
        // A member with `+` or `~` reads the element's earlier siblings: from
        // the DOM element the walk names (`needs_node` holds for any compound
        // with a complex member), in document order. Without one there are
        // none, as before: `:is(.a + .b) .t` read false.
        let node = RELATIONAL_NODE.with(|n| n.borrow().clone());
        // The member's subject is the element in its real place among its
        // siblings, as at the top level: `:first-child`, `:last-child`,
        // `:nth-*`, `:only-child` and `:empty` read it from the DOM element
        // the walk names. A stand-in only child with no children made
        // `:is(.p .b:first-child) .t` match a `.b` second of three.
        let place = match &node {
            Some(node) => dom_sibling_context(node, tag, Engine::node_has_children(node)),
            None => SiblingContext::SOLE,
        };
        let reads_siblings = self.any_of.iter().any(|alts| alts.complex.iter().any(|p| p.has_sibling_combinator()));
        let siblings: Vec<SiblingKey> = match reads_siblings {
            true => node
                .clone()
                .map(|node| {
                    let mut out = Vec::new();
                    let mut at = previous_element_sibling(&node);
                    while let Some(prev) = at {
                        out.extend(dom_sibling_key(&prev));
                        at = previous_element_sibling(&prev);
                    }
                    out.reverse();
                    out
                })
                .unwrap_or_default(),
            false => Vec::new(),
        };
        self.any_of.iter().filter(|alts| alts.undecidable()).all(|alts| {
            alts.compounds.iter().any(|a| a.matches_carried(tag, classes, id, carried))
                || alts.complex.iter().any(|p| {
                    SelectorMatcher.selector_matches_prepared(p, tag, attributes, chain, &siblings, place)
                })
        })
    }

    pub(crate) fn matches(&self, tag_name: &str, classes: &[String], id: Option<&String>) -> bool {
        !self.never
            && self.tag.as_deref().is_none_or(|t| t.eq_ignore_ascii_case(tag_name))
            && self.classes.iter().all(|req| classes.iter().any(|c| c == req))
            && self.id.as_deref().is_none_or(|req| id.is_some_and(|el| el == req))
            && self
                .any_of
                .iter()
                .all(|alts| alts.undecidable() || alts.compounds.iter().any(|a| a.matches(tag_name, classes, id)))
            && self.has.iter().all(|a| relational_has(a))
    }

    /// Whether a `:not()` member that reads the element through `:has()`,
    /// and asks nothing of attributes, matches it: decided where the
    /// element's attributes are not carried, unlike the rest of `none_of`.
    pub(crate) fn excluded_by_relational_not(&self, tag_name: &str, classes: &[String], id: Option<&String>) -> bool {
        self.none_of
            .iter()
            .any(|n| n.relational && n.attrs.is_empty() && n.none_of.is_empty() && n.matches(tag_name, classes, id))
    }

    /// [`Self::matches`] for an earlier sibling, whose form state is known.
    pub(crate) fn matches_sibling(&self, (tag, classes, id, state): &SiblingKey) -> bool {
        let holds = |want: &StatePseudo| match want {
            StatePseudo::Checked => state.checked,
            StatePseudo::Default => state.default,
            StatePseudo::Indeterminate => state.indeterminate,
            StatePseudo::Disabled => state.control && state.disabled,
            StatePseudo::Enabled => state.control && !state.disabled,
        };
        self.matches(tag, classes, id.as_ref())
            && !self.excluded_by_relational_not(tag, classes, id.as_ref())
            && self.state.iter().all(holds)
            && !self.not_state.iter().any(holds)
    }

    /// The element the compound is tested against must be named in
    /// [`RELATIONAL_NODE`]: a `:has()` reads its subtree, and a complex
    /// `:is()` member's own walk reads its DOM siblings.
    pub(crate) fn needs_node(&self) -> bool {
        self.relational || self.has_structural() || self.any_of.iter().any(|alts| !alts.complex.is_empty())
    }

    /// The structural pseudo-classes against the DOM element the walk
    /// named for this ancestor (`RELATIONAL_NODE`); permissive without one.
    pub(crate) fn structural_hold_for_the_named_node(&self) -> bool {
        if !self.has_structural() {
            return true;
        }
        let Some(node) = RELATIONAL_NODE.with(|n| n.borrow().clone()) else {
            return true;
        };
        self.structural_holds_for(&node)
    }

    /// A structural pseudo-class, or a `:not()` of one, is in the compound.
    pub(crate) fn has_structural(&self) -> bool {
        !self.structural.is_empty() || !self.not_structural.is_empty()
    }

    /// Every structural pseudo-class holds for `node` and no `:not()` one does.
    pub(crate) fn structural_holds_for(&self, node: &Rc<Node>) -> bool {
        self.structural.iter().all(|(name, arg)| structural_holds(node, name, arg.as_deref()))
            && !self.not_structural.iter().any(|(name, arg)| structural_holds(node, name, arg.as_deref()))
    }

    /// The compound is exactly one structural pseudo-class: no tag, class,
    /// id, attribute, state, `:is()`, `:not()` or `:has()`.
    pub(crate) fn is_one_structural_pseudo(&self) -> bool {
        self.structural.len() == 1
            && !self.never
            && self.tag.is_none()
            && self.classes.is_empty()
            && self.id.is_none()
            && self.attrs.is_empty()
            && self.state.is_empty()
            && self.not_state.is_empty()
            && self.any_of.is_empty()
            && self.none_of.is_empty()
            && self.not_structural.is_empty()
            && self.has.is_empty()
            && !self.relational
    }

    /// [`Self::needs_node`] for a compound left of `+` / `~`: an earlier
    /// sibling's key carries no attributes either (`SiblingKey`), so its
    /// `[...]` and `:not([...])` parts are read from the DOM element too.
    pub(crate) fn needs_node_as_sibling(&self) -> bool {
        self.needs_node() || !self.attrs.is_empty() || !self.none_of.is_empty()
    }

    /// The parts of the compound a key tuple cannot decide, for the DOM
    /// element the walk names (`RELATIONAL_NODE`): its structural
    /// pseudo-classes and, for an earlier sibling (`attrs_too`), its
    /// attribute selectors. Permissive where no element is named.
    pub(crate) fn node_parts_hold(&self, key: &SiblingKey, attrs_too: bool) -> bool {
        if !self.has_structural() && !(attrs_too && (!self.attrs.is_empty() || !self.none_of.is_empty())) {
            return true;
        }
        let Some(node) = RELATIONAL_NODE.with(|n| n.borrow().clone()) else {
            return true;
        };
        if !self.structural_holds_for(&node) {
            return false;
        }
        if !attrs_too || (self.attrs.is_empty() && self.none_of.is_empty()) {
            return true;
        }
        let NodeType::Element { attributes, .. } = &node.node_type else {
            return true;
        };
        let (tag, classes, id, _) = key;
        self.attrs.iter().all(|a| SelectorMatcher.match_attribute_selector(a, attributes))
            && !self.none_of.iter().any(|n| n.matches_carried(tag, classes, id.as_ref(), Some(attributes)))
    }
}

/// One `:is()`/`:where()` of a compound left of a combinator: some
/// alternative must match the ancestor or earlier sibling.
#[derive(Default, Clone)]
pub(crate) struct AnyOf {
    /// The compound members, decided from the key tuple.
    pub(crate) compounds: Vec<AncestorCompound>,
    /// The members with a combinator, prepared like a rule's selector and
    /// matched with the ancestor or sibling as subject against its chain
    /// (`AncestorCompound::complex_alternatives_hold`). Tailwind v4's
    /// `.dark\:divide-x:is(.dark *) > :not(:last-child)` puts one left of
    /// a child combinator.
    pub(crate) complex: Vec<Rc<PreparedSelector>>,
}

impl AnyOf {
    /// Not decidable from the key tuple alone: some member needs the chain.
    /// Where only the tuple is known the `:is()` is taken as matching.
    pub(crate) fn undecidable(&self) -> bool {
        !self.complex.is_empty()
    }
}

/// The attribute map an ancestor or earlier sibling known by its key tuple
/// stands for: its classes and id, with the hover and active marks back as
/// the attributes the subject matcher reads.
pub(crate) fn key_attributes(classes: &[String], id: Option<&String>) -> rustkit_dom::AttrMap {
    let mut attributes = rustkit_dom::AttrMap::new();
    let mut class = String::new();
    for c in classes {
        if STATE_MARKS.contains(&c.as_str()) {
            attributes.insert(c.clone(), String::new());
            continue;
        }
        if !class.is_empty() {
            class.push(' ');
        }
        class.push_str(c);
    }
    if !class.is_empty() {
        attributes.insert("class".to_string(), class);
    }
    if let Some(id) = id {
        attributes.insert("id".to_string(), id.clone());
    }
    attributes
}

/// One selector-list member's subject requirements; `None` fields are
/// unconstrained.
#[derive(Default, Clone)]
pub(crate) struct SubjectKey {
    pub(crate) id: Option<String>,
    pub(crate) tag: Option<String>,
    pub(crate) class: Option<String>,
    /// An attribute the element must carry (any value).
    pub(crate) attr: Option<String>,
}
