use super::*;

/// Style and match sharing mode: always `Share` in production (disabled only
/// for traced builds); `Off`, `StyleOnly`, and `Verify` remain available to
/// unit tests via `STYLE_SHARE_TEST_MODE`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) enum StyleShareMode {
    Off,
    StyleOnly,
    Share,
    Verify,
}

pub(crate) fn style_share_mode() -> StyleShareMode {
    #[cfg(test)]
    if let Some(mode) = STYLE_SHARE_TEST_MODE.with(|m| m.get()) {
        return mode;
    }
    StyleShareMode::Share
}

/// Everything the cascade reads once the matching rules are known. `parent`
/// is the share id of the parent's style: equal ids mean equal styles.
/// `rules` holds each matched rule's number and the specificity it matched
/// with, in cascade order.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct StyleShareKey {
    pub(crate) parent: u64,
    /// The index whose numbers `rules` holds: the document's or a shadow
    /// tree's (LAT22). Two trees' rule 0 are different rules.
    pub(crate) source: (usize, usize, usize),
    pub(crate) tag: String,
    pub(crate) rules: Vec<(usize, (usize, usize, usize))>,
    pub(crate) inline: Option<String>,
    /// Presentational hints (`table_presentational_hints`).
    pub(crate) hints: Vec<(&'static str, String)>,
    pub(crate) ua_hidden: bool,
}

// ==================== Table presentational hints ====================

/// The enclosing table's attributes that cells take hints from
/// (`cellpadding`, `border`), innermost table last. Pushed while a
/// `<table>`'s children are built (`TableHintScope`).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct TableCellHints {
    pub(crate) cellpadding: Option<u32>,
    pub(crate) border: bool,
}

