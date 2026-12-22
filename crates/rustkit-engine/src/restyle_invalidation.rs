//! Incremental restyle, step 1: record and classify
//! (`docs/design/INCREMENTAL_RESTYLE.md` §2, §3.1, §5 PR 1).
//!
//! - [`InvalidationIndex`]: for each class, id, attribute name and
//!   pseudo-class the sheets' selectors name, where it appears (subject,
//!   ancestor compound, left of a sibling combinator, or somewhere this
//!   cannot place), and whether its rule reads position among siblings.
//!   Built with the rule index (`Engine::build_rule_index`).
//! - [`DirtySet`]: the bindings' per-node [`MutationLog`] run through the
//!   index (the note's §2 table): which nodes the writes could restyle, and
//!   whether only a full restyle would do.
//!
//! Nothing decides on either yet. The engine logs the set on the
//! `relayout cause=...` line and keeps it on the view, and relayout still
//! rebuilds the whole page. Being conservative here costs time later,
//! never correctness: anything the index cannot place is `ANYWHERE`.

use super::SelectorMatcher;
use rustkit_bindings::{Gap, MutationKind, MutationLog};
use rustkit_css::css_ident;
use rustkit_dom::{Document, Node, NodeId};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// Where a token appears, as [`InvalidationIndex`] flags.
pub(crate) const SUBJECT: u8 = 1;
/// In a compound left of a descendant or child combinator.
pub(crate) const ANCESTOR: u8 = 2;
/// In a compound left of a `+` or `~` combinator.
pub(crate) const SIBLING: u8 = 4;
/// Somewhere the index cannot place (`:has()`, a combinator inside
/// `:is()`/`:not()`, a shadow pseudo, an unparsed selector): any element
/// may change.
pub(crate) const ANYWHERE: u8 = 8;
/// Some rule naming the token also reads position among siblings.
pub(crate) const POSITIONAL: u8 = 16;
/// In a `:has()` argument the index can scope (LAT6): a change to the token
/// can change the `:has()` subjects above the element
/// ([`InvalidationIndex::has_subjects`]).
pub(crate) const IN_HAS: u8 = 32;

/// Pseudo-classes whose selector argument is a compound list matched
/// against the element itself.
const SAME_ELEMENT_LISTS: [&str; 6] = ["not", "is", "where", "matches", "-webkit-any", "-moz-any"];

/// Pseudo-classes decided by an element's place among its siblings, or by
/// its children.
/// Which way a positional rule reads a sibling's place (POSITIONAL-DIRECTION): counting from the start
/// (`:first-child`, `:nth-child`, `+`, `~`), so a node added before it can change it, or from the end
/// (`:last-child`, `:nth-last-child`), so a node added after it can.
const FROM_START: u8 = 1;
const FROM_END: u8 = 2;

const STRUCTURAL: [&str; 11] = [
    "nth-child",
    "nth-last-child",
    "nth-of-type",
    "nth-last-of-type",
    "first-child",
    "last-child",
    "only-child",
    "first-of-type",
    "last-of-type",
    "only-of-type",
    "empty",
];

/// Pseudo-classes no attribute write can flip. Every other one may read an
/// attribute (`:checked`, `:disabled`, `:link`, `:required`, `:lang()`,
/// ...); which attributes each reads is `InvalidationIndex::state_reads`, and
/// an attribute write consults the ones that read it.
const NOT_ATTRIBUTE_STATE: [&str; 9] =
    ["hover", "active", "focus", "focus-within", "focus-visible", "root", "scope", "before", "after"];

/// Where the sheets' selectors name each class, id, attribute and
/// pseudo-class (see the module docs).
#[derive(Default, Debug)]
pub(crate) struct InvalidationIndex {
    pub(crate) classes: HashMap<String, u8>,
    pub(crate) ids: HashMap<String, u8>,
    /// Lowercased attribute names.
    pub(crate) attributes: HashMap<String, u8>,
    /// STYLE-PAINT-CHECK: every attribute selector on `style`, its text inside the brackets
    /// (`style*=--material-icon`). An inline style write changes which rules match only if one of
    /// these passes on one side of it and not the other.
    pub(crate) style_tests: Vec<String>,
    /// Some `style` attribute selector these cannot test (a namespace prefix): any write may.
    pub(crate) style_tests_unsure: bool,
    /// STYLE-PAINT-CHECK: what each custom property's uses in these sheets read.
    pub(crate) var_uses: std::rc::Rc<crate::style_paint_check::VarUses>,
    /// IDLE-RELAYOUT F3: some rule names `:defined` (a text test: any mention counts).
    pub(crate) defined: bool,
    /// Lowercased pseudo-class names, without the colon.
    pub(crate) pseudos: HashMap<String, u8>,
    /// Some rule reads position among siblings: a structural pseudo-class
    /// or a `+`/`~` combinator. An insert or a remove can then restyle the
    /// parent's other children.
    pub(crate) positional: bool,
    /// The compounds (tag, classes, id and attribute selectors only, pseudo-classes dropped, parsed once) that a
    /// positional rule reads position for: the compound that carries a structural pseudo-class, and
    /// the one right of a `+` or `~`. An insert or remove restyles a sibling only if one matches it
    /// (POSITIONAL-SCOPE), and, when the rule's left side is a child combinator (`.sx > a ~ a`), only
    /// among the children of a parent that matches that compound (POSITIONAL-PARENT).
    pub(crate) positional_targets: Vec<PositionalTarget>,
    /// Some positional rule the index cannot place (inside `:has()`, or a complex `:is()` member):
    /// every sibling may change.
    pub(crate) positional_any: bool,
    /// Some rule uses `:has()`: a structure change can restyle ancestors.
    pub(crate) has: bool,
    /// One entry per `:has()` argument: the compound that carries it and
    /// the tokens that argument names. A write under one of the compound's
    /// elements, or to a token the argument names, restyles that element
    /// as its place says (LAT6, HAS-SCOPE).
    pub(crate) has_subjects: Vec<HasSubject>,
    /// Some `:has()` the index cannot scope: it sits where the index places
    /// nothing (inside another `:has()`, or in a shadow pseudo or an
    /// unparsed selector). Every write `has` covers is then full.
    pub(crate) has_anywhere: bool,
    /// The compound (plain, and where it sits) whose `:has()` arguments
    /// `note_compound` is reading; none outside a placeable one.
    has_compound: Option<(String, u8)>,
    /// Collects the tokens of the `:has()` argument being read.
    has_tokens: Option<Vec<(char, String)>>,
    /// The compounds that carry `:empty` (tag, classes, id and attributes only), parsed once: a child-list change
    /// restyles the parent for the `:empty` rules only if the parent matches one (EMPTY-MATCH).
    pub(crate) empty_targets: Vec<Carrier>,
    /// Some `:empty` the index cannot place (inside a complex `:is()` member, `:has()`, or an unparsed
    /// selector): every parent may change.
    pub(crate) empty_any: bool,
    /// C2X-ROOT-CLASS-PAINT: the classes some rule names while declaring more than paint
    /// ([`PAINT_DECLARATIONS`]), or noted with no declarations to read (`note_selector`). A class
    /// the sheets name only in rules that declare paint can switch nothing but paint.
    pub(crate) layout_classes: HashSet<String>,
    /// Whether the rule being noted declares paint properties only (`note_rule`).
    paint_rule: bool,
    /// How many complex selectors deep `note_complex` is: 0 for a rule's own members.
    depth: u32,
}

