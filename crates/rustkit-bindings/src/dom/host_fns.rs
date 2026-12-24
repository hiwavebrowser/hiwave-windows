use super::controls::{control_checked, control_indeterminate, control_record, control_value, form_submit};
use super::dirty_reach::{layer_reads, log_tree, mutate_reach, node_label, trace_dirty};
use super::host::{DomHost, SharedDomHost};
use super::mutate::{dom_write, mutate, mutate_records, note_mutation};
use super::node_info::{box_hit, id_list, node_id, node_info, number_arg, string_arg, text_offsets, NodeHandle};
use super::query::{first_with_id, has_id_like, is_connected, named_lookup, query_id_anchor, query_walk};
use super::serialize::{is_descendant, is_html_element};
use super::types::{scrolling_chain_ids, CssAnimationControl, StyleScope};
use super::{node_apis, shadow, wrappers_js};
use crate::{inner_text, DomDirty, MutationKind, MutationLog, MutationRecord, ScriptMutations};
use rustkit_dom::{Node, NodeId, NodeType, QuerySelector};
use rustkit_js::{JsError, JsRuntime, JsValue};
use std::cell::RefCell;
use std::rc::Rc;

struct HostReg<'a> {
    runtime: &'a mut JsRuntime,
    host: &'a SharedDomHost,
    dirty: &'a Rc<crate::DirtyMark>,
    mutations: &'a Rc<RefCell<ScriptMutations>>,
    log: &'a Rc<RefCell<MutationLog>>,
}

impl<'a> HostReg<'a> {
    fn plain(
        &mut self,
        name: &str,
        arity: usize,
        f: impl Fn(&[JsValue]) -> JsValue + 'static,
    ) -> Result<(), JsError> {
        self.runtime.register_host_function(name, arity, Box::new(f))
    }

    fn with_host(
        &mut self,
        name: &str,
        arity: usize,
        f: impl Fn(&SharedDomHost, &[JsValue]) -> JsValue + 'static,
    ) -> Result<(), JsError> {
        let h = self.host.clone();
        self.runtime
            .register_host_function(name, arity, Box::new(move |args| f(&h, args)))
    }

    fn with_host_dirty(
        &mut self,
        name: &str,
        arity: usize,
        f: impl Fn(&SharedDomHost, &Rc<crate::DirtyMark>, &[JsValue]) -> JsValue + 'static,
    ) -> Result<(), JsError> {
        let (h, d) = (self.host.clone(), self.dirty.clone());
        self.runtime
            .register_host_function(name, arity, Box::new(move |args| f(&h, &d, args)))
    }

    fn with_all(
        &mut self,
        name: &str,
        arity: usize,
        f: impl Fn(
                &SharedDomHost,
                &Rc<crate::DirtyMark>,
                &Rc<RefCell<ScriptMutations>>,
                &Rc<RefCell<MutationLog>>,
                &[JsValue],
            ) -> JsValue
            + 'static,
    ) -> Result<(), JsError> {
        let (h, d, m, l) = (
            self.host.clone(),
            self.dirty.clone(),
            self.mutations.clone(),
            self.log.clone(),
        );
        self.runtime
            .register_host_function(name, arity, Box::new(move |args| f(&h, &d, &m, &l, args)))
    }

    fn control_writer(
        &mut self,
        name: &str,
        attr: Option<&'static str>,
        f: impl Fn(&mut DomHost, &[JsValue]) -> (JsValue, DomDirty) + 'static,
    ) -> Result<(), JsError> {
        self.with_all(name, 3, move |h, d, m, l, args| {
            let (result, bucket) = f(&mut h.borrow_mut(), args);
            let mut logged = crate::Logged::No;
            if let Some(node) = h.borrow().node(args).filter(|_| bucket != DomDirty::Clean) {
                l.borrow_mut().push(control_record(node.id.raw(), attr));
                logged = crate::Logged::Yes;
            }
            note_mutation(m, bucket, MutationKind::FormValue, || {
                node_label(&h.borrow(), args, 1)
            });
            d.mark(bucket, "form", logged);
            result
        })
    }
}