thread_local! {
    pub(crate) static TABLE_HINTS: std::cell::RefCell<Vec<TableCellHints>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Keeps a `<table>`'s cell hints on `TABLE_HINTS` while its subtree builds.
pub(crate) struct TableHintScope(bool);

impl TableHintScope {
    pub(crate) fn enter(tag: &str, attributes: &rustkit_dom::AttrMap) -> Self {
        if tag != "table" {
            return TableHintScope(false);
        }
        let hints = TableCellHints {
            cellpadding: attributes.get("cellpadding").and_then(|v| parse_html_non_negative_integer(v)),
            border: table_border_attribute(attributes).is_some_and(|n| n > 0),
        };
        TABLE_HINTS.with(|h| h.borrow_mut().push(hints));
        TableHintScope(true)
    }
}

impl Drop for TableHintScope {
    fn drop(&mut self) {
        if self.0 {
            TABLE_HINTS.with(|h| {
                h.borrow_mut().pop();
            });
        }
    }
}

/// HTML's "rules for parsing non-negative integers": leading white space,
/// an optional `+`, then digits; anything after them is ignored.
pub(crate) fn parse_html_non_negative_integer(value: &str) -> Option<u32> {
    let v = value.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let v = v.strip_prefix('+').unwrap_or(v);
    let digits: String = v.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    Some(digits.parse::<u64>().map_or(u32::MAX, |n| n.min(u32::MAX as u64) as u32))
}

/// HTML's "rules for parsing dimension values", as a CSS length: `N` is
/// px, `N%` a percentage. `None` when there is no number, or when the
/// value is zero and `ignore_zero` (HTML maps `width` "ignoring zero").
pub(crate) fn html_dimension(value: &str, ignore_zero: bool) -> Option<String> {
    let v = value.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let end = v
        .char_indices()
        .find(|&(i, c)| !(c.is_ascii_digit() || (c == '.' && i > 0)))
        .map_or(v.len(), |(i, _)| i);
    let number: f32 = v[..end].trim_end_matches('.').parse().ok()?;
    if ignore_zero && number == 0.0 {
        return None;
    }
    Some(if v[end..].starts_with('%') {
        format!("{number}%")
    } else {
        format!("{number}px")
    })
}

/// The `border` attribute of a table: its integer value, or 1 when it is
/// present but not a number (`<table border>`), as HTML maps it.
pub(crate) fn table_border_attribute(attributes: &rustkit_dom::AttrMap) -> Option<u32> {
    attributes
        .get("border")
        .map(|v| parse_html_non_negative_integer(v).unwrap_or(1))
}

/// A legacy colour attribute (`bgcolor`): a CSS colour, or bare hex digits
/// as old pages write them (`bgcolor="ffcc00"`).
pub(crate) fn html_legacy_color(value: &str) -> String {
    let v = value.trim();
    if matches!(v.len(), 3 | 6) && v.chars().all(|c| c.is_ascii_hexdigit()) {
        format!("#{v}")
    } else {
        v.to_string()
    }
}

/// The presentational hints (HTML §15.3.8, "Tables") of a table element, as
/// CSS declarations. Only the attributes real tables use are mapped:
/// `width`, `height`, `border`, `cellpadding`, `cellspacing`, `align` on
/// `<table>`; `width`, `height`, `align`, `valign`, `bgcolor` on cells (and
/// the enclosing table's `cellpadding` and `border`); `width` on `<col>` and
/// `<colgroup>`. `colspan`, `rowspan` and `span` are not style: the box
/// builder copies them to `LayoutBox::table_span`.
pub(crate) fn table_presentational_hints(
    tag: &str,
    attributes: &rustkit_dom::AttrMap,
) -> Vec<(&'static str, String)> {
    let mut out: Vec<(&'static str, String)> = Vec::new();
    let attr = |name: &str| attributes.get(name).map(|v| v.trim());
    match tag {
        "table" => {
            if let Some(w) = attr("width").and_then(|v| html_dimension(v, true)) {
                out.push(("width", w));
            }
            if let Some(h) = attr("height").and_then(|v| html_dimension(v, false)) {
                out.push(("height", h));
            }
            if let Some(n) = attr("cellspacing").and_then(parse_html_non_negative_integer) {
                out.push(("border-spacing", format!("{n}px")));
            }
            if let Some(n) = table_border_attribute(attributes).filter(|&n| n > 0) {
                out.push(("border-width", format!("{n}px")));
                out.push(("border-style", "outset".to_string()));
                out.push(("border-color", "gray".to_string()));
            }
            match attr("align").map(|v| v.to_ascii_lowercase()).as_deref() {
                Some("left") => out.push(("float", "left".to_string())),
                Some("right") => out.push(("float", "right".to_string())),
                Some("center") => {
                    out.push(("margin-left", "auto".to_string()));
                    out.push(("margin-right", "auto".to_string()));
                }
                _ => {}
            }
        }
        "td" | "th" => {
            let table = TABLE_HINTS.with(|h| h.borrow().last().copied());
            if let Some(n) = table.and_then(|t| t.cellpadding) {
                out.push(("padding", format!("{n}px")));
            }
            if table.is_some_and(|t| t.border) {
                out.push(("border-width", "1px".to_string()));
                out.push(("border-style", "inset".to_string()));
                out.push(("border-color", "gray".to_string()));
            }
            if let Some(w) = attr("width").and_then(|v| html_dimension(v, true)) {
                out.push(("width", w));
            }
            if let Some(h) = attr("height").and_then(|v| html_dimension(v, false)) {
                out.push(("height", h));
            }
            let align = match attr("align").map(|v| v.to_ascii_lowercase()).as_deref() {
                Some("left") => Some("left"),
                Some("right") => Some("right"),
                Some("center") | Some("middle") => Some("center"),
                Some("justify") => Some("justify"),
                _ => None,
            };
            if let Some(a) = align {
                out.push(("text-align", a.to_string()));
            }
            let valign = match attr("valign").map(|v| v.to_ascii_lowercase()).as_deref() {
                Some(v @ ("top" | "middle" | "bottom" | "baseline")) => Some(v.to_string()),
                _ => None,
            };
            if let Some(v) = valign {
                out.push(("vertical-align", v));
            }
            if let Some(c) = attr("bgcolor").filter(|v| !v.is_empty()) {
                out.push(("background-color", html_legacy_color(c)));
            }
        }
        "col" | "colgroup" => {
            if let Some(w) = attr("width").and_then(|v| html_dimension(v, true)) {
                out.push(("width", w));
            }
        }
        _ => {}
    }
    out
}

/// `colspan` / `rowspan` of a cell, `span` of a column or column group
/// (HTML §4.9.11): non-negative integers; `colspan` and `span` of 0 are 1,
/// `rowspan="0"` spans to the end of the row group (resolved in layout).
pub(crate) fn table_span_of(tag: &str, attributes: &rustkit_dom::AttrMap) -> Option<rustkit_layout::table::TableSpan> {
    let int = |name: &str| attributes.get(name).and_then(|v| parse_html_non_negative_integer(v));
    match tag {
        "td" | "th" => Some(rustkit_layout::table::TableSpan {
            colspan: int("colspan").unwrap_or(1).max(1),
            rowspan: int("rowspan").unwrap_or(1),
        }),
        "col" | "colgroup" => Some(rustkit_layout::table::TableSpan {
            colspan: int("span").unwrap_or(1).max(1),
            rowspan: 1,
        }),
        _ => None,
    }
}

/// What `style_share_lookup` found for one element.
pub(crate) enum StyleShared {
    /// No sharing in this build, or the parent's style has no share id.
    Untracked,
    /// An earlier element's style, to use as is.
    Hit(Box<ComputedStyle>),
    /// Nothing stored under this key yet: compute, then store.
    Miss(StyleShareKey),
    /// Verify mode: compute anyway and compare with the style under this key.
    Check(StyleShareKey),
}

/// Cache keys, ancestor chains and cloned styles cost more than they save on
/// heterogeneous trees. Sample each cache independently so a run of unique
/// elements can still be followed by a long list of identical rows.
#[derive(Default)]
pub(crate) struct ShareWindow {
    pub(crate) probes: usize,
    pub(crate) initial_hits: usize,
    pub(crate) remaining_skip: usize,
}

impl ShareWindow {
    /// After a window with fewer than one hit in eight, bypass the next
    /// four windows. Verification always probes the complete tree.
    pub(crate) fn bypass(&mut self, hits: usize) -> bool {
        const WINDOW: usize = 512;
        if self.probes == WINDOW {
            if hits - self.initial_hits < WINDOW / 8 {
                self.remaining_skip = 4 * WINDOW;
            }
            self.initial_hits = hits;
            self.probes = 0;
        }
        if self.remaining_skip > 0 {
            self.remaining_skip -= 1;
            true
        } else {
            self.probes += 1;
            false
        }
    }
}

/// One build's shared styles.
pub(crate) struct StyleShare {
    pub(crate) verify: bool,
    pub(crate) window: ShareWindow,
    /// The styles computed so far, each with its share id.
    // HASHER-SWAP: the key carries the tag, the inline style and hint strings, so seeded.
    /// Boxed: a `ComputedStyle` is ~1.5 KB, and the map's growth moved every one of them
    /// (C2X-STYLE-SHARE: 8% of elements-load-2x's style build, in `reserve_rehash`).
    pub(crate) styles: rustkit_layout::hashers::SeededMap<StyleShareKey, (u64, Box<ComputedStyle>)>,
    /// The enclosing elements whose children are being built, innermost
    /// last: the address of the style their children inherit from, and its
    /// share id when it has one.
    pub(crate) parents: Vec<(*const ComputedStyle, Option<u64>)>,
    /// Verify mode: the first parent style seen under each share id.
    // HASHER-SWAP: share ids from `next_id`, engine-made: Fx.
    pub(crate) parent_styles: rustkit_layout::hashers::FxHashMap<u64, ComputedStyle>,
    /// The share id of the style the cascade last produced, for the walk.
    pub(crate) last_id: Option<u64>,
    pub(crate) next_id: u64,
    pub(crate) hits: usize,
    pub(crate) misses: usize,
    pub(crate) untracked: usize,
    pub(crate) mismatches: usize,
    pub(crate) parent_mismatches: usize,
    /// Match sharing; `None` under `RUSTKIT_STYLE_SHARE=style`.
    pub(crate) matches: Option<MatchShare>,
}

/// Rule numbers of [`MatchShareEntry`] are the rule index's.
pub(crate) type MatchedRule = (u32, (usize, usize, usize));

/// What one element's matching came to, split by what the rules read.
#[derive(Default, PartialEq, Debug)]
pub(crate) struct MatchShareEntry {
    /// The matched rules among the candidates that read only what
    /// [`MatchShareKey`] holds, ascending, each with the specificity it
    /// matched with.
    pub(crate) matched: Vec<MatchedRule>,
    /// The candidates that also read siblings, position or children
    /// (`SelectorReads::positional`), ascending. An element sharing this
    /// entry matches them itself.
    pub(crate) positional: Vec<u32>,
}

/// Everything a selector with no sibling combinator and no positional
/// pseudo-class can read: the element's tag and attributes, and its
/// ancestors' tags, classes and ids (`chain`: equal ids mean chains equal
/// in all three, see [`MatchShareChain`]). An attribute's name is always
/// held; of its value, what a selector can read
/// ([`SelectorReads::keyed_value`]). The candidate list is a function of the
/// same key.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct MatchShareKey {
    pub(crate) chain: u64,
    pub(crate) tag: String,
    /// Sorted by name.
    pub(crate) attributes: Vec<(String, MatchKeyValue)>,
}

/// What [`MatchShareKey`] holds of one attribute's value.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) enum MatchKeyValue {
    /// No selector reads the value.
    Present,
    Value(String),
    /// The outcome of each attribute selector the sheets test this name
    /// with, in `SelectorReads::attribute_tests` order.
    Tests(Vec<bool>),
}