#[cfg(test)]
thread_local! {
    /// Tests: every class is paint only (`paint_only_class`), to reach the frame's style compare
    /// with a write that is not.
    static TRUST_PAINT_CLASSES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Tests: [`TRUST_PAINT_CLASSES`] on this thread. Gated as its one caller is
/// (`root_class_paint_tests`, headless only), so a plain test build has no unused helper.
#[cfg(all(test, feature = "headless"))]
pub(crate) fn trust_paint_classes_for_test(on: bool) {
    TRUST_PAINT_CLASSES.with(|t| t.set(on));
}

/// #1825 R2: whether a declaration value calls `attr()` on the `class` attribute (`attr(class)`,
/// `attr( CLASS string)`, any case).
pub(crate) fn reads_class_attribute(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.match_indices("attr(").any(|(at, call)| {
        let name: String = lower[at + call.len()..]
            .trim_start()
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            .collect();
        name == "class"
    })
}

/// C2X-ROOT-CLASS-PAINT: properties a change of which moves no box and builds no other box (the
/// colours of the inline style's paint list, `PAINT_STYLE_PROPERTIES` in the bindings, without
/// `opacity`, which makes a stacking context).
pub(crate) const PAINT_DECLARATIONS: &[&str] = &[
    "color",
    "background-color",
    "border-color",
    "border-top-color",
    "border-right-color",
    "border-bottom-color",
    "border-left-color",
    "outline-color",
    "text-decoration-color",
    "caret-color",
];

/// One `:has()` argument and the compound that carries it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HasSubject {
    /// The carrying compound as tag, classes, id and attribute selectors
    /// only (every pseudo-class dropped: a wider match).
    pub(crate) compound: String,
    /// Where the compound sits: `SUBJECT`, `ANCESTOR` or `SIBLING`.
    pub(crate) at: u8,
    /// The classes (`.`), ids (`#`), attributes (`[`, lowercased) and
    /// pseudo-classes (`:`) the argument names.
    pub(crate) tokens: Vec<(char, String)>,
    /// The argument starts with `+` or `~`: the subject is an earlier
    /// sibling of the written node or of one of its ancestors, not an
    /// ancestor. `'+'` reaches the one before, `'~'` any before.
    pub(crate) beside: Option<char>,
}

/// A compound (tag, classes, id and attributes) parsed once, when the index is built, so a mutation
/// matches it without parsing.
#[derive(Clone)]
pub(crate) struct Carrier {
    text: String,
    parsed: super::AncestorCompound,
}

impl std::fmt::Debug for Carrier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl Carrier {
    /// Whether `node` carries what the compound needs. Anything but an element does (conservative).
    fn matches(&self, node: &Rc<Node>) -> bool {
        match &node.node_type {
            rustkit_dom::NodeType::Element { tag_name, attributes, .. } => {
                let classes = super::element_classes(attributes);
                self.parsed.matches_carried(tag_name, &classes, attributes.get("id"), Some(attributes))
            }
            _ => true,
        }
    }
}

/// A compound a positional rule reads position for, and the parent compound its left side requires (the
/// `.sx` of `.sx > :not([hidden]) ~ :not([hidden])`), if it has one.
#[derive(Debug, Clone)]
pub(crate) struct PositionalTarget {
    target: Carrier,
    parent: Option<Carrier>,
    /// `FROM_START`, `FROM_END` or both: which siblings of a new node can read it.
    reads: u8,
}

impl PositionalTarget {
    /// Whether an insert or remove under `parent` can change what a rule reads of `sibling`, when the change
    /// is on the side(s) `moved` names.
    fn matches(&self, parent: &Rc<Node>, sibling: &Rc<Node>, moved: u8) -> bool {
        self.reads & moved != 0
            && self.parent.as_ref().map_or(true, |p| p.matches(parent))
            && self.target.matches(sibling)
    }
}

/// Which way a compound reads position: by the structural pseudo-classes it names.
fn compound_reads(compound: &str) -> u8 {
    let lower = compound.to_ascii_lowercase();
    let names = |list: &[&str]| list.iter().any(|name| lower.contains(&format!(":{name}")));
    let both = names(&["only-child", "only-of-type"]);
    let start = names(&["first-child", "nth-child", "first-of-type", "nth-of-type"]);
    let end = names(&["last-child", "nth-last-child", "last-of-type", "nth-last-of-type"]);
    (if start || both { FROM_START } else { 0 }) | (if end || both { FROM_END } else { 0 })
}

/// File a positional target (and its parent compound) in `list`, once.
fn push_positional(list: &mut Vec<PositionalTarget>, compound: &str, parent: Option<&str>, reads: u8) {
    let carrier = |c: &str| {
        let text = plain_compound(c);
        let parsed = super::AncestorCompound::parse(&text);
        Carrier { text, parsed }
    };
    let (target, parent) = (carrier(compound), parent.map(carrier));
    let same = |t: &PositionalTarget| {
        t.target.text == target.text && t.parent.as_ref().map(|p| &p.text) == parent.as_ref().map(|p| &p.text)
    };
    match list.iter_mut().find(|t| same(t)) {
        Some(known) => known.reads |= reads,
        None => list.push(PositionalTarget { target, parent, reads }),
    }
}

/// File the plain form of `compound` in `list`, once.
fn push_carrier(list: &mut Vec<Carrier>, compound: &str) {
    let text = plain_compound(compound);
    if !list.iter().any(|c| c.text == text) {
        let parsed = super::AncestorCompound::parse(&text);
        list.push(Carrier { text, parsed });
    }
}

impl InvalidationIndex {
    /// STYLE-PAINT-CHECK: whether an inline style write from `old` to `new` (`None`: absent) can
    /// change which of the index's rules match: a `style` attribute selector passes on one side
    /// and not the other. A `:has()` is not asked here (its own paths place it).
    pub(crate) fn style_write_rematches(&self, old: Option<&str>, new: Option<&str>) -> bool {
        self.style_tests_unsure
            || self.style_tests.iter().any(|test| style_test_passes(test, old) != style_test_passes(test, new))
    }

    /// Add what `part` (the index of later rules) records, as noting its
    /// rules after these would.
    pub(crate) fn append(&mut self, part: &InvalidationIndex) {
        for (into, from) in [
            (&mut self.classes, &part.classes),
            (&mut self.ids, &part.ids),
            (&mut self.attributes, &part.attributes),
            (&mut self.pseudos, &part.pseudos),
        ] {
            for (name, flags) in from {
                *into.entry(name.clone()).or_default() |= flags;
            }
        }
        self.positional |= part.positional;
        for t in &part.positional_targets {
            let same = |known: &&mut PositionalTarget| {
                known.target.text == t.target.text
                    && known.parent.as_ref().map(|p| &p.text) == t.parent.as_ref().map(|p| &p.text)
            };
            match self.positional_targets.iter_mut().find(same) {
                Some(known) => known.reads |= t.reads,
                None => self.positional_targets.push(t.clone()),
            }
        }
        self.positional_any |= part.positional_any;
        self.has |= part.has;
        self.has_subjects.extend(part.has_subjects.iter().cloned());
        self.has_anywhere |= part.has_anywhere;
        for c in &part.empty_targets {
            if !self.empty_targets.iter().any(|known| known.text == c.text) {
                self.empty_targets.push(c.clone());
            }
        }
        self.empty_any |= part.empty_any;
        self.layout_classes.extend(part.layout_classes.iter().cloned());
        self.defined |= part.defined;
        self.style_tests_unsure |= part.style_tests_unsure;
        self.style_tests.extend(part.style_tests.iter().cloned());
        // `var_uses` is not merged: it follows declarations, which a part (keyed on selectors)
        // does not, so `rule_index_from_parts` takes it from its own per-sheet cache, keyed on
        // declarations (VAR-USES-PER-SHEET).
    }

