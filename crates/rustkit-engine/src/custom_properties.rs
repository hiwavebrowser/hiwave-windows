//! Cascade and resolve custom properties once per element. References
//! are followed lazily, including only the fallback an actual read takes.
use super::{split_important, substitute_css_vars, CustomProperties, Rule};
use rustkit_css::{PropertyRegistry, PropertyValue};
use std::{borrow::Cow, collections::HashMap, sync::Arc};

/// The inputs arrive in the element's specificity and importance order.
/// Inline style is a separate layer. An important rollback also removes
/// normal declarations from that layer.
pub(super) fn declarations<'a>(
    normal: impl Iterator<Item = &'a Rule>,
    important: impl Iterator<Item = &'a Rule>,
    inline: &'a [String],
) -> Vec<(&'a str, Option<&'a str>)> {
    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    enum Layer {
        Sheet(u32),
        Inline,
    }

    let mut entries: Vec<(&str, &str, Layer)> = Vec::new();
    let mut push = |name: &'a str, value: &'a str, layer: Layer| {
        if value.trim().eq_ignore_ascii_case("revert-layer") {
            entries.retain(|(key, _, source)| *key != name || *source < layer);
        } else {
            entries.push((name, value, layer));
        }
    };
    // Dispatch each iterator once, without boxing either one on the hot path.
    let mut pass = |rules: &mut dyn Iterator<Item = &'a Rule>, important: bool| {
        for rule in rules {
            for decl in &rule.declarations {
                if decl.important == important && decl.property.starts_with("--") {
                    let value = match &decl.value {
                        PropertyValue::Specified(value) => value.as_str(),
                        PropertyValue::Inherit => "inherit",
                        PropertyValue::Initial => "initial",
                    };
                    push(&decl.property, value, Layer::Sheet(rule.layer_order));
                }
            }
        }
        for declaration in inline {
            let Some((name, raw)) = declaration.split_once(':') else {
                continue;
            };
            let name = name.trim();
            if name.starts_with("--") {
                let (value, is_important) = split_important(raw.trim());
                if is_important == important {
                    push(name, value, Layer::Inline);
                }
            }
        }
    };
    pass(&mut normal.into_iter(), false);
    pass(&mut important.into_iter(), true);
    entries
        .into_iter()
        .map(|(name, value, _)| (name, Some(value)))
        .collect()
}