/// What `match_share_lookup` found for one element.
pub(crate) enum MatchShared {
    /// No match sharing in this build, or the element's ancestor slice is
    /// not the one the innermost [`MatchShareChain`] named.
    Untracked,
    /// An earlier element's matches.
    Hit(Rc<MatchShareEntry>),
    /// Nothing stored under this key yet: match, then store.
    Miss(MatchShareKey),
    /// Verify mode: match anyway and compare with the entry under this key.
    Check(MatchShareKey, Rc<MatchShareEntry>),
}

/// One build's shared matches.
pub(crate) struct MatchShare {
    pub(crate) verify: bool,
    pub(crate) window: ShareWindow,
    /// `RuleIndex::source` of the index the entries' rule numbers belong to.
    pub(crate) source: Option<(usize, usize, usize)>,
    pub(crate) entries: HashMap<MatchShareKey, Rc<MatchShareEntry>>,
    /// Chain ids by content: the rest of the chain's id, then the nearest
    /// ancestor's tag, classes and id (the id only when a selector names
    /// it) and the attributes an ancestor compound reads. The empty chain
    /// is 0.
    pub(crate) chain_ids: HashMap<(u64, String, Vec<String>, Option<String>, Vec<(String, MatchKeyValue)>), u64>,
    /// The enclosing elements whose children are being built, innermost
    /// last: the address and length of the ancestor slice their children
    /// are matched against, and its chain id.
    pub(crate) chains: Vec<(usize, usize, u64)>,
    pub(crate) next_chain: u64,
    pub(crate) hits: usize,
    pub(crate) misses: usize,
    pub(crate) untracked: usize,
    pub(crate) mismatches: usize,
}

/// Attributes a state pseudo-class decides by value (`:checked`, `:valid`,
/// `:read-write`, `:lang()`, `:dir()`): always held by value in the key.
pub(crate) const MATCH_STATE_ATTRIBUTES: [&str; 5] = ["type", "value", "contenteditable", "lang", "dir"];

/// What the sheets' selectors read beyond tags, classes and attribute
/// names, collected once per rule index.
#[derive(Default)]
pub(crate) struct SelectorReads {
    /// Global rule index -> the rule's match also depends on the element's
    /// siblings, its position among them or whether it has children: it has
    /// a `+` or `~` combinator, or a subject pseudo-class outside
    /// [`SelectorReads::pseudo_reads_only_the_element`].
    pub(crate) positional: Vec<bool>,
    /// Ids some compound names.
    pub(crate) ids: std::collections::HashSet<String>,
    /// Attribute name -> the distinct tests (operator and value, as
    /// `SelectorMatcher::attr_selector_test` splits them) some subject
    /// compound puts its value to. Split here, once per index: the key of
    /// every element ran `match_attribute_selector` over the selector text
    /// for each of them, 14% of wikipedia's build with sharing on.
    pub(crate) attribute_tests: HashMap<String, Vec<(&'static str, String)>>,
    /// Attribute names some ancestor compound reads (`[data-x] > .y`,
    /// `.a:not([hidden]) .y`). An element's entry in its descendants'
    /// ancestor chain carries these of its attributes, and chains that
    /// differ in them do not share matches.
    pub(crate) ancestor_attributes: std::collections::HashSet<String>,
    /// Where the sheets read `:hover` and `:active`.
    pub(crate) hover: PointerReads,
    pub(crate) active: PointerReads,
    /// Where they read `:focus`, `:focus-within` and `:focus-visible`
    /// (CH2.E22), filed the same way.
    pub(crate) focus: PointerReads,
    pub(crate) focus_within: PointerReads,
    pub(crate) focus_visible: PointerReads,
    /// Where each class, id, attribute and pseudo-class is read, for the
    /// script writes' dirty set (incremental restyle).
    pub(crate) invalidation: restyle_invalidation::InvalidationIndex,
}

/// Which elements a pointer pseudo-class (`:hover`, `:active`) can change
/// a rule's match from.
#[derive(Default)]
pub(crate) struct PointerReads {
    /// The compounds that carry it, without it, each with how far a rule
    /// reaches past a matching element's later siblings: an element none
    /// of them matches by tag, classes and id gains or loses the
    /// pseudo-class without any rule noticing.
    pub(crate) compounds: Vec<PointerCompound>,
    /// Index into `compounds` by tag, classes, id and attributes.
    pub(crate) seen: HashMap<PointerCompoundKey, usize>,
    /// Each `:has()` whose argument reads it (LAT3, a marketplace's
    /// `[data-x]:not(:has([data-x]:hover)):hover::after`).
    pub(crate) has: Vec<HasPointer>,
    /// Some selector names it where neither `compounds` nor `has` shows it
    /// (a `:has()` argument that starts with `+` or `~`, a member the
    /// selector parser rejects): any element may count.
    pub(crate) anywhere: bool,
    /// LAT20: the shape of the first selector that set `anywhere`
    /// (`anywhere_shape`), for the relayout line's `restyle_miss`: never
    /// the selector's text.
    pub(crate) anywhere_shape: Option<&'static str>,
}

/// LAT20: what a selector member that names a pointer pseudo-class the
/// index could not place looks like, as a word for the log.
pub(crate) fn anywhere_shape(member: &str) -> &'static str {
    if member.contains('"') || member.contains('\'') {
        "quoted"
    } else if member.contains('\\') {
        "escaped"
    } else if member.contains(":has(") {
        "has"
    } else if member.contains(":host") || member.contains("::slotted") || member.contains("::part") {
        "shadow"
    } else if member.contains(":nth-") {
        "nth_of"
    } else if member.contains(":where(") {
        "where"
    } else {
        "unplaced"
    }
}