    /// Record one rule: its selector, and whether its declarations (`(property, value)`, lowercased
    /// or not) are paint properties only ([`PAINT_DECLARATIONS`]; none at all counts as paint).
    /// #1825 R2: a declaration that reads the `class` attribute (`content: attr(class)`, or a custom
    /// property holding it, which the element's subtree inherits) makes the rule's subject read
    /// `class` as a `[class]` selector would: any class write restyles it, and no class is paint only.
    pub(crate) fn note_rule<'a>(&mut self, selector: &str, declarations: impl IntoIterator<Item = (&'a str, &'a str)>) {
        let mut paint = true;
        let mut reads_class = 0;
        for (property, value) in declarations {
            paint &= PAINT_DECLARATIONS.iter().any(|p| property.trim().eq_ignore_ascii_case(p));
            if reads_class_attribute(value) {
                reads_class |= if property.trim_start().starts_with("--") { SUBJECT | ANCESTOR } else { SUBJECT };
            }
        }
        self.paint_rule = paint;
        self.note_selector(selector);
        self.paint_rule = false;
        if reads_class != 0 {
            *self.attributes.entry("class".to_string()).or_default() |= reads_class;
        }
    }

    /// C2X-ROOT-CLASS-PAINT: whether a change of class `name` on an element can switch only
    /// paint: every rule naming it declares paint properties only, no selector reads the `class`
    /// attribute (`[class*=..]` matches any name), and the index places the class (not inside a
    /// `:has()` or where it cannot place it).
    pub(crate) fn paint_only_class(&self, name: &str) -> bool {
        #[cfg(test)]
        if TRUST_PAINT_CLASSES.with(std::cell::Cell::get) {
            return true;
        }
        !self.layout_classes.contains(name)
            && !self.attributes.contains_key("class")
            && self.classes.get(name).copied().unwrap_or(0) & (ANYWHERE | IN_HAS) == 0
    }

    /// Record one rule's selector (a list).
    pub(crate) fn note_selector(&mut self, selector: &str) {
        for member in SelectorMatcher::split_top_level_commas(selector) {
            self.note_complex(member.trim(), None, false);
        }
    }

    /// One complex selector. `forced` places every token in it (`ANYWHERE`
    /// inside `:has()`); `outer_positional` is the flag of the selector it
    /// is a member of.
    fn note_complex(&mut self, member: &str, forced: Option<u8>, outer_positional: bool) {
        let tokens = SelectorMatcher.tokenize_selector(member);
        let bare = unquoted(member);
        let count = |c: char| bare.matches(c).count();
        let balanced = count('(') == count(')') && count('[') == count(']');
        let well_formed = tokens.last().is_some_and(|(_, combinator)| combinator.is_empty());
        if !balanced || !well_formed || member.contains('&') {
            // Unparsed, or nesting the sheet parser left in: place nothing.
            self.empty_any |= member.to_ascii_lowercase().contains(":empty");
            self.depth += 1;
            self.note_compound(member, ANYWHERE, false);
            self.depth -= 1;
            return;
        }
        let own_positional = tokens.iter().any(|(_, c)| c == "+" || c == "~")
            || STRUCTURAL.iter().any(|name| member.contains(&format!(":{name}")));
        let positional = outer_positional || own_positional;
        self.positional |= positional;
        let rule_level = self.depth == 0 && forced.is_none() && !outer_positional;
        if !rule_level && member.to_ascii_lowercase().contains(":empty") {
            // An `:empty` inside a `:has()` or a list member: not placed, so any parent may change.
            self.empty_any = true;
        }
        if own_positional && !rule_level {
            // A position read inside a `:has()` or a list member: not placed, so any sibling may change.
            self.positional_any = true;
        }
        for (i, (compound, combinator)) in tokens.iter().enumerate() {
            let lower = compound.to_ascii_lowercase();
            if rule_level && lower.contains(":empty") {
                push_carrier(&mut self.empty_targets, compound);
            }
            // `:empty` reads the element's own children, not its place among siblings.
            if rule_level
                && (STRUCTURAL.iter().any(|name| *name != "empty" && lower.contains(&format!(":{name}")))
                    || (i > 0 && matches!(tokens[i - 1].1.as_str(), "+" | "~")))
            {
                // The first compound of the `+`/`~` chain the target ends: a `>` before it names the parent.
                let beside = |j: usize| matches!(tokens[j - 1].1.as_str(), "+" | "~");
                let first = (0..=i).rev().find(|&j| j == 0 || !beside(j)).unwrap_or(0);
                let parent = (first > 0 && tokens[first - 1].1 == ">").then(|| tokens[first - 1].0.as_str());
                // A `+`/`~` target counts from the start; so does each pseudo-class in the chain up to it
                // (`.a:nth-last-child(2) + .b` also reads from the end).
                let own = if i > first { FROM_START } else { 0 };
                let reads = tokens[first..=i].iter().fold(own, |acc, (c, _)| acc | compound_reads(c));
                push_positional(&mut self.positional_targets, compound, parent, reads);
            }
            let at = forced.unwrap_or(match combinator.as_str() {
                "" => SUBJECT,
                " " | ">" => ANCESTOR,
                "+" | "~" => SIBLING,
                _ => ANYWHERE,
            });
            let carries_has = compound.to_ascii_lowercase().contains(":has(");
            let outer = self.has_compound.take();
            if carries_has {
                match forced.is_none() && at != ANYWHERE {
                    true => self.has_compound = Some((plain_compound(compound), at)),
                    false => self.has_anywhere = true,
                }
            }
            self.depth += 1;
            self.note_compound(compound, at, positional);
            self.depth -= 1;
            self.has_compound = outer;
        }
    }

    /// File every class, id, attribute and pseudo-class of `compound` at
    /// `at`, looking into functional pseudo-class arguments.
    fn note_compound(&mut self, compound: &str, at: u8, positional: bool) {
        let flags = at | if positional { POSITIONAL } else { 0 };
        let chars: Vec<char> = compound.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            match chars[i] {
                '.' | '#' => {
                    let start = i + 1;
                    i = ident_end(&chars, start);
                    let name: String = chars[start..i].iter().collect();
                    if name.is_empty() {
                        continue;
                    }
                    let kind = chars[start - 1];
                    let name = css_ident(&name).into_owned();
                    self.in_has_argument(at, kind, &name);
                    if kind == '.' {
                        if !self.paint_rule {
                            self.layout_classes.insert(name.clone());
                        }
                        *self.classes.entry(name).or_default() |= flags;
                    } else {
                        *self.ids.entry(name).or_default() |= flags;
                    }
                }
                '[' => {
                    let start = i + 1;
                    let end = block_end(&chars, i, '[', ']');
                    let inner: String = chars[start..end.min(chars.len())].iter().collect();
                    let name =
                        inner.split(['=', '~', '^', '$', '*', ']']).next().unwrap_or("").trim().trim_end_matches('|');
                    let name = name.rsplit('|').next().unwrap_or(name);
                    if !name.is_empty() {
                        let lower = css_ident(name).to_ascii_lowercase();
                        if lower == "style" {
                            if inner.contains('|') && SelectorMatcher::attr_selector_name(&inner).contains('|') {
                                self.style_tests_unsure = true;
                            } else {
                                self.style_tests.push(inner.trim().to_string());
                            }
                        }
                        self.in_has_argument(at, '[', &lower);
                        *self.attributes.entry(lower).or_default() |= flags;
                    }
                    i = end + 1;
                }
                ':' => {
                    let element = chars.get(i + 1) == Some(&':');
                    let start = i + if element { 2 } else { 1 };
                    i = ident_end(&chars, start);
                    let name = chars[start..i].iter().collect::<String>().to_ascii_lowercase();
                    let argument = (chars.get(i) == Some(&'(')).then(|| {
                        let end = block_end(&chars, i, '(', ')');
                        let argument: String = chars[i + 1..end.min(chars.len())].iter().collect();
                        i = end + 1;
                        argument
                    });
                    if element {
                        // `::slotted(x)`, `::part(x)`, `::cue(x)`: shadow
                        // and media trees the index does not see.
                        if let Some(argument) = argument {
                            self.note_compound(&argument, ANYWHERE, positional);
                        }
                        continue;
                    }
                    match (name.as_str(), argument) {
                        (list, Some(argument)) if SAME_ELEMENT_LISTS.contains(&list) => {
                            for member in SelectorMatcher::split_top_level_commas(&argument) {
                                let member = member.trim();
                                let simple = SelectorMatcher.tokenize_selector(member).len() <= 1;
                                match (simple, at) {
                                    (true, _) => self.note_compound(member, at, positional),
                                    // A complex member of the subject's own
                                    // list has the subject as its subject:
                                    // its tokens place as a rule's would
                                    // (`.dark` of `.x:is(.dark *)` is an
                                    // ancestor). Left of a combinator, or
                                    // forced, its tokens place nowhere.
                                    (false, SUBJECT) => self.note_complex(member, None, positional),
                                    (false, _) => self.note_complex(member, Some(ANYWHERE), positional),
                                }
                            }
                        }
                        ("has", argument) => {
                            self.has = true;
                            let carrier = self.has_compound.clone();
                            for member in SelectorMatcher::split_top_level_commas(&argument.unwrap_or_default()) {
                                let member = member.trim();
                                // `:has(+ .x)` / `:has(~ .x)`: the subject is an
                                // earlier sibling, not an ancestor.
                                let beside = member.chars().next().filter(|c| matches!(c, '+' | '~'));
                                let member = member.trim_start_matches(['>', '+', '~']).trim();
                                // `:has(+ a + b)`: a write to `b` is two or more
                                // siblings after the subject, so any earlier
                                // sibling can be it.
                                let goes_on = SelectorMatcher
                                    .tokenize_selector(member)
                                    .iter()
                                    .any(|(_, combinator)| matches!(combinator.trim(), "+" | "~"));
                                let beside = if goes_on { beside.map(|_| '~') } else { beside };
                                self.has_tokens = carrier.is_some().then(Vec::new);
                                self.note_complex(member, Some(IN_HAS), false);
                                if let (Some((compound, at)), Some(tokens)) = (&carrier, self.has_tokens.take()) {
                                    self.has_subjects.push(HasSubject {
                                        compound: compound.clone(),
                                        at: *at,
                                        tokens,
                                        beside,
                                    });
                                }
                            }
                        }
                        ("nth-child" | "nth-last-child", Some(argument)) => {
                            self.in_has_argument(at, ':', &name);
                            *self.pseudos.entry(name).or_default() |= flags;
                            if let Some((_, of)) = argument.split_once(" of ") {
                                self.note_selector_anywhere(of);
                            }
                        }
                        ("host" | "host-context", Some(argument)) => {
                            *self.pseudos.entry(name).or_default() |= ANYWHERE;
                            self.note_selector_anywhere(&argument);
                        }
                        // `:lang(en)`, `:dir(rtl)`, `:nth-of-type(2n)`: the
                        // argument is no selector.
                        _ => {
                            self.in_has_argument(at, ':', &name);
                            *self.pseudos.entry(name).or_default() |= flags;
                        }
                    }
                }
                _ => i += 1,
            }
        }
    }

    /// A token of a `:has()` argument being read, for the subject it scopes.
    fn in_has_argument(&mut self, at: u8, kind: char, name: &str) {
        if at & IN_HAS != 0 {
            if let Some(tokens) = &mut self.has_tokens {
                tokens.push((kind, name.to_string()));
            }
        }
    }

    fn note_selector_anywhere(&mut self, list: &str) {
        for member in SelectorMatcher::split_top_level_commas(list) {
            self.note_complex(member.trim(), Some(ANYWHERE), false);
        }
    }

    /// Where the pseudo-classes an attribute write can flip are read: the union over every pseudo-class
    /// outside [`NOT_ATTRIBUTE_STATE`] and the structural ones. `only` names the attribute written (lowercased):
    /// then only the pseudo-classes it can flip count ([`state_reads`]); `None` is every one (a form value).
    fn attribute_state_flags(&self, only: Option<&str>) -> u8 {
        self.pseudos
            .iter()
            .filter(|(name, _)| !NOT_ATTRIBUTE_STATE.contains(&name.as_str()) && !STRUCTURAL.contains(&name.as_str()))
            .filter(|(name, _)| only.map_or(true, |attr| state_reads(name, attr)))
            .fold(0, |acc, (_, flags)| acc | flags)
    }
}