enum State<'a> {
    Pending(&'a str),
    Active(usize),
    Ready(Option<Cow<'a, str>>),
}

pub(super) enum Read<'a, 's> {
    Expand(&'a str, &'a str),
    Value(Option<&'s str>),
    BackEdge,
}

pub(super) struct Resolver<'a> {
    parent: &'a CustomProperties,
    registry: Option<&'a PropertyRegistry>,
    states: HashMap<&'a str, State<'a>>,
    // Path-based strongly connected components. A finished frame can
    // still be part of its caller's cycle until the root finishes.
    members: Vec<&'a str>,
    roots: Vec<(usize, bool)>,
}

impl<'a> Resolver<'a> {
    /// A missing registered property and an invalid registered declaration
    /// both use the registration's unset value. An invalid unregistered
    /// declaration instead masks any inherited value.
    fn invalid(&self, name: &str) -> Option<&'a str> {
        let reg = self.registry?.get(name)?;
        if reg.inherits {
            self.parent.get(name).or(reg.initial.as_deref())
        } else {
            reg.initial.as_deref()
        }
    }

    fn declare(&mut self, name: &'a str, raw: Option<&'a str>) {
        let reg = self.registry.and_then(|r| r.get(name));
        let initial = reg.and_then(|r| r.initial.as_deref());
        let inherit = self.parent.get(name).or(initial);
        let raw = raw.unwrap_or("initial");
        let keyword = raw.trim();
        let value = if keyword.eq_ignore_ascii_case("initial") {
            initial
        } else if keyword.eq_ignore_ascii_case("inherit") {
            inherit
        } else if keyword.eq_ignore_ascii_case("unset") || keyword.eq_ignore_ascii_case("revert") {
            if reg.is_some_and(|r| !r.inherits) {
                initial
            } else {
                inherit
            }
        } else if super::next_var(raw).is_some() {
            self.states.insert(name, State::Pending(raw));
            return;
        } else if reg.is_some_and(|r| !r.syntax.matches(raw)) {
            self.invalid(name)
        } else {
            Some(raw)
        };
        self.states
            .insert(name, State::Ready(value.map(Cow::Borrowed)));
    }

    fn enter(&mut self, key: &'a str) {
        let index = self.members.len();
        self.members.push(key);
        self.roots.push((index, false));
        self.states.insert(key, State::Active(index));
    }

    pub(super) fn read<'s>(&'s mut self, name: &str) -> Read<'a, 's> {
        let Some((&key, state)) = self.states.get_key_value(name) else {
            return Read::Value(self.parent.get(name));
        };
        match *state {
            State::Pending(raw) => {
                self.enter(key);
                Read::Expand(key, raw)
            }
            State::Active(target) => {
                // Join all open components down to the target. Each root
                // is pushed and popped once, even for overlapping cycles.
                while self.roots.last().is_some_and(|&(start, _)| start > target) {
                    self.roots.pop();
                }
                if let Some((_, cyclic)) = self.roots.last_mut() {
                    *cyclic = true;
                }
                Read::BackEdge
            }
            State::Ready(_) => Read::Value(self.value(key)),
        }
    }

    fn value(&self, name: &str) -> Option<&str> {
        match self.states.get(name) {
            Some(State::Ready(value)) => value.as_deref(),
            _ => None,
        }
    }

    /// Only the caller outside a cycle can use its fallback. Resolve
    /// registered defaults for the entire component before that read.
    pub(super) fn finish(&mut self, key: &'a str, value: String, invalid: bool) -> Read<'a, '_> {
        let Some(&(start, cyclic)) = self.roots.last() else {
            return Read::BackEdge;
        };
        if self.members.get(start) != Some(&key) {
            return Read::BackEdge;
        }
        self.roots.pop();
        if cyclic {
            while self.members.len() > start {
                if let Some(member) = self.members.pop() {
                    let default = self.invalid(member).map(Cow::Borrowed);
                    self.states.insert(member, State::Ready(default));
                }
            }
            return Read::Value(self.value(key));
        }
        self.members.pop();
        let bad_syntax = || {
            self.registry
                .and_then(|r| r.get(key))
                .is_some_and(|r| !r.syntax.matches(&value))
        };
        let resolved = if invalid || bad_syntax() {
            self.invalid(key).map(Cow::Borrowed)
        } else {
            Some(Cow::Owned(value))
        };
        self.states.insert(key, State::Ready(resolved));
        Read::Value(self.value(key))
    }
}

pub(super) fn resolve<'a>(
    inherited: &'a Arc<CustomProperties>,
    declared: &[(&'a str, Option<&'a str>)],
    registry: Option<&'a PropertyRegistry>,
) -> Arc<CustomProperties> {
    if declared.is_empty() && registry.is_none() {
        return inherited.clone();
    }
    let mut resolver = Resolver {
        parent: inherited,
        registry,
        states: HashMap::with_capacity(declared.len()),
        members: Vec::new(),
        roots: Vec::new(),
    };
    for &(key, raw) in declared {
        resolver.declare(key, raw);
    }
    if let Some(registry) = registry {
        for reg in registry.iter() {
            let name = reg.name.as_str();
            if !resolver.states.contains_key(name) {
                let default = resolver.invalid(name);
                if inherited.get(name) != default {
                    resolver
                        .states
                        .insert(name, State::Ready(default.map(Cow::Borrowed)));
                }
            }
        }
    }
    for &(key, _) in declared {
        let Some(State::Pending(raw)) = resolver.states.get(key) else {
            continue;
        };
        let raw = *raw;
        resolver.enter(key);
        let mut invalid = false;
        let value = substitute_css_vars(raw, inherited.as_ref(), Some(&mut resolver), &mut invalid);
        resolver.finish(key, value, invalid);
    }
    // Share the parent's potentially large map. Only changed entries need
    // owned strings, and a missing local value hides the parent's entry.
    let mut layer = HashMap::new();
    for (name, state) in resolver.states {
        if let State::Ready(value) = state {
            if inherited.get(name) != value.as_deref() {
                layer.insert(name.to_owned(), value.map(Cow::into_owned));
            }
        }
    }
    if layer.is_empty() {
        inherited.clone()
    } else {
        Arc::new(CustomProperties::over(inherited, layer))
    }
}