/// Register the host functions and install the wrapper layer over the
/// stub `document`. Call after the stub globals exist. Tree writes mark
/// `dirty`.
pub(crate) fn install(
    runtime: &mut JsRuntime,
    host: &SharedDomHost,
    dirty: &Rc<crate::DirtyMark>,
    mutations: &Rc<RefCell<ScriptMutations>>,
    log: &Rc<RefCell<MutationLog>>,
) -> Result<(), JsError> {
    host.borrow_mut().mutation_log = Some(log.clone());
    let mut reg = HostReg { runtime, host, dirty, mutations, log };
    // `__rustkit_dom_resolve(base, relative)`: the absolute URL `relative`
    // names against `base`, or null when either does not parse. Backs the
    // URL-reflecting attributes (`script.src`).
    reg.plain("__rustkit_dom_resolve", 2, |args| {
        let (Some(base), Some(relative)) = (string_arg(args, 0), string_arg(args, 1)) else {
            return JsValue::Null;
        };
        match url::Url::parse(base).and_then(|b| b.join(relative)) {
            Ok(u) => JsValue::String(u.to_string()),
            Err(_) => JsValue::Null,
        }
    })?;

    // DOM-NODE-TABLE. `__rustkit_dom_handle(gen, id)`: the native handle a wrapper keeps, which
    // holds its node alive while the wrapper lives (the node table holds nodes weakly).
    let h = reg.host.clone();
    reg.runtime.register_handle_function(
        "__rustkit_dom_handle",
        2,
        Box::new(move |args| {
            let host = h.borrow();
            let node = host.node(args)?;
            let document = host.document.as_ref()?;
            if !document.pin(node.id) {
                return None;
            }
            node.set_wrapped();
            Some(Box::new(NodeHandle(Rc::downgrade(document), node.id)))
        }),
    )?;
    // `__rustkit_dom_sweep(gen, cache, tokens, slot, existing)`: moves the wrappers of each
    // detached tree of this document that only script holds into the tree's token (see
    // `JsRuntime::register_group_function`; the token's handle pins the root). Answers the new
    // tokens as `[root, token, ...]`. A root something in Rust holds (template content, an
    // engine reference) is kept for the next sweep.
    let h = reg.host.clone();
    reg.runtime.register_group_function(
        "__rustkit_dom_sweep",
        5,
        Box::new(move |args| {
            let host = h.borrow();
            let Some(document) = args.first().and_then(|g| host.document_for(g)) else {
                return Vec::new();
            };
            // The turn's new nodes have their wrappers (or tree) by now; the nursery lets go of
            // them, and the ones still without a parent are detached roots.
            let made = document.take_nursery();
            let mut candidates = rustkit_dom::take_detached();
            let mut seen: std::collections::HashSet<*const Node> =
                candidates.iter().map(|(n, _)| Rc::as_ptr(n)).collect();
            for node in &made {
                // A node whose data was replaced since it was made is no longer the one its id
                // names (`replace_node_data` put the new `Rc` in the nursery too): let it go.
                let current = document.get_node(node.id).is_some_and(|n| Rc::ptr_eq(&n, node));
                if current && node.parent().is_none() && seen.insert(Rc::as_ptr(node)) {
                    candidates.push((node.clone(), 0));
                }
            }
            drop(made);
            for root in host.held_roots.borrow_mut().drain(..).filter_map(|w| w.upgrade()) {
                if seen.insert(Rc::as_ptr(&root)) {
                    candidates.push((root, 0));
                }
            }
            let (mut out, mut foreign, mut held) = (Vec::new(), Vec::new(), Vec::new());
            for (root, passes) in candidates {
                let ours = document.get_node(root.id).is_some_and(|n| Rc::ptr_eq(&n, &root));
                if !ours {
                    foreign.push((root, passes));
                    continue;
                }
                if root.parent().is_some()
                    || root.shadow_host().is_some()
                    || matches!(root.node_type, NodeType::Document)
                {
                    continue;
                }
                let ids = root.wrapped_ids();
                if ids.is_empty() {
                    continue;
                }
                // Held from Rust, or holding a node with pending activity (an image whose load
                // is out, or whose `src` write the engine has not taken yet): strong, and looked
                // at again at the next sweep.
                let loading = || {
                    let writes = host.image_writes.borrow();
                    document.tree_holds_any(&root, writes.iter().map(|&raw| NodeId::new(raw)))
                };
                if document.held_from_rust(&root) > 0 || document.tree_has_busy(&root) || loading() {
                    held.push(Rc::downgrade(&root));
                    continue;
                }
                // The token's handle pins the root, whose tree holds the rest.
                if !document.pin(root.id) {
                    continue;
                }
                out.push(rustkit_js::HandleGroup {
                    key: root.id.raw() as u32,
                    members: ids.iter().map(|i| i.raw() as u32).collect(),
                    payload: Box::new(NodeHandle(Rc::downgrade(document), root.id)),
                });
            }
            // Another document's roots wait for its own sweep.
            for (root, passes) in &foreign {
                rustkit_dom::pass_detached(root, *passes);
            }
            host.held_roots.borrow_mut().extend(held);
            out
        }),
    )?;
    // `__rustkit_dom_tree_root(gen, id)`: the root of the detached tree the node is in, or -1.
    reg.with_host("__rustkit_dom_tree_root", 2, |h, args| {
        let node = h.borrow().node(args);
        JsValue::Number(node.and_then(|n| n.detached_root()).map_or(-1.0, |r| r.id.raw() as f64))
    })?;
    // `__rustkit_dom_note_detached(gen, id)`: look at this detached root again at the next sweep.
    reg.with_host("__rustkit_dom_note_detached", 2, |h, args| {
        if let Some(node) = h.borrow().node(args) {
            rustkit_dom::note_detached(&node);
        }
        JsValue::Undefined
    })?;

    reg.with_host("__rustkit_dom_root", 2, |h, args| {
        let host = h.borrow();
        let Some(document) = args.first().and_then(|g| host.document_for(g)) else {
            return JsValue::Null;
        };
        match string_arg(args, 1) {
            Some("document") => node_id(Some(document.root().clone())),
            Some("documentElement") => node_id(document.document_element()),
            Some("head") => node_id(document.head()),
            Some("body") => node_id(document.body()),
            _ => JsValue::Null,
        }
    })?;

    reg.with_host("__rustkit_dom_by_id", 2, |h, args| {
        let host = h.borrow();
        match (
            args.first().and_then(|g| host.document_for(g)),
            string_arg(args, 1),
        ) {
            // The id table is first-come and keeps removed nodes, so a
            // stale entry (say, content replaced by innerHTML that
            // reuses the id) falls back to the first match in tree order.
            // A connected hit is trusted: with duplicate ids (invalid
            // HTML) it may not be the first in tree order.
            (Some(document), Some(id)) if !id.is_empty() => node_id(
                document
                    .get_element_by_id(id)
                    .filter(|n| is_connected(n, document))
                    .or_else(|| first_with_id(document, id)),
            ),
            _ => JsValue::Null,
        }
    })?;

    // collect(gen, scopeId, kind, arg): elements in document order, limited
    // to the descendants of `scopeId` (the document root means all).
    reg.with_host("__rustkit_dom_collect", 4, |h, args| {
            let host = h.borrow();
            let (Some(document), Some(scope)) = (
                args.first().and_then(|g| host.document_for(g)),
                host.node(args),
            ) else {
                return JsValue::Null;
            };
            let arg = string_arg(args, 3).unwrap_or("");
            // Whether the injected selector matcher is set (web_frames.js: a detached scope is queried
            // only with one; without it the query below walks the document).
            if string_arg(args, 2) == Some("hasMatcher") {
                return JsValue::Boolean(host.matcher.is_some());
            }
            if let (Some(kind @ ("selector" | "selector1")), Some(matcher)) =
                (string_arg(args, 2), host.matcher.as_ref())
            {
                // One query: the matcher may share what it derives from the tree between the
                // elements it is asked about, and nothing past it (NODE-MATCHES-NO-COPY).
                let _query = rustkit_dom::QueryScope::enter();
                // The scope itself decides validity, so an invalid selector
                // throws even where nothing could match. Matching reads each
                // element's whole ancestor chain, so `.outer p` scoped to
                // an inner element still sees `.outer` above the scope.
                if matcher(&scope, arg, &host.checked).is_none() {
                    return JsValue::Boolean(false);
                }
                // QUERY-SCOPE: `selector1` (querySelector) stops at the first
                // match, and a selector led by `#id` and a descendant or
                // child combinator is asked only about elements under an
                // element with that id (one above the scope covers it all).
                let anchor = query_id_anchor(arg);
                let inside = anchor.is_some_and(|id| {
                    std::iter::successors(Some(scope.clone()), |n| n.parent()).any(|n| has_id_like(&n, id))
                });
                let mut found = Vec::new();
                let test = |n: &Rc<Node>| matcher(n, arg, &host.checked) == Some(true);
                query_walk(&scope, anchor, anchor.is_none() || inside, kind == "selector1", &test, &mut found);
                return id_list(found.into_iter());
            }
            // HTML §7.2.2.3 named access on the Window object: the elements
            // whose id is `arg`, or whose name is `arg` on an embed, form,
            // img or object, in tree order. "frame" when none is but an
            // iframe/frame is named `arg` (a browsing-context name, which
            // is not supported). The spec gives a child browsing context's
            // name precedence over element matches; with iframe access
            // unsupported, an element match wins over a same-named iframe.
            // Shadow trees and template contents are not children here, so
            // only document-tree elements are seen (pinned in the tests).
            if string_arg(args, 2) == Some("windowNamed") {
                if arg.is_empty() {
                    return JsValue::String(String::new());
                }
                let (all, frame) = named_lookup(document, arg);
                if all.is_empty() && frame {
                    return JsValue::String("frame".into());
                }
                return id_list(all.into_iter().filter(|n| is_connected(n, document)));
            }
            // A scope the bound document's walk does not reach (a flat frame's document, whose
            // nodes sit apart from the root's tree) is searched through its own subtree: the
            // walk below would find the root's elements and drop them all as not under it.
            // IFRAME-BLANK-DOC-HEAD. A detached element or a fragment's child takes the same
            // path (jQuery 1.8's support test; DETACHED-SUBTREE-QUERIES).
            if matches!(string_arg(args, 2), Some("tag" | "class")) && !is_connected(&scope, document) {
                let tag = string_arg(args, 2) == Some("tag");
                let mut under = Vec::new();
                let mut stack: Vec<Rc<Node>> = scope.children().into_iter().rev().collect();
                while let Some(n) = stack.pop() {
                    stack.extend(n.children().into_iter().rev());
                    let hit = n.is_element()
                        && if tag {
                            arg == "*" || n.tag_name().is_some_and(|t| t.eq_ignore_ascii_case(arg))
                        } else {
                            // Every token of `arg` (Chrome: 'x y' needs both; none matches nothing).
                            let wanted: Vec<&str> = arg.split_whitespace().collect();
                            !wanted.is_empty()
                                && n.get_attribute("class")
                                    .is_some_and(|c| wanted.iter().all(|w| c.split_whitespace().any(|cls| cls == *w)))
                        };
                    if hit {
                        under.push(n);
                    }
                }
                return id_list(under.into_iter());
            }
            let found = match string_arg(args, 2) {
                Some("tag") if arg == "*" => {
                    let mut all = Vec::new();
                    document.traverse(|n| {
                        if n.is_element() {
                            all.push(n.clone());
                        }
                    });
                    all
                }
                Some("tag") => document.get_elements_by_tag_name(arg),
                Some("class") => document.get_elements_by_class_name(arg),
                Some("selector" | "selector1") => QuerySelector::select(document, arg),
                _ => return JsValue::Null,
            };
            if scope.id == document.root().id {
                // `#id` selectors read the id table, which keeps removed nodes.
                id_list(found.into_iter().filter(|n| is_connected(n, document)))
            } else {
                id_list(found.into_iter().filter(|n| is_descendant(n, &scope)))
            }
    })?;

    // matches(gen, id, selector): a boolean, null for a stale node, or
    // "SyntaxError" for an invalid selector.
    reg.with_host("__rustkit_dom_matches", 3, |h, args| {
        let host = h.borrow();
        let (Some(node), Some(selector)) = (host.node(args), string_arg(args, 2)) else {
            return JsValue::Null;
        };
        let _query = rustkit_dom::QueryScope::enter();
        let matched = match (&host.matcher, &host.document) {
            (Some(matcher), _) => matcher(&node, selector, &host.checked),
            (None, Some(document)) => Some(
                QuerySelector::select(document, selector)
                    .iter()
                    .any(|n| n.id == node.id),
            ),
            (None, None) => return JsValue::Null,
        };
        match matched {
            Some(b) => JsValue::Boolean(b),
            None => JsValue::String("SyntaxError".to_string()),
        }
    })?;

    let h = reg.host.clone();
    let d = reg.dirty.clone();
    reg.runtime.register_host_function_by_op(
        "__rustkit_dom_info",
        3,
        2,
        Box::new(move |args| {
            // innerText reads computed display/visibility (CH2.E13).
            // `geom:<read>` names the geometry read for the forced-layout log.
            let (field, why) = match string_arg(args, 2) {
                Some(f) => match f.split_once(':') {
                    Some((f, why)) => (Some(f), Some(why)),
                    None => (Some(f), None),
                },
                None => (None, None),
            };
            let read = match (field, why) {
                (Some("offsetWidth" | "offsetHeight"), _) | (Some("geom"), Some("offset")) => Some("offset"),
                (Some("geom"), Some("client")) => Some("client"),
                (Some("geom"), Some("scroll_size")) => Some("scroll_size"),
                (Some("geom"), _) => Some("rect"),
                (Some("laidout"), _) => Some("laid_out"),
                (Some("computed"), _) => Some("computed_style"),
                (Some("scroll"), _) => Some("element_scroll"),
                (Some("scrollChain"), _) => Some("scroll_chain"),
                _ => None,
            };
            // REBUILD-AUDIT-READS: reads of computed style alone style the DOM without laying it
            // out: `cstyle` (a property outside `getComputedStyle`'s layout-dependent set) and
            // `innerText` (it reads `display`, `visibility` and `white-space`, never a box). An
            // element in no document is in no build: nothing to bring up to date.
            let style_read = match field {
                Some("cstyle") => Some("computed_style"),
                Some("innerText") => Some("inner_text"),
                _ => None,
            };
            if let Some(read) = style_read {
                let (in_document, node) = {
                    let mut host = h.borrow_mut();
                    let node = host.node(args);
                    host.forced_read_node = node.as_ref().map(|n| n.id.raw());
                    (node.as_ref().is_some_and(|n| host.in_bound_document(n)), node)
                };
                if in_document {
                    let scope = StyleScope { node, subtree: read == "inner_text" };
                    DomHost::ensure_fresh_style(&h, &d, read, &scope);
                }
                let mut host = h.borrow_mut();
                host.forced_read_node = None;
                // Read from the last layout: built from its source as a layout read builds it (a
                // layout published with its styles in the source has them only then).
                if !d.style_fresh() {
                    host.ensure_geometry();
                }
            }
            if let Some(read) = read {
                // LAT22 probe: which element the read is of.
                let node = h.borrow().node(args).map(|n| n.id.raw());
                h.borrow_mut().forced_read_node = node;
                // The force consumes the probe, so retain the requesting node locally.
                DomHost::force_layout_if_written(&h, &d, read);
                let mut host = h.borrow_mut();
                host.forced_read_node = None;
                if matches!(field, Some("offsetWidth" | "offsetHeight")) {
                    // A synchronous flush still runs above. A known single
                    // box needs neither the scroller chain nor fragment unions.
                    if let Some((id, width, height)) = host.geometry_source.as_ref().and_then(|p| p.offset_size) {
                        if node == Some(id) {
                            let size = if field == Some("offsetWidth") { width } else { height };
                            return JsValue::Number(size as f64);
                        }
                    }
                }
                host.ensure_geometry();
            }
            match field {
                Some("computed") => DomHost::style_hidden_if_unstyled(&h, &d, args, false),
                Some("cstyle") => DomHost::style_hidden_if_unstyled(&h, &d, args, true),
                _ => {}
            }
            let fresh = d.style_fresh();
            let host = h.borrow();
            match (host.node(args), field) {
                // DOM-NODE-TABLE: the bindings make a wrapper for this node. Its type, plus 256
                // when the node is not in the bound document's tree (detached, or another
                // document's): only such a wrapper needs a handle of its own.
                (Some(node), Some("wrap")) => {
                    node.set_wrapped();
                    let mut top = node.clone();
                    while let Some(up) = top.parent().or_else(|| top.shadow_host()) {
                        top = up;
                    }
                    let in_page = host.document.as_ref().is_some_and(|d| Rc::ptr_eq(d.root(), &top));
                    let JsValue::Number(t) = node_info(&node, "type", &host.templates.borrow(), None) else {
                        return JsValue::Null;
                    };
                    JsValue::Number(if in_page { t } else { t + 256.0 })
                }
                // `stale:style`: for the rows a read of style alone took (`cstyle`), which a
                // style-only build since the write brought up to date.
                (Some(_), Some("stale")) => {
                    let stale = d.written_since_layout() && !(why == Some("style") && fresh);
                    JsValue::String(if stale { "1".into() } else { String::new() })
                }
                // `laidout` without bringing anything up to date (a read of style alone).
                (Some(_), Some("haslayout")) => {
                    let laid = !host.geometry.is_empty() || host.geometry_source.is_some();
                    JsValue::String(if laid { "1".into() } else { String::new() })
                }
                (Some(node), Some("cstyle")) => JsValue::String(host.style_of(fresh, node.id.raw()).unwrap_or_default()),
                (Some(_), Some("laidout")) => {
                    JsValue::String(if host.geometry.is_empty() { String::new() } else { "1".into() })
                }
                (Some(node), Some("computed")) => JsValue::String(
                    host.computed_of(node.id.raw()).unwrap_or_default(),
                ),
                (Some(node), Some("offsetWidth" | "offsetHeight")) => {
                    let value = host.geometry.get(&node.id.raw()).map_or(0.0, |g| {
                        if field == Some("offsetWidth") { g.width } else { g.height }
                    });
                    JsValue::Number(value as f64)
                }
                (Some(node), Some("geom")) => match host.geometry.get(&node.id.raw()) {
                    Some(g) => {
                        // A non-finite edge would make getBoundingClientRect
                        // report NaN, and parseInt of that feeds elementFromPoint
                        // a double WebIDL rejects.
                        let n = |v: f32| if v.is_finite() { v } else { 0.0 };
                        // The first two and the last two are for rects: where
                        // the scrollers, sticky boxes and transforms put the
                        // box. The rest, `offsetTop` among them, leave the
                        // scrollers and transforms out.
                        let moved = host.moved_by(g);
                        let (x, y) = (g.x + moved.stuck.0, g.y + moved.stuck.1);
                        let (rx, ry, rw, rh) = host
                            .transformed_rect(g)
                            .unwrap_or((x - moved.scrolled.0, y - moved.scrolled.1, g.width, g.height));
                        // The rect's reader takes the window's scroll off.
                        let page = if g.held { host.window_scroll() } else { (0.0, 0.0) };
                        JsValue::String(format!(
                            "{} {} {} {} {} {} {} {} {} {} {} {} {} {} {}",
                            n(rx + page.0), n(ry + page.1), n(g.width), n(g.height), n(g.border_left), n(g.border_top),
                            n(g.client_width), n(g.client_height), n(g.scroll_width), n(g.scroll_height), g.position,
                            n(x), n(y), n(rw), n(rh)
                        ))
                    }
                    None => JsValue::String(String::new()),
                },
                // "x y" of an element that can scroll now, else "".
                (Some(node), Some("scroll")) => {
                    let raw = node.id.raw();
                    if host.geometry.get(&raw).is_some_and(|g| g.scrolls) {
                        let scrolls = host.element_scrolls.borrow();
                        let (x, y) = scrolls.offsets.get(&raw).copied().unwrap_or((0.0, 0.0));
                        JsValue::String(format!("{x} {y}"))
                    } else {
                        JsValue::String(String::new())
                    }
                }
                // What scrolling to this element moves: "w" when the window
                // does ("f" under a fixed box), then the scrollers, innermost
                // first. "" when it has no box.
                (Some(node), Some("scrollChain")) => match host.geometry.get(&node.id.raw()) {
                    Some(g) => {
                        let mut fixed = false;
                        let mut up = Some(node.clone());
                        while let (false, Some(n)) = (fixed, up) {
                            fixed = host.geometry.get(&n.id.raw()).is_some_and(|g| g.position == 2);
                            up = n.parent();
                        }
                        let mut chain = String::from(if fixed { "f" } else { "w" });
                        for scroller in scrolling_chain_ids(&host.geometry, g.scroller) {
                            chain.push_str(&format!(" {scroller}"));
                        }
                        JsValue::String(chain)
                    }
                    None => JsValue::String(String::new()),
                },
                (Some(node), Some("innerText")) if node.is_element() => {
                    let style = |n: &rustkit_dom::Node| {
                        host.style_of(fresh, n.id.raw()).and_then(|l| inner_text::Computed::from_lines(&l))
                    };
                    JsValue::String(inner_text::inner_text(&node, &style))
                }
                (Some(node), Some(field)) => {
                    node_info(&node, field, &host.templates.borrow(), host.document.as_ref())
                }
                _ => JsValue::Null,
            }
        }),
    )?;

    // scroll_element(gen, id, x, y): store where script scrolled an element.
    reg.with_host("__rustkit_dom_scroll_element", 4, |h, args| {
        let host = h.borrow();
        if let (Some(node), Some(x), Some(y)) = (host.node(args), number_arg(args, 2), number_arg(args, 3)) {
            let mut scrolls = host.element_scrolls.borrow_mut();
            scrolls.offsets.insert(node.id.raw(), (x, y));
            scrolls.generation += 1;
            scrolls.unpainted = true;
        }
        JsValue::Undefined
    })?;

    // animate(gen, id, entries): what Web Animations put on an element's
    // animated-style layer, as JSON `[[property, value, composite], ...]`
    // in animation order, or null to take the layer off. A script write
    // that lays the page out (the layer is read by the build).
    reg.with_all("__rustkit_dom_animate", 3, |h, d, _, l, args| {
        let host = h.borrow();
        let Some(node) = host.node(args) else {
            return JsValue::Undefined;
        };
        let entries: Option<Vec<(String, String, String)>> = match args.get(2) {
            Some(JsValue::String(json)) => serde_json::from_str(json).ok(),
            _ => None,
        };
        let mut layer = host.animated.borrow_mut();
        // What the layer held and holds for the element: the reads a
        // change can reach are those of both (LAT7c).
        let (changed, reads) = match entries {
            Some(entries) => {
                let reads = layer_reads(entries.iter().map(|e| e.0.as_str()));
                let old = layer.script.insert(node.id.raw(), entries.clone());
                let old_reads = old.as_ref().map_or(Some(0), |o| layer_reads(o.iter().map(|e| e.0.as_str())));
                (old.as_ref() != Some(&entries), reads.zip(old_reads).map(|(a, b)| a | b))
            }
            None => match layer.script.remove(&node.id.raw()) {
                Some(old) => (true, layer_reads(old.iter().map(|e| e.0.as_str()))),
                None => (false, None),
            },
        };
        if changed {
            layer.generation += 1;
            match reads {
                // Paint properties only: the boxes did not move.
                Some(reads) => d.mark_animation_paint(crate::DomDirty::Layout, reads),
                None => d.mark_animation_layer(crate::DomDirty::Layout, "animation"),
            }
            // The element restyles as if its inline style changed, so
            // the next build walks it rather than keep its box.
            l.borrow_mut().push(MutationRecord {
                node: node.id.raw(),
                kind: MutationKind::Style,
                attr: None,
                old: None,
                child: None,
                gap: None,
            });
        }
        JsValue::Undefined
    })?;
    // cssAnimations(): the engine's CSS animations and transitions as of
    // the last layout, as JSON, for `getAnimations()`.
    reg.with_host("__rustkit_dom_css_animations", 0, |h, _| {
        let host = h.borrow();
        let layer = host.animated.borrow();
        let items: Vec<String> = layer
            .css
            .iter()
            .map(|a| {
                format!(
                    "{{\"id\":{},\"node\":{},\"pseudo\":{},\"kind\":{:?},\"index\":{},\"name\":{},\"start\":{},\"paused\":{},\"delay\":{},\
                     \"duration\":{},\"iterations\":{},\"direction\":{:?},\"fill\":{:?},\"easing\":{},\"ended\":{}}}",
                    a.id,
                    a.node,
                    a.pseudo.map_or("null".to_string(), |p| format!("{p:?}")),
                    a.kind,
                    a.index,
                    serde_json::to_string(&a.name).unwrap_or_default(),
                    a.start_ms,
                    a.paused_ms.map_or("null".to_string(), |p| p.to_string()),
                    a.delay_ms,
                    a.duration_ms,
                    if a.iterations.is_infinite() { "null".to_string() } else { a.iterations.to_string() },
                    a.direction,
                    a.fill,
                    serde_json::to_string(&a.easing).unwrap_or_default(),
                    a.ended
                )
            })
            .collect();
        JsValue::String(format!("[{}]", items.join(",")))
    })?;
    // animated(gen, id, property): whether the property is animated on the
    // element, by script's layer or by a CSS animation or transition, so a
    // computed read keeps the published (animated) row over the inline
    // text (#861's at-once read of a plain inline value).
    reg.with_host("__rustkit_dom_animated", 3, |h, args| {
        let host = h.borrow();
        let (Some(node), Some(property)) = (host.node(args), string_arg(args, 2)) else {
            return JsValue::Boolean(false);
        };
        let layer = host.animated.borrow();
        let raw = node.id.raw();
        let by_script = layer
            .script
            .get(&raw)
            .is_some_and(|entries| entries.iter().any(|(p, _, _)| p == property));
        let by_css = layer
            .css_props
            .get(&raw)
            .is_some_and(|props| props.iter().any(|p| p == property));
        JsValue::Boolean(by_script || by_css)
    })?;
    // cssControl(gen, id, kind, animationId, op): script's pause/play/
    // cancel/finish of one of them, by the engine's animation id; the
    // engine applies it at its next build.
    reg.with_host_dirty("__rustkit_dom_css_control", 5, |h, d, args| {
        let host = h.borrow();
        let Some(node) = host.node(args) else {
            return JsValue::Undefined;
        };
        let (Some(JsValue::String(kind)), Some(id), Some(JsValue::String(op))) =
            (args.get(2), number_arg(args, 3), args.get(4))
        else {
            return JsValue::Undefined;
        };
        host.animated.borrow_mut().controls.push(CssAnimationControl {
            id: id.max(0.0) as u64,
            node: node.id.raw(),
            kind: kind.clone(),
            op: op.clone(),
        });
        d.mark(crate::DomDirty::Layout, "animation", crate::Logged::No);
        JsValue::Undefined
    })?;

    // noteWheel(listening, blocking): whether a wheel or mousewheel
    // listener or handler is registered now, and whether one of them is
    // not passive. Kept up to date as listeners come and go.
    reg.with_host("__rustkit_dom_note_wheel", 2, |h, args| {
        let host = h.borrow();
        let attribute = host.wheel_handler_attribute.get();
        host.wants_wheel.set(matches!(args.first(), Some(JsValue::Boolean(true))) || attribute);
        host.wheel_blocking.store(matches!(args.get(1), Some(JsValue::Boolean(true))) || attribute, std::sync::atomic::Ordering::Release);
        JsValue::Null
    })?;

    // wheelAttribute(): a wheel handler attribute was parsed or written.
    reg.with_host("__rustkit_dom_wheel_attribute", 0, |h, _| {
        JsValue::Boolean(h.borrow().wheel_handler_attribute.get())
    })?;

    // rangeTextRects(gen, "node from to;node from to;..."): where the
    // characters [from, to) of each of those text nodes are (offsets in
    // UTF-16 units, as a Range has them), as a JSON array with one flat
    // [x, y, w, h, ...] array per node, in document coordinates; an empty
    // one before a layout or for a node with no box. One call for a whole
    // range: a selection over a long page asks about thousands of nodes.
    reg.with_host_dirty("__rustkit_dom_range_text_rects", 2, |h, d, args| {
        DomHost::ensure_fresh_geometry(h, d, "text_rects");
        let host = h.borrow();
        let asks = string_arg(args, 1).unwrap_or("");
        let document = args.first().and_then(|g| host.document_for(g));
        let answers: Vec<String> = asks
            .split(';')
            .filter(|ask| !ask.is_empty())
            .map(|ask| {
                let mut numbers = ask.split(' ').filter_map(|n| n.parse::<usize>().ok());
                let (Some(id), Some(from), Some(to)) = (numbers.next(), numbers.next(), numbers.next()) else {
                    return "[]".to_string();
                };
                let (Some(rects), Some(node)) =
                    (host.text_rects.as_ref(), document.and_then(|d| d.get_node(NodeId::new(id))))
                else {
                    return "[]".to_string();
                };
                let NodeType::Text(data) = &node.node_type else {
                    return "[]".to_string();
                };
                let (from, to) = (text_offsets(data, from), text_offsets(data, to));
                let flat: Vec<String> = rects(id, (from.0, to.0), (from.1, to.1))
                    .iter()
                    .flat_map(|r| r.iter().map(|v| if v.is_finite() { v.to_string() } else { "0".to_string() }))
                    .collect();
                format!("[{}]", flat.join(","))
            })
            .collect();
        JsValue::String(format!("[{}]", answers.join(",")))
    })?;

    // svgHit(gen, svg, x, y, width, height): the shape of an `<svg>` a point
    // is on (from the top left of its content box, whose size is given),
    // as its NodeId; -1 when it is on none.
    reg.with_host("__rustkit_dom_svg_hit", 6, |h, args| {
        let host = h.borrow();
        let number = |i: usize| match args.get(i) {
            Some(JsValue::Number(n)) if n.is_finite() => Some(*n),
            _ => None,
        };
        let (Some(svg), Some(x), Some(y), Some(w), Some(height)) =
            (host.node(args), number(2), number(3), number(4), number(5))
        else {
            return JsValue::Number(-1.0);
        };
        crate::svg_geometry::shape_at(&svg, (x, y), (w, height))
            .map_or(JsValue::Number(-1.0), |id| JsValue::Number(id as f64))
    })?;

    // hit(x, y): the node under a viewport point, or null before a layout
    // and on a miss. A layout's hit test wins; published boxes are the
    // stand-in when a test wrote them by hand.
    reg.with_host_dirty("__rustkit_dom_hit", 2, |h, d, args| {
        DomHost::ensure_fresh_geometry(h, d, "hit_test");
        let host = h.borrow();
        if host.geometry.is_empty() {
            return JsValue::Null;
        }
        let (Some(x), Some(y)) = (number_arg(args, 0), number_arg(args, 1)) else {
            return JsValue::Null;
        };
        // With a layout, a point no box is under answers -1: the
        // root element's, in the wrappers.
        if let Some(tester) = host.hit_tester.clone() {
            return tester(x, y, host.window_scroll())
                .map_or(JsValue::Number(-1.0), |id| JsValue::Number(id as f64));
        }
        box_hit(&host, x, y).map_or(JsValue::Null, |id| JsValue::Number(id as f64))
    })?;

    reg.with_host("__rustkit_dom_attr", 3, |h, args| {
        let host = h.borrow();
        let (Some(node), Some(name)) = (host.node(args), string_arg(args, 2)) else {
            return JsValue::Null;
        };
        // HTML attribute names are matched ASCII-lowercased.
        let name = if is_html_element(&node) {
            name.to_ascii_lowercase()
        } else {
            name.to_string()
        };
        node.get_attribute(&name)
            .map_or(JsValue::Null, |v| JsValue::String(v.to_string()))
    })?;

    reg.with_all("__rustkit_dom_mutate", 5, |h, d, m, l, args| {
        let host = h.borrow();
        let records = mutate_records(&host, args);
        let (reach, cause) = mutate_reach(&host, args, d);
        match mutate(&host, args) {
            Ok(no_frames) => {
                let logged = if records.is_empty() { crate::Logged::No } else { crate::Logged::Yes };
                let mut log = l.borrow_mut();
                for record in records {
                    log.push(record);
                }
                drop(log);
                trace_dirty(&host, args, DomDirty::Style);
                note_mutation(m, DomDirty::Style, MutationKind::ChildList, || {
                    node_label(&host, args, 2)
                });
                // Pin §3.3: a structure insert/remove/move restyles.
                reach.mark(d, DomDirty::Style, cause, logged);
                JsValue::Boolean(no_frames)
            }
            Err(name) => JsValue::String(name.to_string()),
        }
    })?;

    // write(gen, op, id, a, b): a string answer is the DOMException name
    // to throw; anything else is the result (a new node's id, or null).
    let (h, d, m, l) = (
        reg.host.clone(),
        reg.dirty.clone(),
        reg.mutations.clone(),
        reg.log.clone(),
    );
    reg.runtime.register_host_function_by_op(
        "__rustkit_dom_write",
        5,
        1,
        Box::new(move |args| dom_write(&h, &d, &m, &l, args)),
    )?;

    // NATIVE-SETPROPERTY: an element's inline style (`el.style`) read and written in Rust
    // (`inline_style`). style_read(gen, id, op, arg): `value` / `priority` of the property named `arg`,
    // `item` (`arg` an index), `length`, `text` (cssText). style_write(gen, id, op, name, value,
    // priority): `set` answers whether the attribute was written, `remove` the value the property had
    // (written exactly when it had one); either answers -1 when the element is not found. A write
    // takes `__rustkit_dom_write`'s own path (`dom_write`), as `setAttribute('style', text)` does.
    reg.with_host("__rustkit_style_read", 4, |h, args| {
        let host = h.borrow();
        let Some(node) = host.node(args) else {
            return JsValue::Number(-1.0);
        };
        let raw = node.get_attribute("style");
        let decls = host.style_decls(node.id.raw(), raw.as_deref().unwrap_or(""));
        match string_arg(args, 2).unwrap_or("") {
            "value" | "priority" => {
                let name = crate::inline_style::property_name(string_arg(args, 3).unwrap_or(""));
                let found = decls.iter().find(|d| d.name == name.as_ref());
                JsValue::String(match (string_arg(args, 2), found) {
                    (Some("value"), Some(d)) => d.value.clone(),
                    (_, Some(d)) if d.important => "important".to_string(),
                    _ => String::new(),
                })
            }
            "item" => {
                let i = number_arg(args, 3).unwrap_or(0.0);
                JsValue::String(
                    decls.get(i as usize).filter(|_| i >= 0.0).map(|d| d.name.clone()).unwrap_or_default(),
                )
            }
            "length" => JsValue::Number(decls.len() as f64),
            // An empty or absent attribute reads as no text at all.
            "text" if raw.as_deref().is_some_and(|t| !t.is_empty()) => {
                JsValue::String(crate::inline_style::serialize_decls(&decls))
            }
            _ => JsValue::String(String::new()),
        }
    })?;
    reg.with_all("__rustkit_style_write", 6, |h, d, m, l, args| {
        let found = h.borrow().node(args).map(|node| {
            let raw = node.get_attribute("style");
            (node.id.raw(), h.borrow().style_decls(node.id.raw(), raw.as_deref().unwrap_or("")))
        });
        let Some((id, decls)) = found else {
            return JsValue::Number(-1.0);
        };
        let name = string_arg(args, 3).unwrap_or("");
        let (answer, written) = match string_arg(args, 2).unwrap_or("") {
            "remove" => {
                let (old, written) = crate::inline_style::remove_property(&decls, name);
                (JsValue::String(old), written)
            }
            _ => {
                let written = crate::inline_style::set_property(
                    &decls,
                    name,
                    string_arg(args, 4).unwrap_or(""),
                    string_arg(args, 5).unwrap_or(""),
                );
                (JsValue::Boolean(written.is_some()), written)
            }
        };
        if let Some(decls) = written {
            let text = crate::inline_style::serialize_decls(&decls);
            // The next read or write of this text needs no parse, when the list reads back as itself
            // (the JS copy's `exactOf`). Kept before the write: a write the page's own code changes
            // again (a custom element's callback) leaves other text, which is parsed.
            if crate::inline_style::reads_back_as_itself(&decls) {
                h.borrow().keep_style_decls(id, &text, decls);
            }
            let write_args =
                [args[0].clone(), JsValue::String("setAttr".into()), JsValue::Number(id as f64), JsValue::String("style".into()), JsValue::String(text)];
            if let JsValue::String(_) = dom_write(h, d, m, l, &write_args) {
                return JsValue::Number(-1.0);
            }
        }
        answer
    })?;

    // Whether script has written to the DOM since the engine last took the
    // mark, i.e. whether the published geometry is stale and a layout is owed.
    reg.with_host_dirty("__rustkit_dom_dirty", 0, |_, d, _| {
        JsValue::Boolean(d.get() != DomDirty::Clean)
    })?;

    // `__rustkit_parse_color(text)`: the colour as lowercase `#rrggbb` through the engine's CSS colour parser, or
    // null when it is not an opaque colour (the colour input's value sanitization, web_blob.js).
    reg.plain("__rustkit_parse_color", 1, |args| {
        match string_arg(args, 0).and_then(rustkit_css::parse_color) {
            Some(c) if c.a >= 1.0 => JsValue::String(format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)),
            _ => JsValue::Null,
        }
    })?;

    reg.control_writer("__rustkit_dom_value", None, control_value)?;
    reg.control_writer("__rustkit_dom_indeterminate", Some("indeterminate"), |host, args| {
        (JsValue::Null, control_indeterminate(host, args))
    })?;
    reg.control_writer("__rustkit_dom_checked", Some("checked"), |host, args| {
        (JsValue::Null, control_checked(host, args))
    })?;

    // With the page's frames that made the request, for the embedder's log
    // (NAV-FORMS): submissions and navigations are rare, so the walk is cheap.
    let h = reg.host.clone();
    reg.runtime.register_host_function_with_stack(
        "__rustkit_dom_submit",
        3,
        Box::new(move |args, frames| {
            form_submit(&mut h.borrow_mut(), args, frames);
            JsValue::Null
        }),
    )?;

    // `stop()`: window.stop(). Nothing is loading here; the engine takes the flag.
    reg.with_host("__rustkit_dom_stop", 0, |h, _| {
        h.borrow_mut().stop_script_navigations();
        JsValue::Null
    })?;

    // `navigate(url, replace, kind, policy)`: script asked for another document at this
    // absolute URL, replacing the current history entry or not; `kind` says what
    // asked (`link`, `assign`, `replace`, `reload`, `refresh`); `policy` is a link's
    // own referrer policy, or empty. Nothing navigates here; the embedder takes the request.
    let h = reg.host.clone();
    reg.runtime.register_host_function_with_stack(
        "__rustkit_dom_navigate",
        4,
        Box::new(move |args, frames| {
            if let Some(JsValue::String(url)) = args.first() {
                let replace = matches!(args.get(1), Some(JsValue::Boolean(true)));
                let kind = match args.get(2) {
                    Some(JsValue::String(kind)) => kind.clone(),
                    _ => "assign".to_string(),
                };
                let mut host = h.borrow_mut();
                let policy = match args.get(3) {
                    Some(JsValue::String(policy)) => policy.clone(),
                    _ => String::new(),
                };
                host.navigation_requests.push((url.clone(), replace));
                host.navigation_initiators.push((kind, frames));
                host.navigation_policies.push(policy);
                drop(host);
                crate::note_location(url, replace);
            }
            JsValue::Null
        }),
    )?;

    // `inserted_script(id, url, in_order, crossorigin)`: script inserted this element
    // with this absolute `src`; `in_order` when it is not async (it runs
    // after the in-order scripts inserted before it); its `crossorigin` attribute or null.
    // Nothing is fetched here; the engine takes the queue, with where the page inserted it.
    let h = reg.host.clone();
    reg.runtime.register_host_function_with_caller(
        "__rustkit_dom_inserted_script",
        4,
        Box::new(move |args, caller| {
            if let (Some(JsValue::Number(id)), Some(JsValue::String(url))) = (args.first(), args.get(1)) {
                let in_order = matches!(args.get(2), Some(JsValue::Boolean(true)));
                let mut host = h.borrow_mut();
                // Bounds what a page can park between two engine drains.
                if host.inserted_scripts.len() < 256 {
                    host.inserted_scripts.push(crate::InsertedScript {
                        node: *id as usize,
                        url: url.clone(),
                        in_order,
                        inserted_by: caller,
                        inserted_at: std::time::Instant::now(),
                        crossorigin: match args.get(3) {
                            Some(JsValue::String(value)) => Some(value.clone()),
                            _ => None,
                        },
                    });
                }
            }
            JsValue::Null
        }),
    )?;

    // `set_adopted(gen, id, json)`: CSS text of `node`'s adoptedStyleSheets,
    // a JSON array of strings in array order. An empty string is a disabled
    // sheet. The next layout applies them. Nothing is injected into the tree.
    reg.with_host_dirty("__rustkit_dom_set_adopted", 3, |h, d, args| {
        let host = h.borrow();
        let Some(node) = host.node(args) else {
            return JsValue::Null;
        };
        let Some(json) = string_arg(args, 2) else {
            return JsValue::Null;
        };
        let Ok(texts) = serde_json::from_str::<Vec<String>>(json) else {
            return JsValue::Null;
        };
        node.set_adopted_styles(texts);
        // #2950: a shadow root's sheets reach its host's flat subtree only (`:host`, the tree,
        // `::slotted`): logged on the host. The document's reach the page: no record.
        let logged = match node.shadow_host() {
            Some(shadow_host) => log_tree(&host, &shadow_host),
            None => crate::Logged::No,
        };
        d.mark(DomDirty::Style, "sheet", logged);
        JsValue::Null
    })?;

    // `register_property(name, syntax, inherits, initialValue)`:
    // `CSS.registerProperty()` (css-properties-values-api-1 §3.1). The
    // descriptor is validated here and kept on the document as `@property`
    // text, which the next layout reads after the document's sheets.
    // Answers `''`, or the DOMException name to throw.
    reg.with_host_dirty("__rustkit_dom_register_property", 4, |h, d, args| {
        let host = h.borrow();
        let Some(document) = host.document.clone() else {
            return JsValue::String(String::new());
        };
        let name = string_arg(args, 0).unwrap_or("");
        let syntax = string_arg(args, 1).unwrap_or("*");
        let inherits = matches!(args.get(2), Some(JsValue::Boolean(true)));
        let initial = string_arg(args, 3);
        let registration = match rustkit_css::Registration::new(name, syntax, Some(inherits), initial) {
            Ok(r) => r,
            Err(e) => return JsValue::String(e.to_string()),
        };
        let rule = rustkit_css::registered_property::registration_rule(
            &registration.name,
            syntax,
            inherits,
            initial,
        );
        if !document.register_property(name, rule) {
            return JsValue::String("InvalidModificationError".into());
        }
        d.mark(DomDirty::Style, "sheet", crate::Logged::No);
        JsValue::String(String::new())
    })?;

    // `set_sheet_disabled(gen, id, on)`: an owned sheet's disabled flag.
    // The engine excludes this generation of the style or link sheet.
    reg.with_host_dirty("__rustkit_dom_set_sheet_disabled", 3, |h, d, args| {
        let host = h.borrow();
        let Some(node) = host.node(args) else {
            return JsValue::Null;
        };
        let Some(document) = args.first().and_then(|g| host.document_for(g)) else {
            return JsValue::Null;
        };
        let on = matches!(args.get(2), Some(JsValue::Boolean(true)));
        document.set_style_sheet_disabled(&node, on);
        d.mark(DomDirty::Style, "sheet", crate::Logged::No);
        JsValue::Null
    })?;

    // Its listener and handler errors go to the host natives (`__rk`).
    reg.runtime.install_with_host(wrappers_js())?;
    shadow::install(reg.runtime, host, dirty)?;
    node_apis::install(reg.runtime, host)
}