/// A [`PointerCompound`]'s tag, classes, id and attribute selectors.
pub(crate) type PointerCompoundKey = (Option<String>, Vec<String>, Option<String>, Vec<String>);

/// One `:has()` whose argument reads a pointer pseudo-class. An element
/// that gains or loses it and matches one of `inner` can change the match
/// of every ancestor `subject` matches (and, when the pseudo-class sits left
/// of a combinator in the argument, of elements under it).
#[derive(Clone)]
pub(crate) struct HasPointer {
    /// The compound carrying the `:has()`, with the compounds it sits in
    /// (`:not()`, `:is()`) and its attribute selectors, marks left out.
    pub(crate) subject: AncestorCompound,
    /// The argument's compounds that carry the pseudo-class, marks left out.
    pub(crate) inner: Vec<AncestorCompound>,
    /// How many later siblings of a subject the rule can style.
    pub(crate) reach: usize,
}

/// The pseudo-class a mark stands for (`HOVER_MARK` is `:hover`).
pub(crate) fn pointer_mark_name(mark: &str) -> &'static str {
    match mark {
        ACTIVE_MARK => ":active",
        FOCUS_MARK => ":focus",
        FOCUS_WITHIN_MARK => ":focus-within",
        FOCUS_VISIBLE_MARK => ":focus-visible",
        _ => ":hover",
    }
}

/// How many times `text` names the pseudo-class `name` (`":focus"`): not
/// counting a longer name it starts (`:focus-within`, `:hovered`), an
/// escaped colon inside an identifier (`.md\:hover\:underline`), or one
/// inside a quoted string (`[title=":hover"]`). LAT20: those are text, and
/// counting them made the pointer index call the sheet's `:hover` reads
/// "anywhere", so every pointer move laid the page out.
pub(crate) fn pseudo_named(text: &str, name: &str) -> usize {
    let bytes = text.as_bytes();
    let mut count = 0;
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' {
            // The escaped character is part of an identifier or string.
            i += 2;
            continue;
        }
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            // Bytes, not `str` slices: `i` may sit inside a multi-byte
            // character of a non-ASCII class name.
            None if bytes[i..].starts_with(name.as_bytes())
                && !bytes
                    .get(i + name.len())
                    .is_some_and(|&c| c == b'-' || c == b'_' || c == b'\\' || c >= 0x80 || c.is_ascii_alphanumeric()) =>
            {
                count += 1;
                i += name.len();
                continue;
            }
            None => {}
        }
        i += 1;
    }
    count
}

/// One compound a pointer pseudo-class is read on (S22, reddit: one
/// `:hover` rule with a sibling combinator anywhere in the sheets made
/// every pointer move a full build and layout).
#[derive(Clone)]
pub(crate) struct PointerCompound {
    pub(crate) compound: AncestorCompound,
    /// How many later siblings of a matching element the rule can style
    /// (and what is under them): one per `+` right of the compound up to
    /// the first descendant or child combinator, `usize::MAX` past a `~`,
    /// 0 for the subject or a compound left of ` ` or `>`.
    pub(crate) reach: usize,
}

impl PointerReads {
    /// Record where `selector` reads `name` (`":hover"`), which the
    /// compound parser turns into the class `mark`.
    pub(crate) fn note(&mut self, selector: &str, name: &str, mark: &str) {
        if pseudo_named(selector, name) == 0 {
            return;
        }
        for member in SelectorMatcher::split_top_level_commas(selector) {
            let member = member.trim();
            let named = pseudo_named(member, name);
            if named == 0 {
                continue;
            }
            // A `::before` / `::after` rule is matched by its base selector.
            let base = [(":before", "::before"), (":after", "::after")]
                .into_iter()
                .find(|(suffix, _)| member.ends_with(suffix))
                .map_or(member, |(suffix, pseudo)| pseudo_base_selector(member, pseudo, suffix));
            let prepared = SelectorMatcher.prepared_selector(base);
            if matches!(&*prepared, PreparedSelector::Never) {
                // Invalid, or some other pseudo-element's: it styles nothing.
                continue;
            }
            let found = self.note_prepared(&prepared, mark, 0);
            if found != named {
                self.anywhere = true;
                self.anywhere_shape.get_or_insert_with(|| anywhere_shape(member));
            }
        }
    }

    /// File every compound of `prepared` that carries `mark`, each with its
    /// sibling reach plus `outer` (the reach of the compound an `:is()`
    /// member sits in). Returns how many marks were found: fewer than the
    /// selector names means one sits where the parser left it permissive.
    pub(crate) fn note_prepared(&mut self, prepared: &PreparedSelector, mark: &str, outer: usize) -> usize {
        match prepared {
            PreparedSelector::Never => 0,
            PreparedSelector::List(members) => members.iter().map(|m| self.note_prepared(m, mark, outer)).sum(),
            PreparedSelector::Complex { tokens, compounds, .. } => {
                let mut found = 0;
                for (i, compound) in compounds.iter().enumerate() {
                    // The sibling steps right of this compound, up to the
                    // first descendant or child one: past that, everything
                    // the selector names is under the element.
                    let mut reach = 0usize;
                    for (_, combinator) in &tokens[i..] {
                        match combinator.as_str() {
                            "+" => reach = reach.saturating_add(1),
                            "~" => {
                                reach = usize::MAX;
                                break;
                            }
                            _ => break,
                        }
                    }
                    found += self.note_compound(compound, None, mark, reach.saturating_add(outer));
                }
                found
            }
        }
    }

