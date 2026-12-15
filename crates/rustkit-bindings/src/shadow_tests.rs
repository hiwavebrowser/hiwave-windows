//! Shadow DOM, the script-visible half (web_shadow.js): attachShadow, the
//! ShadowRoot, slot assignment, and events through a shadow boundary.

use super::*;

const PAGE: &str = "<html><body><div id=host><span id=a slot=x>A</span><b id=b>B</b>tail</div><p id=plain></p><x-widget id=w></x-widget></body></html>";

fn bound() -> DomBindings {
    let b = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    b.set_document(Rc::new(Document::parse_html(PAGE).unwrap())).unwrap();
    b.evaluate("var log = []; var host = document.getElementById('host');").unwrap();
    b
}

fn ev(b: &DomBindings, script: &str) -> String {
    match b.evaluate(script).unwrap() {
        JsValue::String(s) => s,
        JsValue::Boolean(x) => x.to_string(),
        JsValue::Number(n) => format!("{n}"),
        JsValue::Undefined => "undefined".into(),
        JsValue::Null => "null".into(),
        other => format!("{other:?}"),
    }
}

fn thrown(b: &DomBindings, script: &str) -> String {
    ev(b, &format!("(function () {{ try {{ {script} }} catch (e) {{ return e.name; }} return 'no error'; }})()"))
}

#[test]
fn attachshadow_makes_a_shadow_root_and_validates() {
    let b = bound();
    assert_eq!(
        ev(&b, "var root = host.attachShadow({ mode: 'open' }); [root instanceof ShadowRoot, root instanceof DocumentFragment, root.nodeType, root.host === host, root.mode, host.shadowRoot === root, root.delegatesFocus, root.slotAssignment].join()"),
        "true,true,11,true,open,true,false,named"
    );
    assert_eq!(thrown(&b, "host.attachShadow({ mode: 'open' });"), "NotSupportedError", "one shadow root per host");
    assert_eq!(thrown(&b, "document.createElement('a').attachShadow({ mode: 'open' });"), "NotSupportedError", "not a valid host");
    assert_eq!(thrown(&b, "document.getElementById('plain').attachShadow({ mode: 'bogus' });"), "TypeError");
    assert_eq!(thrown(&b, "document.getElementById('plain').attachShadow();"), "TypeError");
    // Valid hosts: the listed built-ins, and autonomous custom elements.
    assert_eq!(thrown(&b, "document.getElementById('plain').attachShadow({ mode: 'open' });"), "no error");
    assert_eq!(thrown(&b, "document.getElementById('w').attachShadow({ mode: 'closed' });"), "no error");
    assert_eq!(thrown(&b, "document.createElement('font-face').attachShadow({ mode: 'open' });"), "NotSupportedError");
}

#[test]
fn a_closed_root_is_not_reachable_through_shadowroot() {
    let b = bound();
    assert_eq!(
        ev(&b, "var closed = host.attachShadow({ mode: 'closed' }); [String(host.shadowRoot), closed.mode, closed.host === host].join()"),
        "null,closed,true"
    );
}

#[test]
fn the_shadow_tree_is_separate_from_the_light_tree() {
    let b = bound();
    b.evaluate("var root = host.attachShadow({ mode: 'open' }); root.innerHTML = '<p id=in>inside</p><slot></slot>';").unwrap();
    // The light children are untouched.
    assert_eq!(ev(&b, "host.childNodes.length + ':' + host.children.length + ':' + host.innerHTML"), "3:2:<span id=\"a\" slot=\"x\">A</span><b id=\"b\">B</b>tail");
    // Queries from the document do not pierce; queries on the root do.
    assert_eq!(ev(&b, "[String(document.getElementById('in')), String(document.querySelector('#in')), root.getElementById('in').textContent, root.firstElementChild.id, root.children.length].join()"), "null,null,inside,in,2");
    assert_eq!(ev(&b, "root.innerHTML"), "<p id=\"in\">inside</p><slot></slot>");
    assert_eq!(ev(&b, "root.firstChild.getRootNode() === root"), "true");
    assert_eq!(ev(&b, "root.firstChild.getRootNode({ composed: true }) === document"), "true");
    assert_eq!(ev(&b, "[root.isConnected, root.firstChild.isConnected, host.contains(root.firstChild), document.contains(root.firstChild)].join()"), "true,true,false,false");
}

