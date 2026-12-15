//! The host function behind web_shadow.js. Shadow roots live in the Rust
//! DOM (rustkit-dom's `shadow.rs`): attaching one, finding a host's root or
//! a root's host, and slot assignment are all answered from that one tree,
//! the same one style, layout and paint read.

use super::{id_list, node_id, string_arg, SharedDomHost};
use crate::DomDirty;
use rustkit_dom::{ShadowRootInit, ShadowRootMode};
use rustkit_js::{JsError, JsRuntime, JsValue};
use std::rc::Rc;

/// `shadow(gen, op, id, a, b)`, for node `id`:
/// - "attach": attach a shadow root to host `id` in mode `a` ("open" or
///   "closed"); `b` holds `d` for delegatesFocus and `m` for manual slot
///   assignment. Answers the root's id, or the DOMException name to throw.
/// - "uaAttach": attach a closed user-agent shadow root to `id`, which may be an
///   element `attachShadow` refuses (a media element's controls, web_media_controls.js).
///   Answers the root's id, or null when `id` already has a root.
/// - "root": the host's shadow root, whatever its mode, or null.
/// - "host": the shadow root's host, or null for any other node.
/// - "init": the shadow root's "mode delegatesFocus slotAssignment", as
///   in `open 0 named`, or null for any other node.
/// - "assigned": the slot's assigned nodes, as an id list.
/// - "slot": the slot the node is assigned to, or null.
/// - "any": has any node of this document a shadow root?
/// - "retarget": DOM §2.7 "retarget" of node `id` against the node whose id is `a` (-1 for none): the
///   node itself, or the host of the shadow root it is in, repeated while that root does not include
///   `a` (RETARGET-ROOTNODE: one host call, not a script walk of the parents per listener).
/// - "named": the elements whose local name is `a`, in the document's (`id`'s) shadow-including tree
///   order (HTML §4.13.4 define, "upgrade candidates"): an element, then its shadow tree (open or
///   closed, whichever the host has), then its children. An id list; the walk is one host call
///   whatever the document holds (DEFINE-UPGRADE-SCAN).
/// - "path": DOM §2.9's parent chain from node `id`, in one host call: each node as `id:flags:root`
///   (flags 1: reached through its assigned slot, 2: a closed shadow root, 4: a slot reached so, in a
///   closed tree, 8: reached as a shadow root's host, 16: its tree's root is a shadow root; root: the id of the root of its tree). A node's
///   parent is its assigned slot, else its parent, else (a shadow root) its host: but not when `a` is
///   not `c` (the event is not composed) and the root is the one the walk began in. The chain ends
///   at the document (CLOSED-ROOT-COMPOSEDPATH).
/// - "define": `customElements.define` defined the name `a` (`id` is the
///   document); elements of that name are `:defined` from now on.
pub(super) fn install(
    runtime: &mut JsRuntime,
    host: &SharedDomHost,
    dirty: &Rc<crate::DirtyMark>,
) -> Result<(), JsError> {
    let h = host.clone();
    let d = dirty.clone();
    runtime.register_host_function(
        "__rustkit_dom_shadow",
        5,
        Box::new(move |args| {
            let host = h.borrow();
            let Some(document) = args.first().and_then(|g| host.document_for(g)) else {
                return JsValue::Null;
            };
            let Some(node) = host.node_at(args, 2) else {
                return JsValue::Null;
            };
            match string_arg(args, 1) {
                Some("attach") => {
                    let mode = match string_arg(args, 3) {
                        Some("closed") => ShadowRootMode::Closed,
                        _ => ShadowRootMode::Open,
                    };
                    let flags = string_arg(args, 4).unwrap_or("");
                    let init = ShadowRootInit {
                        mode,
                        delegates_focus: flags.contains('d'),
                        manual_slot_assignment: flags.contains('m'),
                    };
                    match document.attach_shadow(&node, init) {
                        Ok(root) => {
                            // The host's children stop rendering, until
                            // slotted. IDLE-RELAYOUT F3: a host not in the
                            // rendered document (a component's constructor,
                            // before it is inserted) changes nothing laid
                            // out; its insert is logged when it comes.
                            if super::rendered_connected(&node, document) {
                                // #2950: logged, so a dirty set restyles the host's flat subtree
                                // instead of the page.
                                let logged = super::log_tree(&host, &node);
                                d.mark(DomDirty::Style, "shadow", logged);
                            }
                            node_id(Some(root))
                        }
                        Err(_) => JsValue::String("NotSupportedError".into()),
                    }
                }
                Some("uaAttach") => match document.attach_ua_shadow(&node) {
                    Ok(root) => {
                        d.mark(DomDirty::Style, "shadow", crate::Logged::No);
                        node_id(Some(root))
                    }
                    Err(_) => JsValue::Null,
                },
                Some("root") => node_id(node.shadow_root()),
                Some("host") => node_id(node.shadow_host()),
                Some("init") => match node.shadow_root_init() {
                    Some(init) => JsValue::String(format!(
                        "{} {} {}",
                        match init.mode {
                            ShadowRootMode::Open => "open",
                            ShadowRootMode::Closed => "closed",
                        },
                        u8::from(init.delegates_focus),
                        if init.manual_slot_assignment {
                            "manual"
                        } else {
                            "named"
                        },
                    )),
                    None => JsValue::Null,
                },
                Some("assigned") => id_list(node.assigned_nodes()),
                Some("slot") => node_id(node.assigned_slot()),
                Some("any") => JsValue::Boolean(document.has_shadow_roots()),
                Some("retarget") => {
                    let against = host.node_at(args, 3);
                    node_id(Some(retarget(&node, against.as_ref())))
                }
                Some("path") => JsValue::String(event_path(&node, string_arg(args, 3) == Some("c"))),
                Some("named") => match string_arg(args, 3) {
                    Some(name) => id_list(shadow_including_named(&node, name)),
                    None => JsValue::Null,
                },
                Some("define") => {
                    if let Some(name) = string_arg(args, 3) {
                        document.define_custom_element(name);
                        // `:defined` rules now match elements of the name.
                        // IDLE-RELAYOUT F3: only when a sheet has one (the
                        // upgrade's own writes are logged as they come).
                        if host.defined_rules.as_ref().is_none_or(|rules| rules(document)) {
                            d.mark(DomDirty::Style, "shadow", crate::Logged::No);
                        }
                    }
                    JsValue::Null
                }
                _ => JsValue::Null,
            }
        }),
    )?;
    runtime.install_script(SHADOW_JS)?;
    Ok(())
}