/// Whether writing attribute `attr` (lowercased) can flip pseudo-class `name`. A pseudo-class this does not
/// know reads every attribute (a wider set, never a missed one).
fn state_reads(name: &str, attr: &str) -> bool {
    let reads: &[&str] = match name {
        "disabled" | "enabled" => &["disabled"],
        "checked" => &["checked", "selected", "type", "name"],
        "default" => &["checked", "selected", "type", "form"],
        "indeterminate" => &["type", "value", "name", "checked"],
        "required" | "optional" => &["required", "type"],
        "read-only" | "read-write" => &["readonly", "disabled", "contenteditable", "type"],
        "placeholder-shown" => &["placeholder", "value", "type"],
        "open" | "modal" => &["open"],
        "popover-open" => &["popover", "open"],
        "link" | "any-link" | "visited" => &["href"],
        "lang" => &["lang", "xml:lang"],
        "dir" => &["dir"],
        _ => return true,
    };
    reads.contains(&attr)
}

/// `compound` with every pseudo-class and pseudo-element (and its
/// argument) dropped: the tag, classes, id and attribute selectors, which
/// an element must carry for the compound to match it.
fn plain_compound(compound: &str) -> String {
    let chars: Vec<char> = compound.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            ':' => {
                let start = if chars.get(i + 1) == Some(&':') { i + 2 } else { i + 1 };
                i = ident_end(&chars, start);
                if chars.get(i) == Some(&'(') {
                    i = block_end(&chars, i, '(', ')') + 1;
                }
            }
            '[' => {
                let end = block_end(&chars, i, '[', ']').min(chars.len() - 1);
                out.extend(&chars[i..=end]);
                i = end + 1;
            }
            '\\' => {
                out.extend(chars[i..(i + 2).min(chars.len())].iter());
                i += 2;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

/// `text` without its quoted strings, for counting brackets.
fn unquoted(text: &str) -> String {
    let mut quote = None;
    text.chars()
        .filter(|&c| match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
                false
            }
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                false
            }
            None => true,
        })
        .collect()
}

/// The end of the identifier starting at `start` (escapes included).
fn ident_end(chars: &[char], start: usize) -> usize {
    let mut i = start;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 2,
            c if c.is_alphanumeric() || c == '-' || c == '_' || !c.is_ascii() => i += 1,
            _ => break,
        }
    }
    i.min(chars.len())
}

/// The index of the `close` matching the `open` at `at` (quotes and
/// nesting respected), or the end.
fn block_end(chars: &[char], at: usize, open: char, close: char) -> usize {
    let mut depth = 0usize;
    let mut quote = None;
    let mut i = at;
    while i < chars.len() {
        let c = chars[i];
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) if c == '\\' => i += 1,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '\\' => i += 1,
            None if c == open => depth += 1,
            None if c == close => {
                depth -= 1;
                if depth == 0 {
                    return i;
                }
            }
            None => {}
        }
        i += 1;
    }
    chars.len()
}

/// Recompute this element's cascade.
pub(crate) const STYLE: u8 = 1;
/// Recompute every descendant's cascade.
pub(crate) const SUBTREE_STYLE: u8 = 2;
/// Rebuild the element's boxes (its children changed, or an attribute that
/// decides box generation).
pub(crate) const BOX: u8 = 4;
/// Geometry may change.
pub(crate) const LAYOUT: u8 = 8;
/// A candidate for paint-only: decided after the restyle.
pub(crate) const PAINT: u8 = 16;
/// C2X-ROOT-CLASS-PAINT: the sheets say only paint can change here and under `SUBTREE_STYLE`
/// (a class whose rules declare paint only, [`InvalidationIndex::paint_only_class`]). The root
/// element and body take it too: the script short path builds without a layout.
pub(crate) const PAINT_DECLARED: u8 = 32;