#[test]
fn a_shadow_node_of_a_detached_host_is_not_connected() {
    let b = bound();
    assert_eq!(
        ev(&b, "var d = document.createElement('div'); var r = d.attachShadow({ mode: 'open' }); r.innerHTML = '<i></i>'; var c1 = r.firstChild.isConnected; document.body.appendChild(d); [c1, r.firstChild.isConnected].join()"),
        "false,true"
    );
}

#[test]
fn slots_get_the_light_children_by_name() {
    let b = bound();
    b.evaluate("var root = host.attachShadow({ mode: 'open' }); root.innerHTML = '<slot name=x id=sx></slot><slot id=sd><i id=fb>fallback</i></slot>';").unwrap();
    assert_eq!(
        ev(&b, "var sx = root.getElementById('sx'), sd = root.getElementById('sd'); [sx.name, sd.name === '', sx.assignedNodes().map(function (n) { return n.id; }).join('+'), sd.assignedNodes().map(function (n) { return n.nodeName; }).join('+'), sd.assignedElements().map(function (n) { return n.id; }).join('+')].join()"),
        "x,true,a,B+#text,b"
    );
    // assignedSlot, through an open root.
    assert_eq!(ev(&b, "[document.getElementById('a').assignedSlot === sx, document.getElementById('b').assignedSlot === sd, host.lastChild.assignedSlot === sd, String(host.assignedSlot)].join()"), "true,true,true,null");
    // No light child for a slot: assignedNodes is empty; flatten gives the fallback.
    b.evaluate("root.innerHTML = '<slot name=none id=sn><i id=fb>fallback</i></slot>';").unwrap();
    assert_eq!(ev(&b, "var sn = root.getElementById('sn'); [sn.assignedNodes().length, sn.assignedNodes({ flatten: true }).map(function (n) { return n.id; }).join()].join()"), "0,fb");
}

#[test]
fn a_nested_slot_flattens_through() {
    let b = bound();
    // host's shadow has <slot id=outer>; an inner widget (in that shadow) slots it again.
    b.evaluate(
        "var outerRoot = host.attachShadow({ mode: 'open' }); outerRoot.innerHTML = '<div id=inner><slot id=so></slot></div>';\
         var inner = outerRoot.getElementById('inner'); var innerRoot = inner.attachShadow({ mode: 'open' }); innerRoot.innerHTML = '<slot id=si></slot>';",
    )
    .unwrap();
    // inner's light child is <slot id=so>, assigned to si; flattening reaches host's light children, except
    // the span: its slot=x names no slot in this shadow tree, so it is assigned to none.
    assert_eq!(ev(&b, "var si = innerRoot.getElementById('si'); si.assignedElements().map(function (n) { return n.id; }).join()"), "so");
    assert_eq!(ev(&b, "si.assignedNodes({ flatten: true }).map(function (n) { return n.nodeName; }).join('+')"), "B+#text");
}

#[test]
fn a_composed_event_leaves_the_shadow_root_and_is_retargeted() {
    let b = bound();
    b.evaluate(
        "var root = host.attachShadow({ mode: 'open' }); root.innerHTML = '<button id=btn></button>'; var btn = root.getElementById('btn');\
         host.addEventListener('ping', function (e) { log.push('host:' + e.target.id + ':' + (e.currentTarget === host)); });\
         root.addEventListener('ping', function (e) { log.push('root:' + e.target.id); });\
         btn.addEventListener('ping', function (e) { log.push('btn:' + e.target.id); });\
         document.addEventListener('ping', function (e) { log.push('doc:' + e.target.id); });\
         btn.dispatchEvent(new Event('ping', { bubbles: true, composed: true }));",
    )
    .unwrap();
    assert_eq!(ev(&b, "log.join()"), "btn:btn,root:btn,host:host:true,doc:host");
    // After dispatch the target is the outermost host.
    assert_eq!(ev(&b, "var e2 = new Event('pong', { bubbles: true, composed: true }); btn.dispatchEvent(e2); e2.target === host"), "true");
}