    /// File `compound` (merged with `outer`, the compound a `:not()` or
    /// `:is()` member sits in) if it carries `mark`, then its members.
    pub(crate) fn note_compound(
        &mut self,
        compound: &AncestorCompound,
        outer: Option<&AncestorCompound>,
        mark: &str,
        reach: usize,
    ) -> usize {
        let merged = Self::merged(outer, compound);
        let own = compound.classes.iter().filter(|c| *c == mark).count();
        let mut found = own;
        if own > 0 {
            self.file(Self::merged(None, &merged), reach);
        }
        // `.a:has(.b:hover)`: the `.a` above an element that changed.
        for arg in &compound.has {
            found += self.note_has(arg, &merged, mark, reach);
        }
        // `:not(.a:hover .b)`: a member the compound parser leaves out is
        // read like a complex `:is()` member, from its own compounds (the
        // element is not merged into them: a wider set of elements).
        let name = pointer_mark_name(mark);
        for member in compound.not_dropped.iter().filter(|m| pseudo_named(m, name) > 0) {
            found += self.note_prepared(&SelectorMatcher.prepared_selector(member), mark, reach);
        }
        if compound.none_of.is_empty() && compound.any_of.is_empty() {
            return found;
        }
        // `:not(.a:hover)` flips only on an element `.a` matches;
        // `:is(.a:hover, .b)` likewise: the element is both compounds.
        for inner in &compound.none_of {
            found += self.note_compound(inner, Some(&merged), mark, reach);
        }
        for alts in &compound.any_of {
            for inner in &alts.compounds {
                found += self.note_compound(inner, Some(&merged), mark, reach);
            }
            // A complex member is matched with the element as its subject:
            // its own compounds read the pseudo-class from there.
            for complex in &alts.complex {
                found += self.note_prepared(complex, mark, reach);
            }
        }
        found
    }

    /// The `:has(arg)` of `subject` (merged with the compounds it sits in):
    /// files it under `has` when its argument reads `mark`. Returns how
    /// many marks the argument holds, or 0 where they are not filed: a
    /// relative selector that starts with `+` or `~` names a subject beside
    /// the element's ancestors, which the restyle does not walk.
    pub(crate) fn note_has(&mut self, arg: &str, subject: &AncestorCompound, mark: &str, reach: usize) -> usize {
        let name = pointer_mark_name(mark);
        let mut inner = PointerReads::default();
        let mut found = 0;
        for member in SelectorMatcher::split_top_level_commas(arg) {
            let member = member.trim();
            let named = pseudo_named(member, name);
            if named == 0 {
                continue;
            }
            let relative = member.strip_prefix('>').unwrap_or(member).trim_start();
            if relative.starts_with(['+', '~']) || relative.to_ascii_lowercase().contains(":has(") {
                continue;
            }
            let prepared = SelectorMatcher.prepared_selector(relative);
            let filed = inner.note_prepared(&prepared, mark, 0);
            if filed == named && inner.has.is_empty() {
                found += filed;
            }
        }
        if found > 0 {
            self.has.push(HasPointer {
                subject: Self::merged(None, subject),
                inner: inner.compounds.into_iter().map(|c| c.compound).collect(),
                reach,
            });
        }
        found
    }

    /// The tag, classes (marks left out), id and attribute selectors of
    /// `outer` and `inner` together: what an element must be for both to
    /// match it.
    pub(crate) fn merged(outer: Option<&AncestorCompound>, inner: &AncestorCompound) -> AncestorCompound {
        let mut classes: Vec<String> = Vec::new();
        for c in outer.map_or(&[][..], |o| &o.classes).iter().chain(&inner.classes) {
            if !STATE_MARKS.contains(&c.as_str()) && !classes.contains(c) {
                classes.push(c.clone());
            }
        }
        let mut attrs: Vec<String> = Vec::new();
        for a in outer.map_or(&[][..], |o| &o.attrs).iter().chain(&inner.attrs) {
            if !attrs.contains(a) {
                attrs.push(a.clone());
            }
        }
        AncestorCompound {
            never: inner.never || outer.is_some_and(|o| o.never),
            tag: inner.tag.clone().or_else(|| outer.and_then(|o| o.tag.clone())),
            classes,
            id: inner.id.clone().or_else(|| outer.and_then(|o| o.id.clone())),
            attrs,
            ..Default::default()
        }
    }

    /// Add `part`'s compounds and `:has()`s, as noting its selectors after
    /// these would: a compound already here keeps its place and the larger
    /// reach.
    pub(crate) fn append(&mut self, part: &PointerReads) {
        for c in &part.compounds {
            self.file(c.compound.clone(), c.reach);
        }
        self.has.extend(part.has.iter().cloned());
        self.anywhere |= part.anywhere;
        if self.anywhere_shape.is_none() {
            self.anywhere_shape = part.anywhere_shape;
        }
    }

    pub(crate) fn file(&mut self, compound: AncestorCompound, reach: usize) {
        let key = (compound.tag.clone(), compound.classes.clone(), compound.id.clone(), compound.attrs.clone());
        match self.seen.get(&key) {
            Some(&at) => {
                let filed = &mut self.compounds[at].reach;
                *filed = (*filed).max(reach);
            }
            None => {
                self.seen.insert(key, self.compounds.len());
                self.compounds.push(PointerCompound { compound, reach });
            }
        }
    }
}

impl SelectorReads {
    /// Record what `prepared` reads. True when it is positional.
    /// Add what `part`'s rules read, as noting them after these would.
    pub(crate) fn append(&mut self, part: &SelectorReads) {
        self.positional.extend_from_slice(&part.positional);
        self.ids.extend(part.ids.iter().cloned());
        for (name, tests) in &part.attribute_tests {
            let into = self.attribute_tests.entry(name.clone()).or_default();
            for (op, value) in tests {
                if !into.iter().any(|(o, v)| o == op && v == value) {
                    into.push((op, value.clone()));
                }
            }
        }
        self.ancestor_attributes.extend(part.ancestor_attributes.iter().cloned());
        self.hover.append(&part.hover);
        self.active.append(&part.active);
        self.focus.append(&part.focus);
        self.focus_within.append(&part.focus_within);
        self.focus_visible.append(&part.focus_visible);
        self.invalidation.append(&part.invalidation);
    }

    pub(crate) fn note(&mut self, prepared: &PreparedSelector) -> bool {
        match prepared {
            PreparedSelector::Never => false,
            PreparedSelector::List(members) => {
                members.iter().fold(false, |positional, m| self.note(m) | positional)
            }
            PreparedSelector::Complex { tokens, compounds, subject, .. } => {
                let mut positional = false;
                for ((_, combinator), compound) in tokens.iter().zip(compounds) {
                    match combinator.as_str() {
                        // The subject's own token: `subject` below.
                        "" => {}
                        // `:has()` on an ancestor reads its subtree, which
                        // the chain key does not hold.
                        // A structural pseudo-class on an ancestor reads
                        // that ancestor's place among its siblings (CH2.E51),
                        // which the chain key does not hold either: elements
                        // alike in every key can differ in it.
                        " " | ">" => {
                            self.note_ancestor(compound);
                            positional |= compound.relational || compound.has_structural();
                        }
                        _ => positional = true,
                    }
                }
                self.note_subject(subject) | positional
            }
        }
    }