/// What one flush of script DOM writes could invalidate, by raw NodeId.
/// Only connected nodes are kept.
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub(crate) struct DirtySet {
    pub(crate) nodes: HashMap<usize, u8>,
    /// #1825 R2: the nodes some write marked as [`DirtySet::mark`] does, not as a paint-only class
    /// write: their `PAINT_DECLARED` does not cover every change to them.
    pub(crate) undeclared: HashSet<usize>,
    /// Why only a full restyle covers the writes, if so.
    pub(crate) full: Option<&'static str>,
    /// For `full == root_or_body`: the first write that did it, as `tag:kind:attribute` (shapes
    /// only: no value, no page text), so a hand-test log names the write.
    pub(crate) root_write: Option<String>,
    /// For a child-list `root_write`: which way it was, `a` a `:has()` subject on html or body, `b` an
    /// `:empty` rule, `c` a write that replaced the children (shapes only, for the hand-test log).
    pub(crate) full_path: Option<&'static str>,
    /// The index in the log of the record being placed, for `root_write`.
    at: usize,
    /// The record `mark` found a root or body change in, and the child-list path being placed then.
    root_at: Option<(usize, &'static str, Option<&'static str>)>,
    /// The child-list path `child_list` is placing marks for.
    path: Option<&'static str>,
}

/// Past this many dirty nodes the set stops growing and is full.
const MAX_DIRTY_NODES: usize = 1 << 16;

impl DirtySet {
    /// A set that covers everything, for `reason`.
    pub(crate) fn full(reason: &'static str) -> Self {
        DirtySet {
            nodes: HashMap::new(),
            undeclared: HashSet::new(),
            full: Some(reason),
            root_write: None,
            full_path: None,
            at: 0,
            root_at: None,
            path: None,
        }
    }

    /// `full` or `subtree`: the path an incremental restyle would take.
    pub(crate) fn would_path(&self) -> &'static str {
        if self.full.is_some() {
            "full"
        } else {
            "subtree"
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn bits(&self, node: usize) -> u8 {
        self.nodes.get(&node).copied().unwrap_or(0)
    }

    /// Whether a restyle of this set would recompute `node`'s style: full,
    /// `STYLE` on it, or `SUBTREE_STYLE` on an ancestor.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn covers_style(&self, node: &Rc<Node>) -> bool {
        if self.full.is_some() || self.bits(node.id.raw()) & STYLE != 0 {
            return true;
        }
        let mut at = node.parent();
        while let Some(parent) = at {
            if self.bits(parent.id.raw()) & SUBTREE_STYLE != 0 {
                return true;
            }
            at = parent.parent();
        }
        false
    }

    fn set_full(&mut self, reason: &'static str) {
        self.full.get_or_insert(reason);
    }

    fn mark(&mut self, node: &Rc<Node>, bits: u8) {
        if self.full.is_some() {
            return;
        }
        if let (true, Some(tag @ ("html" | "body"))) = (bits & (STYLE | SUBTREE_STYLE) != 0, node.tag_name()) {
            // Root and body changes take the full path (note §3.3).
            self.set_full("root_or_body");
            self.root_at.get_or_insert((self.at, if tag == "html" { "html" } else { "body" }, self.path));
            return;
        }
        if self.nodes.len() >= MAX_DIRTY_NODES {
            self.set_full("too_many_nodes");
            return;
        }
        *self.nodes.entry(node.id.raw()).or_default() |= bits;
        self.undeclared.insert(node.id.raw());
    }

    /// C2X-ROOT-CLASS-PAINT: [`DirtySet::mark`] for a change the sheets say is paint only, the
    /// root element and body included.
    fn mark_declared(&mut self, node: &Rc<Node>, bits: u8) {
        if self.full.is_some() {
            return;
        }
        if self.nodes.len() >= MAX_DIRTY_NODES {
            self.set_full("too_many_nodes");
            return;
        }
        *self.nodes.entry(node.id.raw()).or_default() |= bits | STYLE | PAINT | PAINT_DECLARED;
    }

    /// [`DirtySet::apply`] for a paint-only class (`flags` without `ANYWHERE` or `IN_HAS`).
    fn apply_declared(&mut self, node: &Rc<Node>, flags: u8) {
        if flags & SUBJECT != 0 {
            self.mark_declared(node, 0);
        }
        if flags & ANCESTOR != 0 {
            self.mark_declared(node, SUBTREE_STYLE);
        }
        if flags & SIBLING != 0 {
            let mut next = node.next_sibling();
            while let Some(sibling) = next {
                if sibling.is_element() {
                    self.mark_declared(&sibling, SUBTREE_STYLE);
                }
                next = sibling.next_sibling();
            }
        }
    }

    /// Restyle what `flags` (an [`InvalidationIndex`] entry) says a change
    /// to a token on `node` can reach.
    fn apply(&mut self, index: &InvalidationIndex, node: &Rc<Node>, flags: u8) {
        self.apply_token(index, node, flags, None);
    }

    /// [`Self::apply`] for a write to one named token (`kind` as in
    /// [`HasSubject::tokens`]): only the `:has()` arguments that name it can
    /// change. Without one, any argument may.
    fn apply_token(&mut self, index: &InvalidationIndex, node: &Rc<Node>, flags: u8, token: Option<(char, &str)>) {
        if flags & ANYWHERE != 0 {
            self.set_full("anywhere");
        }
        if flags & IN_HAS != 0 {
            self.has_subjects_from(index, node, token, false);
        }
        if flags & SUBJECT != 0 {
            self.mark(node, STYLE);
        }
        if flags & ANCESTOR != 0 {
            self.mark(node, SUBTREE_STYLE);
        }
        if flags & SIBLING != 0 {
            let mut next = node.next_sibling();
            while let Some(sibling) = next {
                if sibling.is_element() {
                    self.mark(&sibling, STYLE | SUBTREE_STYLE);
                }
                next = sibling.next_sibling();
            }
        }
    }

    /// The `:has()` subjects a change at `node` can reach, restyled as their
    /// places say (LAT6, HAS-SCOPE): the ancestors above it (`inside`: from
    /// `node` itself, whose children were added or taken away) and, for an
    /// argument that starts with `+` or `~`, the earlier siblings of `node`
    /// and of each ancestor (`inside`: and `node`'s children). Only the
    /// arguments that name `token` are read; without one, every argument.
    /// Root and body are the full path (`mark`).
    fn has_subjects_from(
        &mut self,
        index: &InvalidationIndex,
        node: &Rc<Node>,
        token: Option<(char, &str)>,
        inside: bool,
    ) {
        if index.has_anywhere {
            self.set_full("has");
            return;
        }
        let named = |s: &&HasSubject| {
            token.map_or(true, |(kind, name)| s.tokens.iter().any(|(k, n)| *k == kind && n == name))
        };
        let parse = |s: &HasSubject| (super::AncestorCompound::parse(&s.compound), s.at, s.beside);
        let (beside, above): (Vec<_>, Vec<_>) =
            index.has_subjects.iter().filter(named).map(parse).partition(|(_, _, beside)| beside.is_some());
        // `general` skips the `+` arguments: only the sibling just before reaches them.
        let restyle = |this: &mut Self, at: &Rc<Node>, subjects: &[Subject], general: bool| {
            if let rustkit_dom::NodeType::Element { tag_name, attributes, .. } = &at.node_type {
                let classes = super::element_classes(attributes);
                for (compound, place, beside) in subjects {
                    if general && *beside == Some('+') {
                        continue;
                    }
                    if compound.matches_carried(tag_name, &classes, attributes.get("id"), Some(attributes)) {
                        this.apply(index, at, *place);
                    }
                }
            }
        };
        let mut at = if inside { Some(node.clone()) } else { node.parent() };
        while let Some(up) = at {
            if self.full.is_some() {
                return;
            }
            restyle(self, &up, &above, false);
            at = up.parent();
        }
        if beside.is_empty() {
            return;
        }
        if inside {
            for child in node.children().iter().filter(|c| c.is_element()) {
                restyle(self, child, &beside, false);
            }
        }
        let mut level = Some(node.clone());
        while let Some(here) = level {
            let mut before = here.previous_sibling();
            let mut nearest = true;
            while let Some(sibling) = before {
                if self.full.is_some() {
                    return;
                }
                if sibling.is_element() {
                    restyle(self, &sibling, &beside, !nearest);
                    nearest = false;
                }
                before = sibling.previous_sibling();
            }
            level = here.parent();
        }
    }