#[test]
fn a_non_composed_event_stops_at_the_shadow_root() {
    let b = bound();
    b.evaluate(
        "var root = host.attachShadow({ mode: 'open' }); root.innerHTML = '<button id=btn></button>'; var btn = root.getElementById('btn');\
         host.addEventListener('ping', function () { log.push('host'); }); root.addEventListener('ping', function () { log.push('root'); });\
         document.addEventListener('ping', function () { log.push('doc'); });\
         btn.dispatchEvent(new Event('ping', { bubbles: true }));",
    )
    .unwrap();
    assert_eq!(ev(&b, "log.join()"), "root");
    // An event dispatched on the host itself is seen by the host and the document, not the shadow tree.
    b.evaluate("log.length = 0; host.dispatchEvent(new Event('ping', { bubbles: true }));").unwrap();
    assert_eq!(ev(&b, "log.join()"), "host,doc");
}

#[test]
fn composedpath_lists_the_path_through_the_shadow() {
    let b = bound();
    b.evaluate(
        "var root = host.attachShadow({ mode: 'open' }); root.innerHTML = '<button id=btn></button>'; var btn = root.getElementById('btn'); var path;\
         document.addEventListener('ping', function (e) { path = e.composedPath().map(function (n) { return n === window ? 'window' : n === document ? 'document' : n === root ? 'root' : n.nodeName.toLowerCase(); }); });\
         btn.dispatchEvent(new Event('ping', { bubbles: true, composed: true }));",
    )
    .unwrap();
    assert_eq!(ev(&b, "path.join()"), "button,root,div,body,html,document,window");
    assert_eq!(ev(&b, "new Event('x').composedPath().length"), "0", "empty outside dispatch");
}

#[test]
fn nothing_changes_for_a_page_with_no_shadow_root() {
    let b = bound();
    b.evaluate("host.addEventListener('ping', function (e) { log.push(e.target.id); }); document.getElementById('a').dispatchEvent(new Event('ping', { bubbles: true }));").unwrap();
    assert_eq!(ev(&b, "log.join()"), "a");
    assert_eq!(ev(&b, "[host.isConnected, document.getRootNode() === document, host.getRootNode() === document].join()"), "true,true,true");
}

#[test]
fn adopted_style_sheets_and_the_small_properties() {
    let b = bound();
    b.evaluate("var root = host.attachShadow({ mode: 'open', delegatesFocus: true });").unwrap();
    assert_eq!(ev(&b, "[root.delegatesFocus, Array.isArray(root.adoptedStyleSheets), root.adoptedStyleSheets.length, String(root.activeElement), root.clonable, Object.prototype.toString.call(root)].join()"), "true,true,0,null,false,[object ShadowRoot]");
    assert_eq!(thrown(&b, "Object.getOwnPropertyDescriptor(ShadowRoot.prototype, 'mode').get.call({});"), "TypeError");
}


// A shadow root's markup usually starts with its <style>. The template
// parse behind ShadowRoot.innerHTML dropped `</style>` and put everything
// after it inside the style.
#[test]
fn a_style_first_in_shadow_markup_ends_where_it_ends() {
    let b = bound();
    assert_eq!(
        ev(&b, "var root = host.attachShadow({ mode: 'open' }); root.innerHTML = '<style>p{}</style><p id=in>x</p>'; [root.childNodes.length, root.innerHTML, root.getElementById('in').textContent].join('|')"),
        "2|<style>p{}</style><p id=\"in\">x</p>|x"
    );
    assert_eq!(
        ev(&b, "var t = document.createElement('template'); t.innerHTML = '<title>t</title><script>1</script><i></i>'; t.content.childNodes.length"),
        "3"
    );
}

fn bound_to(page: &str) -> DomBindings {
    let b = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    b.set_document(Rc::new(Document::parse_html(page).unwrap())).unwrap();
    b
}

