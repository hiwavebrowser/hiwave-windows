use super::*;

/// Upper bound on what a single `var()` expansion may produce, in bytes, where a quoted string and an
/// unquoted `url()` count as one (see [`budget_cost`]). Real pages stay far below it (a long box-shadow chain is
/// a few hundred bytes); it only stops pathological exponential fan-out. Blink's own limit is 65,536 tokens, and
/// a data URI is one token however long it is, so it must not count by its length.
pub(crate) const VAR_EXPANSION_BUDGET: usize = 64 * 1024;

/// The ceiling behind [`VAR_EXPANSION_BUDGET`]: the bytes one substitution may copy in all, over every frame
/// and every splice, whatever its tokens cost, so a fan-out of long `url()` tokens (one token each) still
/// stops, and a stack of nested frames cannot each hold a large output.
pub(crate) const VAR_EXPANSION_BYTES: usize = 8 * 1024 * 1024;

/// What is left of a substitution's budgets: `tokens` is [`VAR_EXPANSION_BUDGET`]'s (a local declaration has its
/// own), `bytes` is [`VAR_EXPANSION_BYTES`]'s (one for the whole substitution).
pub(crate) struct Budget {
    tokens: usize,
    bytes: usize,
}

/// What `s` costs against [`VAR_EXPANSION_BUDGET`]: one per byte, except that a quoted string and an unquoted
/// `url(...)` token cost one each (they are one CSS token), as in Blink's token-counted substitution limit.
pub(crate) fn budget_cost(s: &str) -> usize {
    if !s.contains(['"', '\'']) && !s.contains('(') {
        return s.len();
    }
    let b = s.as_bytes();
    let (mut i, mut cost) = (0, 0);
    while i < b.len() {
        match b[i] {
            q @ (b'"' | b'\'') => {
                i += 1;
                let start = i;
                while i < b.len() && b[i] != q {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                // An unterminated string is not a token yet: its bytes count.
                cost += if i < b.len() { 1 } else { b.len() - start };
                i += 1;
            }
            b'u' | b'U' if b.get(i..i + 4).is_some_and(|w| w.eq_ignore_ascii_case(b"url("))
                && !(i > 0 && (b[i - 1].is_ascii_alphanumeric() || matches!(b[i - 1], b'-' | b'_'))) =>
            {
                let mut j = i + 4;
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if matches!(b.get(j), Some(b'"' | b'\'')) || j >= b.len() {
                    // `url("...")`: the string is the one token, the rest are bytes.
                    cost += j - i;
                    i = j;
                } else {
                    let start = i;
                    while j < b.len() && b[j] != b')' {
                        j += if b[j] == b'\\' { 2 } else { 1 };
                    }
                    // An unterminated `url(` is bytes, not a token.
                    cost += if j < b.len() { 1 } else { b.len() - start };
                    i = (j + 1).min(b.len());
                }
            }
            _ => {
                i += 1;
                cost += 1;
            }
        }
    }
    cost
}

/// Replace each `light-dark(<light>, <dark>)` with its light argument (CSS
/// Color 5 §8.1). RustKit renders the light scheme and does not track
/// `color-scheme`, so the light arm is what the used scheme selects on a
/// light page. It runs on the substituted value because sites put
/// `light-dark(var(--a), var(--b))` in a custom property and use it inside
/// shorthands (`border: 1px solid var(--c)`), where the colour parser never
/// sees the function on its own. A call without exactly two arguments is
/// left alone, so the declaration stays invalid.
pub(crate) fn resolve_light_dark(value: String) -> String {
    const NAME: &str = "light-dark(";
    if !value.contains(NAME) {
        return value;
    }
    let mut out = value;
    let mut from = 0;
    while let Some(at) = out[from..].find(NAME).map(|i| i + from) {
        let start = at + NAME.len();
        let preceded_by_ident = out[..at]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '-' || c == '_');
        let Some(len) = (!preceded_by_ident)
            .then(|| matching_close_paren(&out[start..]))
            .flatten()
        else {
            from = start;
            continue;
        };
        let args = SelectorMatcher::split_top_level_commas(&out[start..start + len]);
        if args.len() != 2 || args.iter().any(|a| a.trim().is_empty()) {
            from = start;
            continue;
        }
        let light = args[0].trim().to_string();
        out.replace_range(at..start + len + 1, &light);
        // Rescan from the replacement: the light arm may hold a nested call.
        from = at;
    }
    out
}

