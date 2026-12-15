//! Custom elements (web_components.js). The page is a real parsed document;
//! the selector matcher stands in for the engine's (tag-name lists only).
//!
//! Runs in: `cargo test -p rustkit-bindings --lib web_components_tests` (every crate's suite, batch
//! gate stage 1).

use super::*;

fn bound(html: &str) -> DomBindings {
    let b = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    b.set_document(Rc::new(Document::parse_html(html).unwrap())).unwrap();
    b.set_selector_matcher(Rc::new(|node, selector, _| {
        Some(selector.split(',').any(|s| node.tag_name() == Some(s.trim())))
    }));
    b.evaluate("var log = [];").unwrap();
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

const PAGE: &str = "<html><body><div id=host><x-a id=a1 color=red></x-a><p>text</p><x-a id=a2></x-a></div></body></html>";

#[test]
fn methods_saved_before_define_still_construct_connect_and_move() {
    let b = bound(PAGE);
    let result = ev(&b, r#"
        var make = document.createElement.bind(document);
        var append = Node.prototype.appendChild;
        var fragment = document.createDocumentFragment();
        append.call(fragment, make('span'));
        class Item extends HTMLElement {
            constructor() { super(); log.push('new'); }
            connectedCallback() { log.push('in'); }
            disconnectedCallback() { log.push('out'); }
        }
        customElements.define('x-item', Item);
        var item = make('x-item');
        append.call(fragment, item);
        append.call(document.body, fragment);
        append.call(document.getElementById('host'), item);
        log.join()
    "#);
    assert_eq!(result, "new,in,out,in");
}

#[test]
fn the_registry_validates_names_and_constructors() {
    let b = bound(PAGE);
    b.evaluate("class X extends HTMLElement {}").unwrap();
    for bad in ["foo", "Foo-bar", "font-face", "a", "1-x", "x-A", ""] {
        assert_eq!(thrown(&b, &format!("customElements.define('{bad}', class extends HTMLElement {{}});")), "SyntaxError", "{bad}");
    }
    assert_eq!(thrown(&b, "customElements.define('x-ok', {});"), "TypeError");
    assert_eq!(thrown(&b, "customElements.define('x-ok', X); customElements.define('x-ok', class extends HTMLElement {});"), "NotSupportedError");
    assert_eq!(thrown(&b, "customElements.define('x-two', X);"), "NotSupportedError", "one constructor, one name");
    assert_eq!(thrown(&b, "customElements.define('x-ext', class extends HTMLElement {}, { extends: 'div' });"), "NotSupportedError");
    assert_eq!(
        ev(&b, "[customElements.get('x-ok') === X, String(customElements.get('nope')), customElements.getName(X), String(customElements.getName(Object)), Object.prototype.toString.call(customElements)].join()"),
        "true,undefined,x-ok,null,[object CustomElementRegistry]"
    );
    assert_eq!(thrown(&b, "new CustomElementRegistry();"), "TypeError");
}

#[test]
fn whenDefined_resolves_when_the_name_is_defined() {
    let b = bound(PAGE);
    b.evaluate(
        "class W extends HTMLElement {} \
         customElements.whenDefined('x-late').then(function (c) { log.push('late:' + (c === W)); }); \
         customElements.whenDefined('bad').catch(function (e) { log.push('bad:' + e.name); }); \
         log.push('before');",
    )
    .unwrap();
    assert_eq!(ev(&b, "log.join()"), "before,bad:SyntaxError");
    b.evaluate("customElements.define('x-late', W);").unwrap();
    assert_eq!(ev(&b, "log.join()"), "before,bad:SyntaxError,late:true");
    b.evaluate("var done = 'no'; customElements.whenDefined('x-late').then(function () { done = 'again'; });").unwrap();
    assert_eq!(ev(&b, "done"), "again");
}

#[test]
fn defining_upgrades_the_elements_already_in_the_document() {
    let b = bound(PAGE);
    b.evaluate(
        "class XA extends HTMLElement { \
             static get observedAttributes() { return ['color']; } \
             constructor() { super(); log.push('ctor:' + this.id + ':' + (this === document.getElementById(this.id)) + ':' + this.isConnected); } \
             connectedCallback() { log.push('connected:' + this.id); } \
             attributeChangedCallback(n, o, v) { log.push('attr:' + this.id + ':' + n + ':' + o + ':' + v); } \
             hello() { return 'hi ' + this.id; } \
         } \
         var before = document.getElementById('a1'); \
         log.push('pre:' + (typeof before.hello)); \
         customElements.define('x-a', XA);",
    )
    .unwrap();
    assert_eq!(
        ev(&b, "log.join()"),
        "pre:undefined,ctor:a1:true:true,attr:a1:color:null:red,connected:a1,ctor:a2:true:true,connected:a2"
    );
    assert_eq!(
        ev(&b, "var a1 = document.getElementById('a1'); [a1 === before, a1 instanceof XA, a1 instanceof HTMLElement, a1.hello(), a1.constructor === XA].join()"),
        "true,true,true,hi a1,true"
    );
    assert_eq!(
        ev(&b, "var para = document.querySelector('p'); (para instanceof HTMLElement) + ':' + (para instanceof XA)"),
        "true:false"
    );
}

#[test]
fn new_and_createElement_make_a_defined_element_that_connects_on_insertion() {
    let b = bound(PAGE);
    b.evaluate(
        "class XB extends HTMLElement { constructor() { super(); log.push('ctor'); } \
             connectedCallback() { log.push('connected'); } disconnectedCallback() { log.push('disconnected'); } } \
         customElements.define('x-b', XB); log.length = 0; \
         var n = new XB(); var c = document.createElement('x-b'); \
         log.push([n.localName, n instanceof XB, c instanceof XB, n.isConnected, n.tagName].join('/'));",
    )
    .unwrap();
    assert_eq!(ev(&b, "log.join()"), "ctor,ctor,x-b/true/true/false/X-B");
    b.evaluate("log.length = 0; var host = document.getElementById('host'); host.appendChild(n); log.push('inserted');").unwrap();
    assert_eq!(ev(&b, "log.join()"), "connected,inserted");
    // Moving a connected element: disconnected, then connected at the new place.
    b.evaluate("log.length = 0; document.body.appendChild(n);").unwrap();
    assert_eq!(ev(&b, "log.join()"), "disconnected,connected");
    // An element made before its definition upgrades when it is inserted.
    b.evaluate(
        "log.length = 0; var early = document.createElement('x-c'); log.push(typeof early.later); \
         class XC extends HTMLElement { connectedCallback() { log.push('xc connected'); } later() {} } \
         customElements.define('x-c', XC); log.push(typeof early.later); document.body.appendChild(early);",
    )
    .unwrap();
    assert_eq!(ev(&b, "log.join()"), "undefined,undefined,xc connected");
    assert_eq!(ev(&b, "typeof early.later + ':' + (early instanceof XC)"), "function:true");
}

#[test]
fn disconnected_fires_on_every_way_out_of_the_document() {
    let b = bound("<html><body><div id=host></div></body></html>");
    b.evaluate(
        "class XD extends HTMLElement { constructor() { super(); } \
             connectedCallback() { log.push('+' + this.id); } disconnectedCallback() { log.push('-' + this.id); } } \
         customElements.define('x-d', XD); \
         var host = document.getElementById('host'); \
         function make(id) { var e = new XD(); e.id = id; return e; } \
         host.appendChild(make('a')); host.appendChild(make('b')); host.appendChild(make('c')); host.appendChild(make('d')); host.appendChild(make('e')); \
         var detached = document.createElement('div'); detached.appendChild(make('never'));",
    )
    .unwrap();
    assert_eq!(ev(&b, "log.join()"), "+a,+b,+c,+d,+e");
    b.evaluate("log.length = 0; host.removeChild(document.getElementById('a'));").unwrap();
    b.evaluate("document.getElementById('b').remove();").unwrap();
    b.evaluate("document.getElementById('c').replaceWith(document.createElement('span'));").unwrap();
    assert_eq!(ev(&b, "log.join()"), "-a,-b,-c");
    b.evaluate("log.length = 0; host.innerHTML = '';").unwrap();
    assert_eq!(ev(&b, "log.join()"), "-d,-e");
    // A subtree that contains one leaves with it.
    b.evaluate("log.length = 0; var wrap = document.createElement('section'); host.appendChild(wrap); wrap.appendChild(make('deep')); host.removeChild(wrap);").unwrap();
    assert_eq!(ev(&b, "log.join()"), "+deep,-deep");
    b.evaluate("log.length = 0; host.appendChild(make('t')); host.textContent = 'gone';").unwrap();
    assert_eq!(ev(&b, "log.join()"), "+t,-t");
    b.evaluate("log.length = 0; host.appendChild(make('r')); host.replaceChildren();").unwrap();
    assert_eq!(ev(&b, "log.join()"), "+r,-r");
}

#[test]
fn html_insertion_creates_and_connects_defined_elements() {
    let b = bound("<html><body><div id=host></div></body></html>");
    b.evaluate(
        "class XE extends HTMLElement { connectedCallback() { log.push('+' + this.id + ':' + (this instanceof XE)); } } \
         customElements.define('x-e', XE); var host = document.getElementById('host'); \
         host.innerHTML = '<x-e id=one></x-e><b>b</b><x-e id=two></x-e>'; \
         host.insertAdjacentHTML('beforeend', '<x-e id=three></x-e>'); \
         host.insertAdjacentHTML('afterend', '<x-e id=four></x-e>'); \
         var frag = document.createDocumentFragment(); var f = document.createElement('x-e'); f.id = 'five'; frag.appendChild(f); host.append(frag);",
    )
    .unwrap();
    assert_eq!(ev(&b, "log.join()"), "+one:true,+two:true,+three:true,+four:true,+five:true");
}

#[test]
fn attributes_report_only_the_observed_ones() {
    let b = bound(PAGE);
    b.evaluate(
        "class XF extends HTMLElement { static get observedAttributes() { return ['a', 'b']; } \
             attributeChangedCallback(n, o, v) { log.push(n + ':' + o + '>' + v); } } \
         customElements.define('x-f', XF); var e = new XF(); \
         e.setAttribute('a', '1'); e.setAttribute('a', '2'); e.setAttribute('c', 'ignored'); e.setAttribute('b', 'x'); \
         e.removeAttribute('a'); e.removeAttribute('a'); e.removeAttribute('c'); e.toggleAttribute('b'); e.toggleAttribute('b');",
    )
    .unwrap();
    assert_eq!(ev(&b, "log.join()"), "a:null>1,a:1>2,b:null>x,a:2>null,b:x>null,b:null>");
}

// Chrome 148 (Chrome for Testing 148.0.7778.216) answers for the same steps, pinned.
// Every writer of an attribute reacts: the native fast paths (classList, id, className)
// and the generic ones alike.
#[test]
fn every_attribute_writer_reaches_attribute_changed_callback() {
    let b = bound(PAGE);
    b.evaluate(
        "class XQ extends HTMLElement { static get observedAttributes() { return ['class', 'id', 'title']; } \
             attributeChangedCallback(n, o, v) { log.push(n + ':' + o + '>' + v); } } \
         customElements.define('x-q', XQ); var e = new XQ(); var out = []; \
         function step(name, f) { log.length = 0; f(); out.push(name + '=' + log.join(';')); } \
         step('cl.add', function () { e.classList.add('on'); }); \
         step('cl.add-present', function () { e.classList.add('on'); }); \
         step('cl.remove-absent-token', function () { e.classList.remove('zz'); }); \
         step('cl.toggle-nochange', function () { e.classList.toggle('on', true); }); \
         step('cl.toggle-off', function () { e.classList.toggle('on'); }); \
         step('cl.replace', function () { e.classList.add('a'); log.length = 0; e.classList.replace('a', 'b'); }); \
         step('className', function () { e.className = 'k'; }); \
         step('id', function () { e.id = 'i1'; }); \
         step('id-null', function () { e.id = null; }); \
         step('removeAttribute-id', function () { e.removeAttribute('id'); }); \
         step('cl.value', function () { e.classList.value = 'v'; }); \
         step('title-setAttribute', function () { e.setAttribute('title', 't'); }); \
         step('setAttribute-upper', function () { e.setAttribute('TITLE', 'u'); }); \
         step('toggleAttribute', function () { e.toggleAttribute('title'); }); \
         var f = new XQ(); log.length = 0; f.classList.remove('x'); out.push('fresh-remove=' + log.join(';')); \
         f.classList.add(); out.push('fresh-add-noargs=' + log.join(';')); \
         globalThis.__out = out.join('|');",
    )
    .unwrap();
    assert_eq!(
        ev(&b, "__out"),
        "cl.add=class:null>on|cl.add-present=class:on>on|cl.remove-absent-token=class:on>on|cl.toggle-nochange=|\
         cl.toggle-off=class:on>|cl.replace=class:a>b|className=class:b>k|id=id:null>i1|id-null=id:i1>null|\
         removeAttribute-id=id:null>null|cl.value=class:k>v|title-setAttribute=title:null>t|\
         setAttribute-upper=title:t>u|toggleAttribute=title:u>null|fresh-remove=|fresh-add-noargs=class:null>"
    );
}

#[test]
fn a_throwing_or_wrong_constructor_is_reported_and_isolated() {
    let b = bound("<html><body><x-g id=bad></x-g><x-g id=good></x-g></body></html>");
    b.evaluate(
        "var n = 0; class XG extends HTMLElement { constructor() { super(); if (n++ === 0) throw new Error('ctor boom'); log.push('ok:' + this.id); } connectedCallback() { throw new Error('cb boom'); } } \
         customElements.define('x-g', XG);",
    )
    .unwrap();
    assert_eq!(ev(&b, "log.join()"), "ok:good");
    let errors = b.take_reported_errors();
    assert!(errors.iter().any(|e| e.contains("ctor boom")), "{errors:?}");
    assert!(errors.iter().any(|e| e.contains("cb boom")), "a throwing callback is reported and does not stop others: {errors:?}");
    // A constructor that returns something else cannot take over the element.
    let b = bound("<html><body><x-h id=h></x-h></body></html>");
    b.evaluate("class XH extends HTMLElement { constructor() { super(); return document.createElement('div'); } } customElements.define('x-h', XH);").unwrap();
    assert!(b.take_reported_errors().iter().any(|e| e.contains("InvalidStateError") || e.contains("did not produce")));
}

#[test]
fn html_element_is_only_constructible_through_a_definition() {
    let b = bound(PAGE);
    assert_eq!(thrown(&b, "new HTMLElement();"), "TypeError");
    assert_eq!(thrown(&b, "class Loose extends HTMLElement {} new Loose();"), "TypeError");
    assert_eq!(thrown(&b, "HTMLElement();"), "TypeError");
    assert_eq!(
        ev(&b, "[typeof HTMLElement, HTMLElement.name, document.createElement('div') instanceof HTMLElement, HTMLDivElement.prototype instanceof HTMLElement, document.createElement('div').constructor === HTMLDivElement].join()"),
        "function,HTMLElement,true,true,true"
    );
}

#[test]
fn nothing_changes_until_the_first_define() {
    let b = bound(PAGE);
    assert_eq!(
        ev(&b, "var h = document.getElementById('host'); var d = document.createElement('i'); h.appendChild(d); h.removeChild(d); d.setAttribute('k', 'v'); [h.children.length, d.getAttribute('k'), d.isConnected].join()"),
        "3,v,false"
    );
}

#[test]
fn upgrade_converts_a_detached_subtree_on_demand() {
    let b = bound(PAGE);
    b.evaluate(
        "class XU extends HTMLElement { constructor() { super(); log.push('ctor'); } } \
         var holder = document.createElement('div'); holder.innerHTML = '<x-u></x-u>'; \
         customElements.define('x-u', XU); log.push('defined'); \
         customElements.upgrade(holder); log.push((holder.firstChild instanceof XU) + ''); customElements.upgrade(holder);",
    )
    .unwrap();
    assert_eq!(ev(&b, "log.join()"), "defined,ctor,true");
}

/// `:defined` is answered from the DOM: each define records its name there,
/// and only names that were defined.
#[test]
fn define_tells_the_dom_which_names_are_defined() {
    let doc = Rc::new(Document::parse_html(PAGE).unwrap());
    let b = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    b.set_document(doc.clone()).unwrap();
    assert!(doc.defined_custom_elements().is_empty());
    b.evaluate("customElements.define('x-a', class extends HTMLElement {});").unwrap();
    assert_eq!(thrown(&b, "customElements.define('Bad', class extends HTMLElement {});"), "SyntaxError");
    let names = doc.defined_custom_elements();
    assert!(names.contains("x-a"), "{names:?}");
    assert_eq!(names.len(), 1, "{names:?}");
}

/// HTML §4.13.4 define: the upgrade candidates are the document's
/// shadow-including descendants, so an element of the name inside an open
/// or a closed shadow root upgrades too, in shadow-including tree order
/// (a host's shadow tree before its children). Chromium 141 logs
/// `d1,s1,s2,d2,s3,d3` for this script.
#[test]
fn define_upgrades_elements_inside_shadow_trees() {
    let b = bound("<html><body><x-in id=d1></x-in><div id=open><x-in id=d2></x-in></div><div id=closed></div><x-in id=d3></x-in></body></html>");
    b.evaluate(
        "document.getElementById('open').attachShadow({ mode: 'open' }).innerHTML = '<x-in id=s1></x-in><p><x-in id=s2></x-in></p>'; \
         var shut = document.getElementById('closed').attachShadow({ mode: 'closed' }); \
         shut.innerHTML = '<x-in id=s3></x-in>'; \
         customElements.define('x-in', class extends HTMLElement { constructor() { super(); log.push(this.id); } });",
    )
    .unwrap();
    assert_eq!(ev(&b, "log.join()"), "d1,s1,s2,d2,s3,d3");
    assert_eq!(
        ev(&b, "String(document.getElementById('open').shadowRoot.firstChild instanceof customElements.get('x-in'))"),
        "true"
    );
}

/// The setup the three scenarios below share: `mk` is a constructor that logs the element's id (`_`
/// when it has none), `frag` a detached `div` holding markup, `box_` that div inserted in the body.
const SCENARIO_JS: &str = "function mk() { return class extends HTMLElement { constructor() { super(); log.push(this.id || '_'); } }; }      function box_(html) { var d = document.createElement('div'); d.innerHTML = html; document.body.appendChild(d); return d; }";

/// Pinned Chrome 148.0.7778.216 logs `d1,d1c,s1,n1,n2,s4,h1l,d2` for this page: shadow-including tree
/// order through two levels of hosts (open, then closed), a host's shadow tree before its light children.
#[test]
fn define_upgrades_in_shadow_including_order_through_nested_hosts() {
    let b = bound("<html><body></body></html>");
    b.evaluate(SCENARIO_JS).unwrap();
    b.evaluate(
        "var box = box_(\"<x-n id=d1><x-n id=d1c></x-n></x-n><div id=h1><x-n id=h1l></x-n></div><x-n id=d2></x-n>\");          var s1 = document.getElementById('h1').attachShadow({ mode: 'open' });          s1.innerHTML = \"<x-n id=s1></x-n><div id=h2></div><x-n id=s4></x-n>\";          var s2 = s1.getElementById('h2').attachShadow({ mode: 'closed' });          s2.innerHTML = \"<x-n id=n1></x-n><p><x-n id=n2></x-n></p>\";          customElements.define('x-n', mk());",
    )
    .unwrap();
    assert_eq!(ev(&b, "log.join()"), "d1,d1c,s1,n1,n2,s4,h1l,d2");
}

/// Pinned Chrome 148: an element created before the define and not in the document is not upgraded
/// until it is inserted; one created after is constructed by `createElement`; one inserted already
/// constructed is not constructed again. Logs `in1,|defined,_,|created,pre,|appended-pre,|appended-post`.
#[test]
fn elements_created_before_and_after_define_upgrade_when_they_should() {
    let b = bound("<html><body></body></html>");
    b.evaluate(SCENARIO_JS).unwrap();
    b.evaluate(
        "var pre = document.createElement('x-c'); pre.id = 'pre';          var box = box_('<x-c id=in1></x-c>');          customElements.define('x-c', mk()); log.push('|defined');          var post = document.createElement('x-c'); post.id = 'post'; log.push('|created');          box.appendChild(pre); log.push('|appended-pre');          box.appendChild(post); log.push('|appended-post');",
    )
    .unwrap();
    assert_eq!(ev(&b, "log.join()"), "in1,|defined,_,|created,pre,|appended-pre,|appended-post");
}

/// Pinned Chrome 148: an element moved into a shadow root before the define is upgraded in its place
/// (`a,b`); one removed from the document before it is not, and is upgraded when put back. Logs
/// `a,b,|defined,gone,|reinserted`.
#[test]
fn an_element_moved_between_trees_upgrades_where_it_ends_up() {
    let b = bound("<html><body></body></html>");
    b.evaluate(SCENARIO_JS).unwrap();
    b.evaluate(
        "var box = box_('<x-m id=a></x-m><div id=h></div><x-m id=b></x-m><x-m id=gone></x-m>');          var sr = document.getElementById('h').attachShadow({ mode: 'open' });          sr.appendChild(document.getElementById('b'));          var gone = document.getElementById('gone'); gone.remove();          customElements.define('x-m', mk()); log.push('|defined');          box.appendChild(gone); log.push('|reinserted');",
    )
    .unwrap();
    assert_eq!(ev(&b, "log.join()"), "a,b,|defined,gone,|reinserted");
}

/// microsoft.com defines about a hundred names on a page of two thousand elements with shadow roots
/// in it, and each define walked the whole document from script (one host call for the element's
/// children, one for its shadow root, and more, per element: 21% of the page's work units). A define
/// is a constant number of host calls whatever the document holds. The bound has room for the
/// native lookup and the upgrades themselves; the walk was three calls per element.
#[test]
fn a_define_costs_a_constant_number_of_host_calls_whatever_the_document_holds() {
    fn calls_for_one_define(elements: usize) -> u64 {
        rustkit_js::set_host_call_timing(true);
        let mut html = String::from("<html><body><div id=host></div>");
        for i in 0..elements {
            html.push_str(&format!("<div class=c><span>{i}</span></div>"));
        }
        html.push_str("</body></html>");
        let b = bound(&html);
        b.evaluate("document.getElementById('host').attachShadow({ mode: 'open' }).innerHTML = '<x-q id=q1></x-q>';").unwrap();
        b.evaluate("var Q = class extends HTMLElement {};").unwrap();
        let before = rustkit_js::host_call_totals();
        b.evaluate("customElements.define('x-q', Q);").unwrap();
        let calls = rustkit_js::host_call_totals().since(&before).calls;
        assert_eq!(ev(&b, "String(document.getElementById('host').shadowRoot.firstChild instanceof Q)"), "true");
        rustkit_js::set_host_call_timing(false);
        calls
    }
    let (small, large, larger) = (calls_for_one_define(20), calls_for_one_define(400), calls_for_one_define(2000));
    assert!(large <= 60, "a define in a 400-element document made {large} host calls ({small} in a 20-element one)");
    // Constant: five times the document costs no more than a few calls (the walk was three per element).
    assert!(larger <= large + 8, "a define in a 2000-element document made {larger} host calls, {large} in a 400-element one");
}

/// The walk is iterative: a shadow tree nested thousands deep, with the candidate at the bottom, upgrades
/// it (a recursive walk, in script or in Rust, would run out of stack before it got there).
#[test]
fn a_define_upgrades_an_element_at_the_bottom_of_a_very_deep_shadow_tree() {
    let b = bound("<html><body><div id=host></div></body></html>");
    b.evaluate(
        "var root = document.getElementById('host').attachShadow({ mode: 'open' });          var p = root;          for (var i = 0; i < 3000; i++) { var d = document.createElement('div'); p.appendChild(d); p = d; }          var deep = document.createElement('x-deep'); p.appendChild(deep);          customElements.define('x-deep', class extends HTMLElement {});",
    )
    .unwrap();
    assert_eq!(ev(&b, "String(deep instanceof customElements.get('x-deep'))"), "true");
}