// HTML §4.12.3.1: a parsed <template shadowrootmode> becomes its parent's
// shadow root; the template leaves the tree.
#[test]
fn a_declarative_shadow_root_is_attached_by_the_parser() {
    let b = bound_to(
        "<body><div id=h><template shadowrootmode=open><p id=in>in</p><slot></slot></template><b id=l>light</b></div>\
         <x-c id=c><template shadowrootmode=closed><i></i></template></x-c>\
         <a id=bad><template shadowrootmode=open><i></i></template></a></body>",
    );
    assert_eq!(
        ev(&b, "var h = document.getElementById('h'), r = h.shadowRoot; [r instanceof ShadowRoot, r.mode, r.host === h, r.innerHTML, h.innerHTML, String(document.getElementById('in')), r.lastChild.assignedElements()[0].id].join('|')"),
        "true|open|true|<p id=\"in\">in</p><slot></slot>|<b id=\"l\">light</b>|null|l"
    );
    // A closed one is attached but not reachable; an <a> cannot host one, so
    // its template stays an ordinary template.
    assert_eq!(ev(&b, "[String(document.getElementById('c').shadowRoot), document.getElementById('c').children.length, document.getElementById('bad').firstElementChild.localName].join()"), "null,0,template");
    // A declarative root is taken over only in its own mode (DOM §4.2.14).
    assert_eq!(thrown(&b, "document.getElementById('h').attachShadow({ mode: 'closed' });"), "NotSupportedError");
    // The fragment parser (innerHTML) does not attach declarative roots.
    assert_eq!(
        ev(&b, "var p = document.createElement('div'); p.innerHTML = '<div><template shadowrootmode=open><i></i></template></div>'; [String(p.firstChild.shadowRoot), p.firstChild.firstChild.localName].join()"),
        "null,template"
    );
    // Events from inside a declarative root are retargeted to the host.
    b.evaluate("var log = []; document.addEventListener('ping', function (e) { log.push(e.target.id); }); document.getElementById('h').shadowRoot.getElementById('in').dispatchEvent(new Event('ping', { bubbles: true, composed: true }));").unwrap();
    assert_eq!(ev(&b, "log.join()"), "h");
}

// DOM §4.2.3: a shadow root is never inserted, and a host cannot go into its
// own shadow tree.
#[test]
fn a_shadow_root_is_not_insertable_and_a_host_not_into_its_own_shadow() {
    let b = bound();
    b.evaluate("var root = host.attachShadow({ mode: 'open' }); root.innerHTML = '<div id=in></div>';").unwrap();
    assert_eq!(thrown(&b, "document.body.appendChild(root);"), "HierarchyRequestError");
    assert_eq!(thrown(&b, "root.getElementById('in').appendChild(host);"), "HierarchyRequestError");
    assert_eq!(thrown(&b, "root.appendChild(document.body);"), "HierarchyRequestError");
    assert_eq!(ev(&b, "root.childNodes.length + ':' + host.parentNode.localName"), "1:body");
}

// Slot assignment follows the light tree as it changes.
#[test]
fn assignment_follows_slot_attribute_and_child_changes() {
    let b = bound();
    b.evaluate("var root = host.attachShadow({ mode: 'open' }); root.innerHTML = '<slot name=x id=sx></slot><slot id=sd></slot>'; var sx = root.getElementById('sx'), sd = root.getElementById('sd'); function ids(s) { return s.assignedElements().map(function (n) { return n.id; }).join('+'); }").unwrap();
    assert_eq!(ev(&b, "ids(sx) + '|' + ids(sd)"), "a|b");
    b.evaluate("document.getElementById('b').slot = 'x'; var n = document.createElement('i'); n.id = 'n'; host.insertBefore(n, host.firstChild); document.getElementById('a').remove();").unwrap();
    assert_eq!(ev(&b, "ids(sx) + '|' + ids(sd) + '|' + (document.getElementById('b').assignedSlot === sx)"), "b|n|true");
}

// A custom element's constructor attaching its shadow root over the
// declarative one the server rendered (DOM §4.2.14): no throw, same root.
#[test]
fn attach_shadow_over_a_declarative_root_returns_it_emptied() {
    let b = bound_to("<body><x-el id=h><template shadowrootmode=open><i id=pre></i></template></x-el></body>");
    assert_eq!(
        ev(&b, "var h = document.getElementById('h'), before = h.shadowRoot, r = h.attachShadow({ mode: 'open' }); [r === before, r.childNodes.length].join()"),
        "true,0"
    );
    assert_eq!(thrown(&b, "document.getElementById('h').attachShadow({ mode: 'open' });"), "NotSupportedError");
}