/// Byte index of the `)` that closes the parenthesis opened just before
/// `s[0]`, or `None` when unbalanced.
pub(crate) fn matching_close_paren(s: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return Some(i),
            ')' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// Where `var()` looks a custom property up: `(name as stored, value)`.
pub(crate) trait VarSource {
    /// Computed values must never be interpreted as fresh declarations.
    fn computed(&self) -> bool {
        false
    }
    fn var(&self, name: &str) -> Option<(&str, &str)>;
}

impl VarSource for HashMap<String, String> {
    fn var(&self, name: &str) -> Option<(&str, &str)> {
        self.get_key_value(name)
            .map(|(k, v)| (k.as_str(), v.as_str()))
    }
}

impl VarSource for CustomProperties {
    fn computed(&self) -> bool {
        true
    }
    fn var(&self, name: &str) -> Option<(&str, &str)> {
        self.get_key_value(name)
    }
}

/// Token positions outside strings, CSS escapes and comments. Both the
/// function search and the parenthesis table must ignore quoted text.
pub(crate) fn css_syntax(text: &str) -> impl Iterator<Item = (usize, u8)> + '_ {
    let mut bytes = text.bytes().enumerate().peekable();
    let mut quote = None;
    std::iter::from_fn(move || {
        while let Some((at, byte)) = bytes.next() {
            if byte == b'\\' {
                bytes.next();
            } else if let Some(q) = quote {
                if q == byte {
                    quote = None;
                }
            } else if matches!(byte, b'\'' | b'"') {
                quote = Some(byte);
            } else if byte == b'/' && bytes.next_if(|(_, b)| *b == b'*').is_some() {
                while let Some((_, b)) = bytes.next() {
                    if b == b'*' && bytes.next_if(|(_, b)| *b == b'/').is_some() {
                        break;
                    }
                }
            } else {
                return Some((at, byte));
            }
        }
        None
    })
}

pub(crate) fn next_var(value: &str) -> Option<usize> {
    // The cheap byte test first (the old `contains("var(")`, without its case): most values with a `(` (`rgb()`,
    // `calc()`, `url()`) have no `var(` and skip the tokenizer scan below.
    if !value.as_bytes().windows(4).any(|w| w.eq_ignore_ascii_case(b"var(")) {
        return None;
    }
    css_syntax(value).find_map(|(at, byte)| {
        if !matches!(byte, b'v' | b'V') || !value.get(at..)?.get(..4)?.eq_ignore_ascii_case("var(")
        {
            return None;
        }
        let ident =
            value.get(..at)?.chars().next_back().is_some_and(|c| {
                !c.is_ascii() || c.is_ascii_alphanumeric() || matches!(c, '-' | '_')
            });
        (!ident).then_some(at)
    })
}

/// Nesting limit within a declaration, including raw-map references.
/// Local dependencies are memoized and bounded by the number of declarations. Chrome 148 resolves a fallback chain 10000 deep and a chain
/// of 5000 custom properties; past roughly that it stops answering in any useful time.
pub(crate) const VAR_MAX_NESTING: usize = 10_000;