    pub(crate) fn note_ancestor(&mut self, compound: &AncestorCompound) {
        self.ids.extend(compound.id.iter().cloned());
        for attr in &compound.attrs {
            let name = SelectorMatcher::attr_selector_name(attr).to_string();
            if let Some((op, value)) = SelectorMatcher::attr_selector_test(attr) {
                let tests = self.attribute_tests.entry(name.clone()).or_default();
                if !tests.iter().any(|(o, v)| *o == op && *v == *value) {
                    tests.push((op, value.into_owned()));
                }
            }
            self.ancestor_attributes.insert(name);
        }
        for inner in compound.any_of.iter().flat_map(|alts| &alts.compounds).chain(&compound.none_of) {
            self.note_ancestor(inner);
        }
        // A complex `:is()` member is matched against the ancestor's chain
        // like a rule; what it reads, a rule would.
        for prepared in compound.any_of.iter().flat_map(|alts| &alts.complex) {
            self.note(prepared);
        }
    }

    /// The attributes of `attributes` an ancestor compound can read, for
    /// the element's entry in its descendants' chain.
    pub(crate) fn ancestor_entry_attributes(&self, attributes: &rustkit_dom::AttrMap) -> rustkit_dom::AttrMap {
        if self.ancestor_attributes.is_empty() {
            return rustkit_dom::AttrMap::new();
        }
        attributes
            .iter()
            .filter(|(name, _)| self.ancestor_attributes.contains(*name))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect()
    }

    /// What a chain id holds of its nearest ancestor's attributes: those
    /// an ancestor compound reads, each as far as a selector can read it.
    pub(crate) fn chain_attributes(&self, attributes: Option<&rustkit_dom::AttrMap>) -> Vec<(String, MatchKeyValue)> {
        let Some(attributes) = attributes.filter(|_| !self.ancestor_attributes.is_empty()) else {
            return Vec::new();
        };
        let mut held: Vec<(String, MatchKeyValue)> = attributes
            .iter()
            .filter(|(name, _)| self.ancestor_attributes.contains(*name))
            .map(|(name, value)| (name.clone(), self.keyed_value(name, value)))
            .collect();
        held.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        held
    }

    pub(crate) fn note_subject(&mut self, subject: &SubjectCompound) -> bool {
        let parts = match subject {
            SubjectCompound::Universal | SubjectCompound::Root | SubjectCompound::ClassesOnly(_) => {
                return false;
            }
            SubjectCompound::IdOnly(id) => {
                self.ids.insert(id.clone());
                return false;
            }
            SubjectCompound::General { parts, .. } => parts,
        };
        let mut positional = false;
        for part in parts {
            match part {
                SubjectPart::Class(_) => {}
                SubjectPart::Id(id) => {
                    self.ids.insert(id.clone());
                }
                // A bare `[name]` reads the name's presence, which the key
                // always holds.
                SubjectPart::Attr(attr) => {
                    if let Some((op, value)) = SelectorMatcher::attr_selector_test(attr) {
                        let tests = self
                            .attribute_tests
                            .entry(SelectorMatcher::attr_selector_name(attr).to_string())
                            .or_default();
                        if !tests.iter().any(|(o, v)| *o == op && *v == *value) {
                            tests.push((op, value.into_owned()));
                        }
                    }
                }
                SubjectPart::Pseudo(name, _) => {
                    positional |= !Self::pseudo_reads_only_the_element(name);
                }
                SubjectPart::List { members, .. } => {
                    for member in members {
                        positional |= match member {
                            ListMember::Compound(m) => self.note_subject(m),
                            // With the element as subject, against its
                            // own chain and siblings: what a rule reads.
                            ListMember::Complex(p) => self.note(p),
                        };
                    }
                }
            }
        }
        positional
    }

    /// Pseudo-classes `match_pseudo_class` decides from the tag and the
    /// attributes alone (names, and the values of
    /// [`MATCH_STATE_ATTRIBUTES`]), or the same way for every element. A
    /// name not listed here makes its rule positional, which is always safe.
    pub(crate) fn pseudo_reads_only_the_element(name: &str) -> bool {
        SelectorMatcher::pseudo_class_is_static_false(name)
            || matches!(
                name,
                "link"
                    | "any-link"
                    | "disabled"
                    | "enabled"
                    | "checked"
                    | "indeterminate"
                    | "default"
                    | "autofill"
                    | "user-valid"
                    | "user-invalid"
                    | "required"
                    | "optional"
                    | "read-write"
                    | "read-only"
                    | "invalid"
                    | "valid"
                    | "in-range"
                    | "out-of-range"
                    | "defined"
                    | "lang"
                    | "dir"
                    | "fullscreen"
                    | "modal"
                    | "popover-open"
                    | "picture-in-picture"
                    | "playing"
                    | "muted"
                    | "host"
                    | "host-context"
                    | "paused"
                    | "first-line"
                    | "first-letter"
                    | "root"
                    | "scope"
            )
    }

    /// What a selector can read of one attribute's value: all of it for
    /// `class`, the state attributes and an id some compound names; else
    /// only whether each attribute selector on that name passes.
    pub(crate) fn keyed_value(&self, name: &str, value: &str) -> MatchKeyValue {
        if name == "class"
            || MATCH_STATE_ATTRIBUTES.contains(&name)
            || (name == "id" && self.ids.contains(value))
        {
            return MatchKeyValue::Value(value.to_string());
        }
        match self.attribute_tests.get(name) {
            Some(tests) => MatchKeyValue::Tests(
                tests
                    .iter()
                    .map(|(op, test)| SelectorMatcher::attr_test_passes(op, test, value))
                    .collect(),
            ),
            None => MatchKeyValue::Present,
        }
    }

    pub(crate) fn key(&self, chain: u64, tag_name: &str, attributes: &rustkit_dom::AttrMap) -> MatchShareKey {
        let mut attributes: Vec<(String, MatchKeyValue)> = attributes
            .iter()
            .map(|(name, value)| (name.clone(), self.keyed_value(name, value)))
            .collect();
        attributes.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        MatchShareKey {
            chain,
            tag: tag_name.to_string(),
            attributes,
        }
    }
}

/// Names `child_chain` as the ancestor slice the elements built inside this
/// scope are matched against, and gives it a chain id. `child_chain` is
/// `parent_chain` with the element entering the scope in front. An element's
/// matches are keyed on the id only while the scope is alive and only when
/// it is handed this very slice, which the scope's owner keeps borrowed.
pub(crate) struct MatchShareChain {
    pub(crate) entered: bool,
}