/// DOM §2.7 "retarget" of `a` against `b`: `a`, or the outermost host of the shadow roots `a` is in that
/// `b` is not in. The walk of web_shadow.js's `rootNode`, `hostOf` and `includes`, in Rust.
fn retarget(a: &Rc<rustkit_dom::Node>, b: Option<&Rc<rustkit_dom::Node>>) -> Rc<rustkit_dom::Node> {
    let mut a = a.clone();
    loop {
        let mut root = a.clone();
        while let Some(parent) = root.parent() {
            root = parent;
        }
        // Only a shadow root has a host: any other root (a document, a detached tree) ends the walk.
        let Some(host) = root.shadow_host() else { return a };
        if let Some(b) = b {
            // `root` is a shadow-including inclusive ancestor of `b`.
            let mut n = Some(b.clone());
            while let Some(node) = n {
                if node.id == root.id {
                    return a;
                }
                n = node.parent().or_else(|| node.shadow_host());
            }
        }
        a = host;
    }
}

fn tree_root(n: &Rc<rustkit_dom::Node>) -> Rc<rustkit_dom::Node> {
    let mut root = n.clone();
    while let Some(parent) = root.parent() {
        root = parent;
    }
    root
}

fn is_closed_root(n: &Rc<rustkit_dom::Node>) -> bool {
    n.shadow_root_init().is_some_and(|init| matches!(init.mode, ShadowRootMode::Closed))
}