    /// The set for one flush's writes (the note's §2 table). `index` is the
    /// rule index the view was last built with; without one, or past the
    /// log's cap, only a full restyle covers the writes.
    /// SHADOW-SCOPED-DIRTYSET: with `trees`, the shadow trees' indexes the last build kept, a
    /// write in a shadow scope is placed by its tree's rules; without them it is full.
    pub(crate) fn compute_in_trees(
        log: &MutationLog,
        document: &Document,
        index: Option<&InvalidationIndex>,
        trees: Option<&dyn TreeIndexes>,
    ) -> Self {
        if log.full {
            return Self::full("log_overflow");
        }
        let Some(index) = index else {
            return Self::full("no_index");
        };
        let mut set = DirtySet::default();
        let mut placed: HashMap<usize, Placed> = HashMap::new();
        let mut kept = KeptChildren::new(log, index);
        // #2950: hosts whose flat subtree a `Tree` record restyles and builds whole. A write inside
        // their shadow trees is covered (and a tree attached since the last build has no index).
        let rebuilt: HashSet<usize> =
            log.records.iter().filter(|r| r.kind == MutationKind::Tree).map(|r| r.node).collect();
        for (at, record) in log.records.iter().enumerate() {
            if set.full.is_some() {
                break;
            }
            set.at = at;
            let Some(node) = document.get_node(NodeId::new(record.node)) else {
                continue;
            };
            if !rebuilt.is_empty() && record.kind != MutationKind::Tree && in_rebuilt_tree(&node, &rebuilt) {
                continue;
            }
            // IDLE-RELAYOUT F3: a write to a tree not in the rendered document (a component
            // built before it is inserted, its shadow tree included) changes nothing laid out.
            if !is_connected(document, &node) {
                continue;
            }
            // SHADOW-SCOPED-DIRTYSET: in a shadow scope, the tree's own rules place the write,
            // and the host side's rules are asked for a write on a host or a slotted element.
            let inner = match in_shadow_scope(document, &node) {
                false => None,
                true => match trees.ok_or("shadow").and_then(|trees| set.shadow_scope(trees, document, &node, record)) {
                    Ok(inner) => inner,
                    Err(why) => {
                        set.set_full(why);
                        break;
                    }
                },
            };
            let index: &InvalidationIndex = inner.as_ref().map_or(index, |ix| &ix.reads.invalidation);
            match record.kind {
                MutationKind::Style => {
                    if is_sheet_owner(&node) {
                        set.set_full("sheet");
                    }
                    set.mark(&node, STYLE | PAINT);
                    // STYLE-PAINT-CHECK: the `style` rules restyle only when the write can change
                    // which of them match (an animation's record, no `attr`, has no old value).
                    let new = node.get_attribute("style");
                    if record.attr.is_none() || index.style_write_rematches(record.old.as_deref(), new.as_deref()) {
                        let style = index.attributes.get("style").copied().unwrap_or(0);
                        set.apply_token(index, &node, style, Some(('[', "style")));
                    }
                }
                MutationKind::Attribute => {
                    let name = record.attr.as_deref().unwrap_or("");
                    set.attribute(index, document, &node, name, record.old.as_deref());
                }
                MutationKind::Text => {
                    let Some(parent) = node.parent().filter(|p| p.is_element()) else {
                        continue;
                    };
                    if is_sheet_owner(&parent) {
                        set.set_full("sheet");
                    }
                    set.mark(&parent, LAYOUT);
                    set.apply_empty(index, &parent);
                }
                MutationKind::ChildList => {
                    let gone_sheet = record.old.is_some();
                    let at = (record.child, record.gap);
                    set.child_list(index, &node, at, gone_sheet, &mut placed, document, &mut kept);
                }
                // #2950: a shadow tree attached, or its sheets set: the host's flat subtree.
                MutationKind::Tree => set.mark(&node, STYLE | SUBTREE_STYLE | BOX | LAYOUT),
                MutationKind::FormValue => {
                    let bits = match record.attr.as_deref() {
                        Some("checked") => STYLE,
                        _ => STYLE | BOX | LAYOUT,
                    };
                    set.mark(&node, bits);
                    set.apply(index, &node, index.attribute_state_flags(None));
                    // An option's selectedness is drawn by its select (the
                    // label a drop-down shows, the rows a list box marks):
                    // the select's box is built again.
                    if node.tag_name().is_some_and(|t| t.eq_ignore_ascii_case("option")) {
                        let mut up = node.parent();
                        while let Some(p) = up {
                            match p.tag_name().map(|t| t.to_ascii_lowercase()).as_deref() {
                                Some("select") => {
                                    set.mark(&p, STYLE | BOX | LAYOUT);
                                    break;
                                }
                                Some("optgroup") => up = p.parent(),
                                _ => break,
                            }
                        }
                    }
                }
            }
        }
        for placed in placed.values() {
            set.siblings(index, placed);
        }
        if set.full.is_some() {
            set.nodes.clear();
        }
        if let (Some("root_or_body"), Some((at, tag, path))) = (set.full, set.root_at) {
            set.full_path = path;
            let record = &log.records[at];
            let kind = format!("{:?}", record.kind).to_ascii_lowercase();
            let attr = record.attr.as_deref().unwrap_or(if record.kind == MutationKind::Style { "style" } else { "-" });
            set.root_write = Some(format!("{tag}:{kind}:{attr}"));
        }
        set
    }

    fn attribute(&mut self, index: &InvalidationIndex, document: &Document, node: &Rc<Node>, name: &str, old: Option<&str>) {
        if is_sheet_owner(node) {
            self.set_full("sheet");
            return;
        }
        let read = |map: &HashMap<String, u8>, key: &str| map.get(key).copied().unwrap_or(0);
        // The index holds names lowercased; an SVG attribute keeps its case.
        let name = name.to_ascii_lowercase();
        self.apply_token(index, node, read(&index.attributes, &name), Some(('[', &name)));
        match name.as_str() {
            "class" => {
                let split = |v: Option<&str>| -> HashSet<String> {
                    v.unwrap_or("").split_ascii_whitespace().map(str::to_string).collect()
                };
                let (before, after) = (split(old), split(node.get_attribute("class")));
                // C2X-ROOT-CLASS-PAINT: on an HTML element of a document with no shadow trees
                // (whose sheets the index may not hold), a class whose rules declare paint only.
                let declared = matches!(&node.node_type, rustkit_dom::NodeType::Element { namespace, .. }
                        if namespace.is_empty() || namespace == "http://www.w3.org/1999/xhtml")
                    && !document.has_shadow_roots();
                // #1825 R2: one write is paint only when every class it adds or removes is; one
                // layout class makes the whole write a layout write.
                let changed: Vec<&String> = before.symmetric_difference(&after).collect();
                let declared = declared && changed.iter().all(|class| index.paint_only_class(class));
                for class in changed {
                    let flags = read(&index.classes, class);
                    if declared {
                        self.apply_declared(node, flags);
                    } else {
                        self.apply_token(index, node, flags, Some(('.', class)));
                    }
                }
            }
            "id" => {
                for id in [old, node.get_attribute("id")].into_iter().flatten() {
                    self.apply_token(index, node, read(&index.ids, id), Some(('#', id)));
                }
            }
            // No pseudo-class, presentational hint or box decision reads
            // these: only the selectors that name them.
            _ if name.starts_with("data-") || name.starts_with("aria-") => {}
            _ => {
                // A presentational hint, a UA rule (`[hidden]`, `<details
                // open>`) or a state pseudo-class that reads this name (`state_reads`).
                self.mark(node, STYLE | BOX);
                self.apply(index, node, index.attribute_state_flags(Some(name.as_str())));
                if matches!(name.as_str(), "lang" | "dir") {
                    self.mark(node, SUBTREE_STYLE);
                }
            }
        }
    }