/// Left-to-right `var()` substitution. The text a substitution produces is
/// already fully resolved and never re-scanned. The raw source cache
/// records active references. Each local declaration has its own
/// byte limit. A separate work bound covers raw expansion even when
/// every reference expands to the empty string.
pub(crate) fn substitute_css_vars<'v>(
    value: &'v str,
    vars: &'v dyn VarSource,
    mut local: Option<&mut custom_properties::Resolver<'v>>,
    invalid: &mut bool,
) -> String {
    use custom_properties::Read;
    let mut raw_steps = VAR_EXPANSION_BUDGET;
    let mut budget = Budget { tokens: VAR_EXPANSION_BUDGET, bytes: VAR_EXPANSION_BYTES };
    fn push(frame: &mut Frame<'_>, s: &str, budget: &mut Budget) {
        // A spent budget stays spent: nothing more is costed, scanned or copied.
        if budget.tokens == 0 || budget.bytes == 0 {
            frame.invalid |= !s.is_empty();
            return;
        }
        match (budget.tokens.checked_sub(budget_cost(s)), budget.bytes.checked_sub(s.len())) {
            (Some(tokens), Some(bytes)) => {
                budget.tokens = tokens;
                budget.bytes = bytes;
                frame.out.push_str(s);
            }
            _ => {
                frame.invalid = true;
                budget.tokens = 0;
                budget.bytes = 0;
            }
        }
    }
    /// Would these two neighbouring characters run together into one token
    /// (ident, number, dimension, percentage, hash)?
    fn fuses(before: Option<char>, after: Option<char>) -> bool {
        let word = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '%' | '#');
        matches!((before, after), (Some(b), Some(a)) if word(b) && word(a))
    }
    /// What a frame's text is, once it is done.
    enum Role<'v> {
        /// The value asked for.
        Top,
        /// Raw map entries share the top-level budget.
        Raw {
            key: &'v str,
            fallback: Option<&'v str>,
        },
        /// Each local entry has a separate budget, restored on return.
        Local {
            key: &'v str,
            fallback: Option<&'v str>,
            outer_budget: usize,
        },
        /// A reference's fallback: its invalid flag is the referring text's.
        Fallback,
    }
    /// One text being substituted: what is left of it, what it has produced, whether it is
    /// invalid (a reference in it with no value and no fallback), and what it is for.
    struct Frame<'v> {
        rest: &'v str,
        out: String,
        invalid: bool,
        role: Role<'v>,
        depth: usize,
        /// The text this one is part of (the value, or a variable's own value), in `sources`.
        source: usize,
    }
    /// A text references are read from, with the close of each of its parentheses found once
    /// (`u32::MAX`: none), so a reference nested deep is not rescanned at every level: the work is
    /// linear in the text, not in its length times its depth. Every text a frame reads is a whole
    /// source or a balanced part of one (a reference's fallback), where this table and a fresh
    /// `matching_close_paren` agree.
    struct Source<'v> {
        text: &'v str,
        close: Vec<u32>,
    }
    fn source<'v>(sources: &mut Vec<Source<'v>>, text: &'v str) -> usize {
        let mut close = vec![u32::MAX; text.len()];
        let mut open = Vec::new();
        for (i, b) in css_syntax(text) {
            match b {
                b'(' => open.push(i),
                b')' => {
                    if let Some(at) = open.pop() {
                        if let Some(end) = close.get_mut(at) {
                            *end = u32::try_from(i).unwrap_or(u32::MAX);
                        }
                    }
                }
                _ => {}
            }
        }
        let index = sources.len();
        sources.push(Source { text, close });
        index
    }
    fn frame<'v>(text: &'v str, role: Role<'v>, source: usize) -> Frame<'v> {
        Frame {
            rest: text,
            out: String::new(),
            invalid: false,
            role,
            source,
            depth: 0,
        }
    }
    /// Append a substituted value to the text that referred to it. Substitution is token-level
    /// (CSS Variables 1 §3): a substituted value never fuses with the text beside it. Tailwind v4
    /// writes `translate:var(--tw-translate-x)var(--tw-translate-y)`; spliced as text, `0` and
    /// `-200%` became the single invalid `0-200%`. Its bytes were charged where they were made.
    fn splice(parent: &mut Frame<'_>, piece: &str, budget: &mut Budget, computed: bool) {
        if piece.is_empty() {
            return;
        }
        if fuses(parent.out.chars().next_back(), piece.chars().next()) {
            push(parent, " ", budget);
        }
        if computed {
            push(parent, piece, budget);
        } else {
            // Raw expansions and fallback bytes have already been charged.
            parent.out.push_str(piece);
        }
        if fuses(piece.chars().next_back(), parent.rest.chars().next()) {
            push(parent, " ", budget);
        }
    }

    /// Start a reference's fallback, or, with none, make the referring text invalid (CSS
    /// Variables 1 §3). A custom property must honour that: the "space toggle"
    /// `--on: var(--unset) red` is how sites switch themes, and substituting "" turned lyft's
    /// dark theme on.
    fn fall_back<'v>(frames: &mut Vec<Frame<'v>>, fallback: Option<&'v str>) {
        let Some(parent) = frames.last_mut() else {
            return;
        };
        if let Some(f) = fallback {
            let next = nested(parent.depth, f, Role::Fallback, parent.source);
            frames.push(next);
        } else {
            parent.invalid = true;
        }
    }
    fn nested<'v>(depth: usize, text: &'v str, role: Role<'v>, source: usize) -> Frame<'v> {
        let mut child = frame(text, role, source);
        child.depth = depth.saturating_add(1);
        if child.depth > VAR_MAX_NESTING {
            child.rest = "";
            child.invalid = true;
        }
        child
    }

    let mut sources: Vec<Source<'v>> = Vec::new();
    let top_source = source(&mut sources, value);
    let mut top = frame(value, Role::Top, top_source);
    top.out.reserve(value.len().min(budget.tokens));
    let mut frames = vec![top];
    // Only legacy raw maps can re-enter an already expanded source.
    let mut raw_sources = HashMap::<&str, (usize, bool)>::new();
    let computed = vars.computed();

    // Do not take a fallback within a cycle. Continue scanning the
    // declaration for other edges that could close an overlapping cycle.
    fn accept<'v>(
        frames: &mut Vec<Frame<'v>>,
        sources: &mut Vec<Source<'v>>,
        budget: &mut Budget,
        read: Read<'v, '_>,
        fallback: Option<&'v str>,
    ) {
        let Some(parent) = frames.last_mut() else {
            return;
        };
        match read {
            Read::Value(Some(value)) => splice(parent, value, budget, true),
            Read::Value(None) => fall_back(frames, fallback),
            Read::BackEdge => parent.invalid = true,
            Read::Expand(key, raw) => {
                let index = source(sources, raw);
                let outer_budget = std::mem::replace(&mut budget.tokens, VAR_EXPANSION_BUDGET);
                frames.push(frame(
                    raw,
                    Role::Local {
                        key,
                        fallback,
                        outer_budget,
                    },
                    index,
                ));
            }
        }
    }

    while let Some(top) = frames.last_mut() {
        let rest = top.rest;
        let Some(start) = next_var(rest) else {
            push(top, rest, &mut budget);
            let Some(done) = frames.pop() else { break };
            match done.role {
                Role::Top => {
                    *invalid |= done.invalid;
                    return done.out;
                }
                Role::Local {
                    key,
                    fallback,
                    outer_budget,
                } => {
                    let Some(resolver) = local.as_deref_mut() else {
                        break;
                    };
                    let read = resolver.finish(key, done.out, done.invalid);
                    budget.tokens = outer_budget;
                    accept(&mut frames, &mut sources, &mut budget, read, fallback);
                }
                Role::Raw { key, fallback } => {
                    if let Some((_, active)) = raw_sources.get_mut(key) {
                        *active = false;
                    }
                    if done.invalid {
                        fall_back(&mut frames, fallback);
                    } else if let Some(parent) = frames.last_mut() {
                        splice(parent, &done.out, &mut budget, false);
                    }
                }
                Role::Fallback => {
                    if let Some(parent) = frames.last_mut() {
                        parent.invalid |= done.invalid;
                        splice(parent, &done.out, &mut budget, false);
                    }
                }
            }
            continue;
        };
        let Some((prefix, call)) = rest.split_at_checked(start) else {
            break;
        };
        push(top, prefix, &mut budget);
        let Some(after) = call.get(4..) else { break };
        // Each rest is a borrowed subslice of its source. Use the close
        // table so nested fallbacks never rescan their entire contents.
        let Some(src) = sources.get(top.source) else {
            break;
        };
        let Some(offset) = (after.as_ptr() as usize).checked_sub(src.text.as_ptr() as usize) else {
            break;
        };
        let end = offset
            .checked_sub(1)
            .and_then(|open| src.close.get(open))
            .filter(|&&close| close != u32::MAX)
            .and_then(|&close| (close as usize).checked_sub(offset));
        let Some((content, tail)) = end.and_then(|end| after.split_at_checked(end)) else {
            // Malformed var(): keep the remainder verbatim, as before.
            push(top, call, &mut budget);
            top.rest = "";
            continue;
        };
        let (name, fallback) = match content.split_once(',') {
            Some((name, value)) => (name.trim(), Some(value.trim())),
            None => (content.trim(), None),
        };
        let Some(tail) = tail.strip_prefix(')') else {
            break;
        };
        top.rest = tail;
        if let Some(resolver) = local.as_deref_mut() {
            accept(
                &mut frames,
                &mut sources,
                &mut budget,
                resolver.read(name),
                fallback,
            );
        } else if computed {
            match vars.var(name) {
                Some((_, value)) => splice(top, value, &mut budget, true),
                None => fall_back(&mut frames, fallback),
            }
        } else {
            let Some(left) = raw_steps.checked_sub(1) else {
                break;
            };
            raw_steps = left;
            let Some((key, raw)) = vars.var(name) else {
                fall_back(&mut frames, fallback);
                continue;
            };
            let (index, active) = raw_sources
                .entry(key)
                .or_insert_with(|| (source(&mut sources, raw), false));
            if *active {
                fall_back(&mut frames, fallback);
            } else {
                *active = true;
                let child = nested(top.depth, raw, Role::Raw { key, fallback }, *index);
                frames.push(child);
            }
        }
    }
    *invalid = true;
    String::new()
}