/// Two nested shadow trees (open, then closed) under the document: the listeners at every level log the
/// target they see and the composed path, as RETARGET-ROOTNODE's expected values from pinned Chrome
/// 148.0.7778.216 (headless, a file page running the same script).
const RETARGET_PAGE: &str = "<html><body><div id=top><div id=h1></div></div></body></html>";

const RETARGET_JS: &str = "\
    function nm(n) { return n === null ? 'null' : n === window ? 'window' : n === document ? 'document' : n.nodeType === 11 ? '#' + (n.host ? n.host.id : '?') : (n.id || n.nodeName); } \
    function path(e) { return e.composedPath().map(nm).join('>'); } \
    var h1 = document.getElementById('h1'); \
    var r1 = h1.attachShadow({ mode: 'open' }); r1.innerHTML = '<div id=m><div id=h2></div></div>'; \
    var h2 = r1.getElementById('h2'); \
    var r2 = h2.attachShadow({ mode: 'closed' }); r2.innerHTML = '<p id=in><button id=b></button></p>'; \
    var b = r2.getElementById('b'); \
    function run(init, from) { \
        var log = []; \
        var nodes = [['win', window], ['doc', document], ['top', document.getElementById('top')], ['h1', h1], ['r1', r1], ['m', r1.getElementById('m')], ['h2', h2], ['r2', r2], ['in', r2.getElementById('in')], ['b', b]]; \
        var fns = nodes.map(function (p) { var f = function (e) { log.push(p[0] + ':t=' + nm(e.target) + ':p=' + path(e)); }; p[1].addEventListener('x', f); return [p[1], f]; }); \
        from.dispatchEvent(new Event('x', init)); \
        fns.forEach(function (q) { q[0].removeEventListener('x', q[1]); }); \
        return log.join(' | '); \
    }";