/// DOM §2.9's chain of parents from `start` ("path" above), as `id:flags:root` entries, `start` first.
fn event_path(start: &Rc<rustkit_dom::Node>, composed: bool) -> String {
    let first_root = tree_root(start);
    let (mut cur, mut root, mut via) = (start.clone(), first_root.clone(), 0u8);
    let mut out = String::new();
    loop {
        let mut flags = via;
        if is_closed_root(&cur) {
            flags |= 2;
        }
        if via & 1 != 0 && is_closed_root(&root) {
            flags |= 4;
        }
        if root.shadow_host().is_some() {
            flags |= 16;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&format!("{}:{}:{}", cur.id.raw(), flags, root.id.raw()));
        let (next, how) = if let Some(slot) = cur.assigned_slot() {
            (slot, 1)
        } else if let Some(parent) = cur.parent() {
            (parent, 0)
        } else if let Some(host) = cur.shadow_host() {
            if !composed && cur.id == first_root.id {
                return out;
            }
            (host, 8)
        } else {
            return out;
        };
        cur = next;
        via = how;
        if how != 0 {
            root = tree_root(&cur);
        }
    }
}

/// The elements named `name` (a local name) under `root`, in shadow-including tree order. An explicit
/// stack, not recursion: a document nested ten thousand deep must not overflow the host's stack, as
/// the script walk this replaces would have overflowed Boa's instead.
fn shadow_including_named(root: &Rc<rustkit_dom::Node>, name: &str) -> Vec<Rc<rustkit_dom::Node>> {
    let mut out = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(node) = stack.pop() {
        if node.is_element() {
            if node.tag_name().is_some_and(|tag| tag.eq_ignore_ascii_case(name)) && !Rc::ptr_eq(&node, root) {
                out.push(node.clone());
            }
            // The children go on first so the shadow tree, pushed last, is walked first.
            stack.extend(node.children().into_iter().rev());
            if let Some(shadow) = node.shadow_root() {
                stack.push(shadow);
            }
        } else {
            stack.extend(node.children().into_iter().rev());
        }
    }
    out
}

/// Hands web_shadow.js the host function and the wrapper internals it
/// needs, under a name it deletes when it loads.
const SHADOW_JS: &str = r#"
(function (g) {
    var I = g.__rkNodeInternals, SH = __rustkit_dom_shadow;
    delete g.__rustkit_dom_shadow;
    function call(op, node, a, b) {
        var s = I.slotOf(node), gen = I.gen();
        return s.gen === gen ? SH(gen, op, s.id, a, b) : null;
    }
    function nodes(ids) {
        return typeof ids === 'string' && ids !== '' ? ids.split(' ').map(function (id) { return I.wrap(Number(id)); }) : [];
    }
    // A fragment the DOM links to a host is a ShadowRoot.
    I.setFragmentProto(function (id) {
        return g.ShadowRoot && SH(I.gen(), 'init', id) !== null ? g.ShadowRoot.prototype : g.DocumentFragment.prototype;
    });
    Object.defineProperty(g, '__rkShadowInternals', {
        value: {
            call: call,
            node: function (op, node, a, b) { return I.wrap(call(op, node, a, b)); },
            // DOM §2.7 retarget in one host call; undefined when `a` is not a node of this document (the
            // Window, another document's node), which web_shadow.js then walks itself.
            retarget: function (a, b) {
                var sa, sb = -1, gen = I.gen();
                try { sa = I.slotOf(a); } catch (e) { return undefined; }
                if (sa.gen !== gen) return undefined;
                if (b != null && b !== g) {
                    try { var s = I.slotOf(b); if (s.gen === gen) sb = s.id; } catch (e) { sb = -1; }
                }
                var id = SH(gen, 'retarget', sa.id, sb);
                return typeof id === 'number' ? I.wrap(id) : undefined;
            },
            // DOM §2.9's parent chain of a node in one host call ("path" above): the nodes, their flags
            // and the id of each one's tree root, or undefined for a node of no tree here.
            path: function (n, composed) {
                var s, gen = I.gen();
                try { s = I.slotOf(n); } catch (e) { return undefined; }
                if (s.gen !== gen) return undefined;
                var text = SH(gen, 'path', s.id, composed ? 'c' : '');
                if (typeof text !== 'string' || text === '') return undefined;
                var parts = text.split(' '), out = { nodes: [n], flags: [], ids: [], roots: [] };
                for (var i = 0; i < parts.length; i++) {
                    var f = parts[i].split(':');
                    if (i > 0) out.nodes.push(I.wrap(Number(f[0])));
                    out.ids.push(Number(f[0])); out.flags.push(Number(f[1])); out.roots.push(Number(f[2]));
                }
                return out;
            },
            nodes: function (op, node, a, b) { return nodes(call(op, node, a, b)); }
        },
        configurable: true
    });
})(globalThis);
"#;