impl MatchShareChain {
    pub(crate) fn enter(stylesheets: &[Stylesheet], parent_chain: &[Ancestor], child_chain: &[Ancestor]) -> Self {
        let entered = STYLE_SHARE.with(|s| {
            let mut slot = s.borrow_mut();
            let Some(share) = slot.as_mut().and_then(|s| s.matches.as_mut()) else {
                return false;
            };
            let (Some(ix), Some(nearest)) = (active_rule_index(stylesheets), child_chain.first())
            else {
                return false;
            };
            // Which ids are named is the index's; so are the chain ids.
            if *share.source.get_or_insert(ix.source) != ix.source {
                return false;
            }
            let rest = match share.chains.last() {
                _ if parent_chain.is_empty() => Some(0),
                Some(&(at, len, id))
                    if at == parent_chain.as_ptr() as usize && len == parent_chain.len() =>
                {
                    Some(id)
                }
                _ => None,
            };
            // A chain not seen before, or one nothing else can be told equal
            // to (its rest is unknown): its own id.
            share.next_chain += 1;
            let fresh = share.next_chain;
            // A skipped parent still gets a unique chain id. Its children may
            // start probing again while the parent is on the stack.
            let id = match rest.filter(|_| share.window.remaining_skip == 0 && child_chain.len() == parent_chain.len() + 1) {
                Some(rest) => {
                    let (tag, classes, id, attributes) = &**nearest;
                    let named = id.clone().filter(|id| ix.reads.ids.contains(id));
                    let read = ix.reads.chain_attributes(attributes.as_deref());
                    *share
                        .chain_ids
                        .entry((rest, tag.clone(), classes.clone(), named, read))
                        .or_insert(fresh)
                }
                None => fresh,
            };
            share.chains.push((child_chain.as_ptr() as usize, child_chain.len(), id));
            true
        });
        MatchShareChain { entered }
    }
}

impl Drop for MatchShareChain {
    fn drop(&mut self) {
        if self.entered {
            STYLE_SHARE.with(|s| {
                if let Some(share) = s.borrow_mut().as_mut().and_then(|s| s.matches.as_mut()) {
                    share.chains.pop();
                }
            });
        }
    }
}

/// Look one element's matches up. Only under the rule index the build's
/// entries were stored under, and only for the ancestor slice the innermost
/// [`MatchShareChain`] scope named.
pub(crate) fn match_share_lookup(
    ix: &RuleIndex,
    tag_name: &str,
    attributes: &rustkit_dom::AttrMap,
    ancestors: &[Ancestor],
) -> MatchShared {
    STYLE_SHARE.with(|s| {
        let mut slot = s.borrow_mut();
        let Some(share) = slot.as_mut().and_then(|s| s.matches.as_mut()) else {
            return MatchShared::Untracked;
        };
        let same_index = *share.source.get_or_insert(ix.source) == ix.source;
        let chain = match share.chains.last() {
            Some(&(at, len, id))
                if same_index && at == ancestors.as_ptr() as usize && len == ancestors.len() =>
            {
                id
            }
            _ => {
                share.untracked += 1;
                return MatchShared::Untracked;
            }
        };
        if !share.verify && share.window.bypass(share.hits) {
            share.untracked += 1;
            return MatchShared::Untracked;
        }
        let key = ix.reads.key(chain, tag_name, attributes);
        match share.entries.get(&key) {
            Some(entry) => {
                share.hits += 1;
                match share.verify {
                    true => MatchShared::Check(key, entry.clone()),
                    false => MatchShared::Hit(entry.clone()),
                }
            }
            None => {
                share.misses += 1;
                MatchShared::Miss(key)
            }
        }
    })
}

/// The matcher ran over every candidate of an element `match_share_lookup`
/// did not answer; `fresh` is what it found.
pub(crate) fn match_share_store(found: MatchShared, fresh: MatchShareEntry) {
    let (key, shared) = match found {
        MatchShared::Untracked | MatchShared::Hit(_) => return,
        MatchShared::Miss(key) => (key, None),
        MatchShared::Check(key, shared) => (key, Some(shared)),
    };
    STYLE_SHARE.with(|s| {
        let mut slot = s.borrow_mut();
        let Some(share) = slot.as_mut().and_then(|s| s.matches.as_mut()) else {
            return;
        };
        match shared {
            None => {
                share.entries.insert(key, Rc::new(fresh));
            }
            Some(shared) if *shared != fresh => {
                share.mismatches += 1;
                warn!(?key, ?shared, ?fresh, "Match share: shared matches differ from a fresh match");
            }
            Some(_) => {}
        }
    });
}

impl StyleShare {
    pub(crate) fn fresh_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }
}

thread_local! {
    /// Set by `StyleShareScope` for the span of one layout build.
    pub(crate) static STYLE_SHARE: std::cell::RefCell<Option<StyleShare>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    /// Overrides `RUSTKIT_STYLE_SHARE` for the builds of one test.
    pub(crate) static STYLE_SHARE_TEST_MODE: Cell<Option<StyleShareMode>> = const { Cell::new(None) };
    /// The last build's (hits, misses, mismatches, parent mismatches).
    pub(crate) static STYLE_SHARE_LAST: Cell<(usize, usize, usize, usize)> = const { Cell::new((0, 0, 0, 0)) };
    /// The last match-sharing build's (hits, misses, mismatches).
    pub(crate) static MATCH_SHARE_LAST: Cell<(usize, usize, usize)> = const { Cell::new((0, 0, 0)) };
}

/// Arms style sharing for one layout build. Dropping it (also on unwind)
/// restores what was there before, so no shared style or share id outlives
/// the sheets, viewport and fonts it was computed under.
pub(crate) struct StyleShareScope {
    pub(crate) armed: bool,
    pub(crate) previous: Option<StyleShare>,
}