    /// The `:empty` rules, if `parent` matches a compound that carries `:empty` (EMPTY-MATCH).
    fn apply_empty(&mut self, index: &InvalidationIndex, parent: &Rc<Node>) {
        let empty = index.pseudos.get("empty").copied().unwrap_or(0);
        if empty == 0 {
            return;
        }
        let named = index.empty_any || index.empty_targets.iter().any(|t| t.matches(parent));
        if named {
            self.apply(index, parent, empty);
        }
    }

    fn child_list(
        &mut self,
        index: &InvalidationIndex,
        parent: &Rc<Node>,
        (child, gap): (Option<usize>, Option<Gap>),
        removed_sheet: bool,
        placed: &mut HashMap<usize, Placed>,
        document: &Document,
        kept: &mut KeptChildren,
    ) {
        // The `:has()` subjects above the parent: an argument can match in
        // what was added or taken away.
        if index.has {
            self.path = Some("a");
            self.has_subjects_from(index, parent, None, true);
            self.path = None;
        }
        let child = child.and_then(|c| document.get_node(NodeId::new(c)));
        let replaced = child.is_none();
        let subtree = match &child {
            Some(c) => vec![c.clone()],
            None => parent.children(),
        };
        if removed_sheet || is_sheet_owner(parent) || subtree.iter().any(contains_sheet_owner) {
            self.set_full("sheet");
            return;
        }
        self.mark(parent, BOX | LAYOUT);
        self.path = replaced.then_some("c");
        if replaced && matches!(parent.tag_name(), Some("body")) {
            // Every child is new, so each is restyled on its own: a SUBTREE_STYLE mark on body is
            // the full path (BODY-CHILDLIST), and body's own style does not read its children.
            for new in parent.children().iter().filter(|c| c.is_element()) {
                self.mark(new, STYLE | SUBTREE_STYLE);
            }
        } else if replaced {
            // Every child is new.
            self.mark(parent, SUBTREE_STYLE);
        } else if let Some(child) =
            child.clone().filter(|c| c.is_element() && c.parent().is_some_and(|p| Rc::ptr_eq(&p, parent)))
        {
            self.mark(&child, STYLE | SUBTREE_STYLE);
        }
        self.path = None;
        // A text or comment node counts for no structural pseudo-class or sibling combinator.
        if index.positional && !replaced && child.as_ref().map_or(true, |c| c.is_element()) {
            let entry = placed.entry(parent.id.raw()).or_insert_with(|| Placed::new(parent));
            match (&child, gap) {
                // Left the parent: a remove, or the old side of a move.
                (Some(c), Some(gap)) => {
                    entry.gaps.push(gap.after);
                    entry.gone.insert(c.id.raw());
                }
                // Put under the parent, once.
                (Some(c), None)
                    if c.parent().is_some_and(|p| Rc::ptr_eq(&p, parent))
                        && !entry.added.iter().any(|a| Rc::ptr_eq(a, c)) =>
                {
                    entry.added.push(c.clone());
                }
                // Put under it and gone again by the end: its own gap record says where it left.
                _ => {}
            }
        }
        // `:empty` flips only when the parent had no child or has none: one this flush did not touch
        // was there before and still is (BODY-CHILDLIST b).
        self.path = Some("b");
        if !kept.keeps_a_child(parent) {
            self.apply_empty(index, parent);
        }
        self.path = None;
    }

    /// The parent's other element children, after a batch's inserts and removes under it: the ones
    /// a positional rule can read from where the new nodes sit (POSITIONAL-DIRECTION). A sibling after the
    /// first new node counts one more from the start; one before the last counts one more from the end.
    fn siblings(&mut self, index: &InvalidationIndex, placed: &Placed) {
        let elements: Vec<Rc<Node>> = placed.parent.children().into_iter().filter(|c| c.is_element()).collect();
        let added: HashSet<usize> = placed.added.iter().map(|a| a.id.raw()).collect();
        // Each change as a cut between element `i - 1` and `i`: a new node at `a` cuts at `a` (and `a + 1`,
        // as the siblings after it are the ones past it); a gap after element `k` cuts at `k + 1`.
        // `start`: the first sibling a start-counting rule can read; `end`: how many an end-counting one can.
        let (mut start, mut end, mut anywhere) = (usize::MAX, 0, false);
        for (i, element) in elements.iter().enumerate() {
            if added.contains(&element.id.raw()) {
                (start, end) = (start.min(i + 1), end.max(i));
            }
        }
        for after in &placed.gaps {
            // The element before the gap, still under the parent and still where it was.
            let at = match after {
                None => Some(0),
                Some(id) if added.contains(id) || placed.gone.contains(id) => None,
                Some(id) => elements.iter().position(|e| e.id.raw() == *id).map(|k| k + 1),
            };
            match at {
                Some(cut) => (start, end) = (start.min(cut), end.max(cut)),
                None => anywhere = true,
            }
        }
        for (i, sibling) in elements.iter().enumerate() {
            let moved = (if anywhere || i >= start { FROM_START } else { 0 })
                | (if anywhere || i < end { FROM_END } else { 0 });
            if moved != 0
                && (index.positional_any
                    || index.positional_targets.iter().any(|t| t.matches(&placed.parent, sibling, moved)))
            {
                self.mark(sibling, STYLE | SUBTREE_STYLE);
            }
        }
    }
}

/// BODY-CHILDLIST (b): which parents kept a child element this flush's child-list writes did not
/// touch, asked once per parent. Built only when a rule reads `:empty` (else it is never asked).
struct KeptChildren {
    /// Per parent: the children a record put there or took away; `usize::MAX` if a record replaced them all.
    touched: HashMap<usize, HashSet<usize>>,
    /// The parents already answered, with the answer.
    answered: HashMap<usize, bool>,
    enabled: bool,
}

impl KeptChildren {
    fn new(log: &MutationLog, index: &InvalidationIndex) -> Self {
        let enabled = index.pseudos.get("empty").copied().unwrap_or(0) != 0;
        let mut touched: HashMap<usize, HashSet<usize>> = HashMap::new();
        if enabled {
            for record in log.records.iter().filter(|r| r.kind == MutationKind::ChildList) {
                touched.entry(record.node).or_default().insert(record.child.unwrap_or(usize::MAX));
            }
        }
        Self { touched, answered: HashMap::new(), enabled }
    }

    /// Whether `parent` has an element child no record of the flush put there or took away.
    fn keeps_a_child(&mut self, parent: &Rc<Node>) -> bool {
        if !self.enabled {
            return false;
        }
        let id = parent.id.raw();
        if let Some(&known) = self.answered.get(&id) {
            return known;
        }
        let touched = self.touched.get(&id);
        let keeps = !touched.is_some_and(|t| t.contains(&usize::MAX))
            && parent.children().iter().any(|c| c.is_element() && !touched.is_some_and(|t| t.contains(&c.id.raw())));
        self.answered.insert(id, keeps);
        keeps
    }
}

/// What a batch's child-list writes did under one parent: the element children it put there (once each),
/// where its removes left from (the element before each gap), and which children left.
struct Placed {
    parent: Rc<Node>,
    added: Vec<Rc<Node>>,
    gaps: Vec<Option<usize>>,
    gone: HashSet<usize>,
}

impl Placed {
    fn new(parent: &Rc<Node>) -> Self {
        Self { parent: parent.clone(), added: Vec::new(), gaps: Vec::new(), gone: HashSet::new() }
    }
}

/// A `:has()` subject to look for: its compound, where it sits, and its argument's lead.
type Subject = (super::AncestorCompound, u8, Option<char>);