/// What each listener saw, with the composed path kept only for the listeners inside the closed tree:
/// outside it Chrome's `composedPath()` leaves the closed tree's nodes out and this engine's does not
/// yet (a separate difference from retargeting, filed as its own row), so the path is not compared there.
fn targets_and_inner_paths(log: &str) -> String {
    log.split(" | ")
        .map(|entry| {
            let label = entry.split(':').next().unwrap_or("");
            if ["b", "in", "r2"].contains(&label) { entry.to_string() } else { entry.split(":p=").next().unwrap().to_string() }
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

#[test]
fn a_composed_event_from_a_closed_shadow_tree_is_retargeted_at_every_listener() {
    let b = bound_to(RETARGET_PAGE);
    b.evaluate(RETARGET_JS).unwrap();
    // Pinned Chrome 148.0.7778.216: every listener outside the closed root sees `h2`, then `h1`.
    let got = targets_and_inner_paths(&ev(&b, "run({ bubbles: true, composed: true }, b)"));
    assert_eq!(
        got,
        "b:t=b:p=b>in>#h2>h2>m>#h1>h1>top>BODY>HTML>document>window | in:t=b:p=b>in>#h2>h2>m>#h1>h1>top>BODY>HTML>document>window | r2:t=b:p=b>in>#h2>h2>m>#h1>h1>top>BODY>HTML>document>window | h2:t=h2 | m:t=h2 | r1:t=h2 | h1:t=h1 | top:t=h1 | doc:t=h1 | win:t=h1"
    );
}

#[test]
fn an_event_that_is_not_composed_stops_at_the_shadow_root_it_started_in() {
    let b = bound_to(RETARGET_PAGE);
    b.evaluate(RETARGET_JS).unwrap();
    assert_eq!(
        ev(&b, "run({ bubbles: true, composed: false }, b)"),
        "b:t=b:p=b>in>#h2 | in:t=b:p=b>in>#h2 | r2:t=b:p=b>in>#h2"
    );
}

#[test]
fn events_from_a_host_and_from_the_open_tree_see_the_targets_chrome_gives_them() {
    let b = bound_to(RETARGET_PAGE);
    b.evaluate(RETARGET_JS).unwrap();
    assert_eq!(
        ev(&b, "run({ bubbles: true, composed: true }, h2)"),
        "h2:t=h2:p=h2>m>#h1>h1>top>BODY>HTML>document>window | m:t=h2:p=h2>m>#h1>h1>top>BODY>HTML>document>window | \
         r1:t=h2:p=h2>m>#h1>h1>top>BODY>HTML>document>window | h1:t=h1:p=h2>m>#h1>h1>top>BODY>HTML>document>window | \
         top:t=h1:p=h2>m>#h1>h1>top>BODY>HTML>document>window | doc:t=h1:p=h2>m>#h1>h1>top>BODY>HTML>document>window | \
         win:t=h1:p=h2>m>#h1>h1>top>BODY>HTML>document>window"
    );
    assert_eq!(
        ev(&b, "run({ bubbles: true, composed: true }, r1.getElementById('m'))"),
        "m:t=m:p=m>#h1>h1>top>BODY>HTML>document>window | r1:t=m:p=m>#h1>h1>top>BODY>HTML>document>window | \
         h1:t=h1:p=m>#h1>h1>top>BODY>HTML>document>window | top:t=h1:p=m>#h1>h1>top>BODY>HTML>document>window | \
         doc:t=h1:p=m>#h1>h1>top>BODY>HTML>document>window | win:t=h1:p=m>#h1>h1>top>BODY>HTML>document>window"
    );
    // After a composed dispatch the target is the outermost host, and there is no path.
    assert_eq!(
        ev(&b, "var e = new Event('x', { bubbles: true, composed: true }); b.dispatchEvent(e); [nm(e.target), e.composedPath().length, e.eventPhase, e.currentTarget === null].join()"),
        "h1,0,0,true"
    );
}

/// An event dispatched deep in a tree retargeted once per listener at a cost of two parent reads per
/// level (RETARGET-ROOTNODE: 410,000 host calls on microsoft.com, 15% of its work units). The host
/// calls of one dispatch grow with the path, not with the path times the depth.
#[test]
fn a_dispatch_costs_host_calls_in_proportion_to_its_path_not_its_path_times_depth() {
    fn calls_for_one_dispatch(depth: usize) -> u64 {
        rustkit_js::set_host_call_timing(true);
        let mut html = String::from("<html><body><div id=host></div>");
        for i in 0..depth {
            html.push_str(&format!("<div class=n id=n{i}>"));
        }
        html.push_str("<b id=leaf></b>");
        html.push_str(&"</div>".repeat(depth));
        html.push_str("</body></html>");
        let b = bound_to(&html);
        // Any shadow root installs the retargeting hooks, as a page with a web component has.
        b.evaluate("document.getElementById('host').attachShadow({ mode: 'open' });").unwrap();
        b.evaluate("var n = 0; var bump = function () { n++; }; var el = document.getElementById('leaf'); while (el) { el.addEventListener('x', bump); el = el.parentNode; } document.addEventListener('x', bump);").unwrap();
        let before = rustkit_js::host_call_totals();
        b.evaluate("document.getElementById('leaf').dispatchEvent(new Event('x', { bubbles: true }));").unwrap();
        let calls = rustkit_js::host_call_totals().since(&before).calls;
        assert_eq!(ev(&b, "String(n)"), (depth + 4).to_string(), "every ancestor heard it (the leaf, the divs, body, html, document)");
        rustkit_js::set_host_call_timing(false);
        calls
    }
    let (shallow, deep, deeper) = (calls_for_one_dispatch(10), calls_for_one_dispatch(60), calls_for_one_dispatch(240));
    assert!(deep <= 6 * 64, "a dispatch through a 60-deep tree made {deep} host calls ({shallow} through a 10-deep one)");
    // Linear in the path, not quadratic: 180 more levels cost at most 6 more calls each (the walk cost
    // two parent reads a level for every listener, so it grew with the square).
    assert!(deeper <= deep + 6 * 180, "a 240-deep tree made {deeper} host calls, a 60-deep one {deep}");
}