impl StyleShareScope {
    pub(crate) fn install(mode: StyleShareMode) -> Self {
        if mode == StyleShareMode::Off {
            return StyleShareScope {
                armed: false,
                previous: None,
            };
        }
        let share = StyleShare {
            verify: mode == StyleShareMode::Verify,
            window: ShareWindow::default(),
            styles: Default::default(),
            parents: Vec::new(),
            parent_styles: Default::default(),
            last_id: None,
            next_id: 0,
            hits: 0,
            misses: 0,
            untracked: 0,
            mismatches: 0,
            parent_mismatches: 0,
            matches: (mode != StyleShareMode::StyleOnly).then(|| MatchShare {
                verify: mode == StyleShareMode::Verify,
                window: ShareWindow::default(),
                source: None,
                entries: HashMap::new(),
                chain_ids: HashMap::new(),
                chains: Vec::new(),
                next_chain: 0,
                hits: 0,
                misses: 0,
                untracked: 0,
                mismatches: 0,
            }),
        };
        StyleShareScope {
            armed: true,
            previous: STYLE_SHARE.with(|s| s.replace(Some(share))),
        }
    }
}

impl Drop for StyleShareScope {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let ended = STYLE_SHARE.with(|s| s.replace(self.previous.take()));
        if let Some(share) = ended {
            info!(
                verify = share.verify,
                hits = share.hits,
                misses = share.misses,
                untracked = share.untracked,
                mismatches = share.mismatches,
                parent_mismatches = share.parent_mismatches,
                "Style share"
            );
            if let Some(matches) = &share.matches {
                info!(
                    verify = matches.verify,
                    match_hits = matches.hits,
                    match_misses = matches.misses,
                    match_untracked = matches.untracked,
                    match_mismatches = matches.mismatches,
                    "Match share"
                );
                #[cfg(test)]
                MATCH_SHARE_LAST.with(|l| l.set((matches.hits, matches.misses, matches.mismatches)));
            }
            #[cfg(test)]
            STYLE_SHARE_LAST.with(|l| {
                l.set((
                    share.hits,
                    share.misses,
                    share.mismatches,
                    share.parent_mismatches,
                ))
            });
        }
    }
}

/// Run one element's cascade and report the share id of the style it
/// produced. `None` when the cascade did not run (a replayed style) or the
/// build does not share: that element's children then share nothing.
pub(crate) fn style_share_tracked<T>(cascade: impl FnOnce() -> T) -> (T, Option<u64>) {
    let take = || STYLE_SHARE.with(|s| s.borrow_mut().as_mut().and_then(|s| s.last_id.take()));
    take();
    let style = cascade();
    (style, take())
}

/// Marks `style` as the one the elements built inside this scope inherit
/// from. A child's cascade is keyed on `id` only while the scope is alive
/// and only when it is handed this very style.
pub(crate) struct StyleShareParent {
    pub(crate) entered: bool,
}

impl StyleShareParent {
    pub(crate) fn enter(style: &ComputedStyle, id: Option<u64>) -> Self {
        let entered = STYLE_SHARE.with(|s| {
            let mut slot = s.borrow_mut();
            let Some(share) = slot.as_mut() else {
                return false;
            };
            if let (true, Some(id)) = (share.verify, id) {
                let differs = share
                    .parent_styles
                    .get(&id)
                    .map(|first| !same_computed_style(first, style));
                match differs {
                    None => {
                        share.parent_styles.insert(id, style.clone());
                    }
                    Some(true) => {
                        share.parent_mismatches += 1;
                        warn!(id, "Style share: two parent styles differ under one share id");
                    }
                    Some(false) => {}
                }
            }
            share.parents.push((style as *const ComputedStyle, id));
            true
        });
        StyleShareParent { entered }
    }
}

impl Drop for StyleShareParent {
    fn drop(&mut self) {
        if self.entered {
            STYLE_SHARE.with(|s| {
                if let Some(share) = s.borrow_mut().as_mut() {
                    share.parents.pop();
                }
            });
        }
    }
}

/// Look one element up. `key` is built only when the build shares and
/// `parent` is the style the innermost `StyleShareParent` scope named; its
/// `parent` field is filled in here.
pub(crate) fn style_share_lookup(parent: &ComputedStyle, key: impl FnOnce() -> StyleShareKey) -> StyleShared {
    STYLE_SHARE.with(|s| {
        let mut slot = s.borrow_mut();
        let Some(share) = slot.as_mut() else {
            return StyleShared::Untracked;
        };
        let parent_id = match share.parents.last() {
            Some((style, Some(id))) if std::ptr::eq(*style, parent) => *id,
            _ => {
                // A style nothing else can be told equal to: its own id.
                share.untracked += 1;
                share.last_id = Some(share.fresh_id());
                return StyleShared::Untracked;
            }
        };
        // As with an unknown parent, give this style its own id so a
        // descendant can resume sharing without conflating inherited styles.
        if !share.verify && share.window.bypass(share.hits) {
            share.untracked += 1;
            share.last_id = Some(share.fresh_id());
            return StyleShared::Untracked;
        }
        let mut key = key();
        key.parent = parent_id;
        let found = share
            .styles
            .get(&key)
            .map(|(id, style)| (*id, (!share.verify).then(|| style.clone())));
        match found {
            Some((id, style)) => {
                share.hits += 1;
                share.last_id = Some(id);
                match style {
                    Some(style) => StyleShared::Hit(style),
                    None => StyleShared::Check(key),
                }
            }
            None => {
                share.misses += 1;
                StyleShared::Miss(key)
            }
        }
    })
}

/// The cascade finished for an element `style_share_lookup` did not answer.
pub(crate) fn style_share_store(found: StyleShared, style: &ComputedStyle) {
    STYLE_SHARE.with(|s| {
        let mut slot = s.borrow_mut();
        let Some(share) = slot.as_mut() else {
            return;
        };
        match found {
            StyleShared::Miss(key) => {
                let id = share.fresh_id();
                share.last_id = Some(id);
                share.styles.insert(key, (id, Box::new(style.clone())));
            }
            StyleShared::Check(key) => {
                let differs = share
                    .styles
                    .get(&key)
                    .is_some_and(|(_, shared)| !same_computed_style(shared, style));
                if differs {
                    share.mismatches += 1;
                    warn!(?key, "Style share: shared style differs from a fresh cascade");
                }
            }
            StyleShared::Untracked | StyleShared::Hit(_) => {}
        }
    });
}

/// `tag.to_lowercase()`, borrowed when the tag is already lowercase ASCII.
/// The walk lowercases each element's tag several times over.
pub(crate) fn lower_tag(tag: &str) -> Cow<'_, str> {
    if tag.bytes().all(|b| b.is_ascii() && !b.is_ascii_uppercase()) {
        Cow::Borrowed(tag)
    } else {
        Cow::Owned(tag.to_lowercase())
    }
}