/// A `<style>` or `<link>`: a write to it changes the sheets themselves.
fn is_sheet_owner(node: &Rc<Node>) -> bool {
    matches!(node.tag_name().map(str::to_ascii_lowercase).as_deref(), Some("style" | "link"))
}

fn contains_sheet_owner(node: &Rc<Node>) -> bool {
    is_sheet_owner(node) || node.children().iter().any(contains_sheet_owner)
}

fn is_connected(document: &Document, node: &Rc<Node>) -> bool {
    let mut at = node.clone();
    loop {
        if Rc::ptr_eq(&at, document.root()) {
            return true;
        }
        // A shadow tree is in the document through its host.
        match at.parent().or_else(|| at.shadow_host()) {
            Some(parent) => at = parent,
            None => return false,
        }
    }
}

/// Whether the attribute selector `test` (the text inside `[...]`) passes on a `style` attribute
/// of `value` (`None`: absent).
pub(crate) fn style_test_passes(test: &str, value: Option<&str>) -> bool {
    let Some(value) = value else {
        return false;
    };
    match SelectorMatcher::attr_selector_test(test) {
        Some((op, wanted)) => SelectorMatcher::attr_test_passes(op, &wanted, value),
        None => true,
    }
}

/// SHADOW-SCOPED-DIRTYSET: the indexes of the shadow trees the last build met, by root.
pub(crate) trait TreeIndexes {
    /// The rule index of the tree's own sheets (the rules for its elements).
    fn inner(&self, root: &Rc<Node>) -> Option<Rc<crate::RuleIndex>>;
    /// The tokens the tree's host-side rules read: `:host(x)` and `:host-context(x)` arguments
    /// (on the host), `::slotted(x)` arguments (on slotted elements) and the slots they name.
    fn reach(&self, root: &Rc<Node>) -> Option<Rc<InvalidationIndex>>;
}

/// Whether `ix` reads what an attribute write of `name` (from `old`) on `node` changed: the
/// name, the classes or ids that came or went, or a state pseudo-class any other name can feed.
fn reads_write(ix: &InvalidationIndex, node: &Rc<Node>, name: &str, old: Option<&str>) -> u8 {
    let read = |map: &HashMap<String, u8>, key: &str| map.get(key).copied().unwrap_or(0);
    let name = name.to_ascii_lowercase();
    let mut flags = read(&ix.attributes, &name);
    match name.as_str() {
        "class" => {
            let split = |v: Option<&str>| -> HashSet<String> { v.unwrap_or("").split_ascii_whitespace().map(str::to_string).collect() };
            let (before, after) = (split(old), split(node.get_attribute("class")));
            for class in before.symmetric_difference(&after) {
                flags |= read(&ix.classes, class);
            }
        }
        "id" => {
            for id in [old, node.get_attribute("id")].into_iter().flatten() {
                flags |= read(&ix.ids, id);
            }
        }
        _ if name.starts_with("data-") || name.starts_with("aria-") => {}
        _ => flags |= ix.attribute_state_flags(Some(name.as_str())),
    }
    flags
}

/// Whether `node` is inside the shadow tree of a host in `rebuilt` (any number of trees up).
fn in_rebuilt_tree(node: &Rc<Node>, rebuilt: &HashSet<usize>) -> bool {
    let mut at = Some(node.clone());
    while let Some(n) = at {
        at = match n.parent() {
            Some(parent) => Some(parent),
            None => match n.shadow_host() {
                Some(host) if rebuilt.contains(&host.id.raw()) => return true,
                other => other,
            },
        };
    }
    false
}

impl DirtySet {
    /// SHADOW-SCOPED-DIRTYSET: where a record in a shadow scope is placed. Marks what the host
    /// side's rules reach (a host's own tree, the tree a node is slotted into) and returns the
    /// index of the tree the node is in (`None`: the document's). `Err` names the full path:
    /// slot assignment, slots, parts, `:has()` in a tree, or a tree the last build did not keep.
    fn shadow_scope(
        &mut self,
        trees: &dyn TreeIndexes,
        document: &Document,
        node: &Rc<Node>,
        record: &rustkit_bindings::MutationRecord,
    ) -> Result<Option<Rc<crate::RuleIndex>>, &'static str> {
        const FULL: &str = "shadow";
        let attr = record.attr.as_deref().map(str::to_ascii_lowercase);
        if node.is_slot() || matches!(attr.as_deref(), Some("slot" | "part" | "exportparts")) {
            return Err(FULL);
        }
        let host = |n: &Rc<Node>| n.shadow_root().is_some();
        match record.kind {
            // A host's light children are its slottables: assignment changes.
            MutationKind::ChildList if host(node) => return Err(FULL),
            // What came or went may hold a slot (assignment), and all children replaced is unknown.
            MutationKind::ChildList => {
                let child = record.child.and_then(|c| document.get_node(NodeId::new(c))).ok_or(FULL)?;
                let mut stack = vec![child];
                while let Some(n) = stack.pop() {
                    if n.is_slot() {
                        return Err(FULL);
                    }
                    stack.extend(n.children().iter().cloned());
                }
            }
            // A host's slotted text: drawn under the slot, not the host.
            MutationKind::Text if node.parent().is_some_and(|p| host(&p)) => return Err(FULL),
            MutationKind::Style if crate::shadow_tree::shadow_sheets_read_style_attribute(node) => return Err(FULL),
            _ => {}
        }
        // `:host-context(x)` in the tree of a host below the written element matches the
        // element itself: the containing tree's index does not read that tree's rules, and the
        // reach below covers only the written element's own and parent's trees. Full.
        if matches!(record.kind, MutationKind::Attribute | MutationKind::FormValue) && host_context_below(node) {
            return Err(FULL);
        }
        // The host side: a host's own tree (`:host(x)`), the tree it is slotted into (`::slotted(x)`).
        if let (MutationKind::Attribute | MutationKind::FormValue, Some(name)) = (record.kind, attr.as_deref()) {
            let reached = [node.shadow_root(), node.parent().and_then(|p| p.shadow_root())];
            for root in reached.into_iter().flatten() {
                let reach = trees.reach(&root).ok_or(FULL)?;
                let flags = reads_write(&reach, node, name, record.old.as_deref());
                if flags & ANYWHERE != 0 || reach.has {
                    return Err(FULL);
                }
                if flags != 0 {
                    self.mark(node, STYLE | SUBTREE_STYLE);
                }
            }
        }
        let Some(root) = node.containing_shadow_root() else {
            return Ok(None);
        };
        let inner = trees.inner(&root).ok_or(FULL)?;
        if inner.reads.invalidation.has {
            return Err(FULL);
        }
        Ok(Some(inner))
    }
}

/// Whether a shadow host in `node`'s subtree (`node` itself not counted: its own tree's
/// `:host-context` is in its reach), its shadow trees included, has `:host-context(` in a sheet
/// of its tree.
fn host_context_below(node: &Rc<Node>) -> bool {
    let mut stack: Vec<Rc<Node>> = node.children().iter().cloned().collect();
    if let Some(root) = node.shadow_root() {
        stack.extend(root.children().iter().cloned());
    }
    while let Some(n) = stack.pop() {
        if let Some(root) = n.shadow_root() {
            let texts = crate::shadow_tree::tree_style_texts(&root);
            if texts.iter().any(|t| t.to_ascii_lowercase().contains(":host-context(")) {
                return true;
            }
            stack.extend(root.children().iter().cloned());
        }
        stack.extend(n.children().iter().cloned());
    }
    false
}

/// In a shadow tree, a shadow host, or slotted into one: shadow sheets and
/// slot assignment are outside the index, so the full path.
fn in_shadow_scope(document: &Document, node: &Rc<Node>) -> bool {
    if !document.has_shadow_roots() {
        return false;
    }
    let host_or_slot = |n: &Rc<Node>| n.shadow_root().is_some() || n.is_slot();
    node.containing_shadow_root().is_some() || host_or_slot(node) || node.parent().is_some_and(|p| host_or_slot(&p))
}
