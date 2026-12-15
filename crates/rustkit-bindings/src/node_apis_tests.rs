//! Node API gaps from the 2026-10-03 web API census (rows 5, 11, 13 and
//! 16): `Element.attributes` and `getAttributeNode`, `document.activeElement`
//! with `focus()`/`blur()`, `createElementNS` and the namespaced attribute
//! methods, and `document.createEvent`. Its own test module so it does not
//! collide with the other families' tests in `lib.rs`.

use super::*;

const PAGE: &str = r#"<!DOCTYPE html><html><head><title>T</title></head>
<body><div id="main" class="box" data-x="1"><input id="q"><input id="r"><input id="off" disabled><div id="t" tabindex="0"></div></div></body></html>"#;

fn bound() -> DomBindings {
    let bindings = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    bindings
        .set_document(Rc::new(Document::parse_html(PAGE).unwrap()))
        .unwrap();
    bindings
}

fn ev(bindings: &DomBindings, script: &str) -> String {
    match bindings.evaluate(script).unwrap() {
        JsValue::String(s) => s,
        JsValue::Boolean(b) => b.to_string(),
        JsValue::Number(n) => n.to_string(),
        JsValue::Null => "null".to_string(),
        JsValue::Undefined => "undefined".to_string(),
        other => panic!("{script} evaluated to {other:?}"),
    }
}

#[test]
fn attributes_is_a_live_named_node_map_of_attrs() {
    let b = bound();
    assert_eq!(
        ev(
            &b,
            "var m = document.getElementById('main'), a = m.attributes, r = []; \
             r.push(a.length, a instanceof NamedNodeMap, a === m.attributes); \
             var id = a.getNamedItem('ID'); \
             r.push(id instanceof Attr, id.name, id.value, id.localName, id.ownerElement === m, \
                    String(id.namespaceURI), id.nodeType); \
             r.push(String(a.getNamedItem('nope')), String(a.item(99)), String(a[99])); \
             m.setAttribute('title', 't'); r.push(a.length, a.getNamedItem('title').value); \
             var names = []; for (var x of a) names.push(x.name); r.push(names.sort().join('+')); \
             r.push(Array.from(a).length, a.item(0) === a[0], a[0].name === m.getAttributeNames()[0]); \
             id.value = 'main2'; r.push(m.id); m.id = 'main'; \
             m.removeAttribute('title'); r.push(a.length, String(a.getNamedItem('title'))); \
             r.push(m.getAttributeNode('class').value, String(m.getAttributeNode('nope')), \
                    m.getAttributeNode('id') === a.getNamedItem('id')); \
             r.push(document.createElement('i').attributes.length); \
             r.join(',')"
        ),
        "3,true,true,true,id,main,id,true,null,2,null,null,undefined,4,t,\
         class+data-x+id+title,4,true,true,main2,3,null,box,null,true,0"
    );
}

/// React 19 resets a host singleton (`<html>`, `<head>`, `<body>`) on a
/// client render after a hydration error with
/// `for (l = n.attributes; l.length;) n.removeAttributeNode(l[0])`. Without
/// `removeAttributeNode` it throws "not a callable function" and yahoo's
/// body is left empty (DOM §4.9).
#[test]
fn remove_attribute_node_takes_the_attr_out_and_keeps_its_value() {
    let b = bound();
    assert_eq!(
        ev(
            &b,
            "var m = document.getElementById('main'), r = []; \
             var c = m.getAttributeNode('class'), got = m.removeAttributeNode(c); \
             r.push(got === c, m.hasAttribute('class'), c.value, String(c.ownerElement), m.attributes.length); \
             try { m.removeAttributeNode(c); r.push('no throw'); } catch (e) { r.push(e.name); } \
             var q = document.getElementById('q'); q.setAttribute('type', 'text'); \
             try { m.removeAttributeNode(q.getAttributeNode('type')); r.push('no throw'); } catch (e) { r.push(e.name); } \
             r.push(q.getAttribute('type')); \
             m.setAttribute('class', 'again'); r.push(m.getAttributeNode('class') !== c, c.value); \
             for (var l = m.attributes; l.length;) m.removeAttributeNode(l[0]); \
             r.push(m.attributes.length, m.getAttributeNames().length); \
             var d = document.createElement('div'); d.setAttributeNS('http://www.w3.org/1999/xlink', 'xlink:href', 'v'); \
             var ns = d.attributes.removeNamedItemNS('http://www.w3.org/1999/xlink', 'href'); r.push(ns.value, d.attributes.length); \
             try { d.attributes.removeNamedItemNS('http://www.w3.org/1999/xlink', 'href'); r.push('no throw'); } catch (e) { r.push(e.name); } \
             r.join(',')"
        ),
        "true,false,box,null,2,NotFoundError,NotFoundError,text,true,box,0,0,v,0,NotFoundError"
    );
}

#[test]
fn active_element_follows_focus_and_blur() {
    let b = bound();
    assert_eq!(
        ev(
            &b,
            "var r = [], log = [], d = document, q = d.getElementById('q'), s = d.getElementById('r'); \
             r.push(d.activeElement === d.body); \
             ['focus', 'blur', 'focusin', 'focusout'].forEach(function (t) { \
                 d.addEventListener(t, function (e) { log.push(t + ':' + e.target.id); }, true); }); \
             q.focus(); r.push(d.activeElement === q); \
             s.focus(); r.push(d.activeElement === s); \
             s.focus(); s.blur(); r.push(d.activeElement === d.body); \
             q.blur(); \
             d.getElementById('main').focus(); r.push(d.activeElement === d.body); \
             d.getElementById('off').focus(); r.push(d.activeElement === d.body); \
             var t = d.getElementById('t'); t.focus(); r.push(d.activeElement === t); \
             r.push(log.join(' ')); \
             q.focus(); q.remove(); r.push(d.activeElement === d.body); \
             r.join('|')"
        ),
        "true|true|true|true|true|true|true|\
         focus:q focusin:q blur:q focusout:q focus:r focusin:r blur:r focusout:r focus:t focusin:t|true"
    );
}

#[test]
fn create_element_ns_builds_svg_and_html_nodes() {
    let b = bound();
    assert_eq!(
        ev(
            &b,
            "var SVG = 'http://www.w3.org/2000/svg', XL = 'http://www.w3.org/1999/xlink', r = []; \
             var s = document.createElementNS(SVG, 'svg'), c = document.createElementNS(SVG, 'circle'); \
             r.push(s.namespaceURI === SVG, s instanceof SVGSVGElement, c instanceof SVGElement, \
                    c instanceof HTMLElement, c.tagName, c.localName); \
             s.setAttribute('viewBox', '0 0 1 1'); r.push(s.getAttribute('viewBox'), s.getAttributeNames().join()); \
             c.setAttributeNS(null, 'cx', '5'); r.push(c.getAttribute('cx'), c.getAttributeNS(null, 'cx'), \
                    String(c.getAttributeNS(null, 'cy'))); \
             var u = document.createElementNS(SVG, 'use'); u.setAttributeNS(XL, 'xlink:href', '#a'); \
             r.push(u.getAttributeNS(XL, 'href'), u.getAttribute('xlink:href'), u.attributes[0].localName); \
             s.appendChild(c); document.body.appendChild(s); \
             r.push(document.body.lastChild === s, s.firstChild === c); \
             var h = document.createElementNS('http://www.w3.org/1999/xhtml', 'div'); \
             r.push(h.namespaceURI, h instanceof HTMLDivElement, h.tagName); \
             r.push(document.createElement('p').namespaceURI, document.getElementById('main').namespaceURI); \
             try { document.createElementNS(SVG, 'a b'); } catch (e) { r.push(e.name); } \
             r.push(String(document.createElementNS(null, 'x').namespaceURI)); \
             r.join('|')"
        ),
        "true|true|true|false|circle|circle|0 0 1 1|viewBox|5|5|null|#a|#a|href|true|true|\
         http://www.w3.org/1999/xhtml|true|DIV|http://www.w3.org/1999/xhtml|\
         http://www.w3.org/1999/xhtml|InvalidCharacterError|null"
    );
}

#[test]
fn create_event_makes_uninitialised_events_for_init_and_dispatch() {
    let b = bound();
    assert_eq!(
        ev(
            &b,
            "var r = [], got = [], d = document.getElementById('main'); \
             d.addEventListener('ping', function (e) { got.push(e.type, e.bubbles, e.cancelable, e.detail); }); \
             var e = document.createEvent('Event'); \
             r.push(JSON.stringify(e.type), e instanceof Event, e.bubbles, e.isTrusted); \
             try { d.dispatchEvent(e); } catch (x) { r.push(x.name); } \
             e.initEvent('ping', true, false); r.push(d.dispatchEvent(e)); \
             var c = document.createEvent('CustomEvent'); c.initCustomEvent('ping', false, true, 7); \
             d.dispatchEvent(c); \
             r.push(c instanceof CustomEvent, document.createEvent('MouseEvents') instanceof MouseEvent, \
                    document.createEvent('mouseevent') instanceof MouseEvent, \
                    document.createEvent('UIEvent') instanceof UIEvent, \
                    document.createEvent('KeyboardEvent') instanceof KeyboardEvent, \
                    document.createEvent('HTMLEvents').constructor === Event); \
             try { document.createEvent('Nope'); } catch (x) { r.push(x.name); } \
             r.push(got.join(':')); \
             r.join(',')"
        ),
        "\"\",true,false,false,InvalidStateError,true,true,true,true,true,true,true,\
         NotSupportedError,ping:true:false::ping:false:true:7"
    );
}

/// `initEvent` / `initCustomEvent` must not rewrite a live event. Before the
/// `eventPhase !== 0` guard, a listener that re-inited its event changed the
/// type mid-dispatch and broke later listeners on the same path.
#[test]
fn init_event_during_dispatch_does_nothing() {
    let b = bound();
    assert_eq!(
        ev(
            &b,
            "var r = [], d = document.getElementById('main'); \
             d.addEventListener('keep', function (e) { \
               e.initEvent('mutated', false, true); \
               r.push(e.type, e.bubbles, e.cancelable, e.eventPhase !== 0); \
             }); \
             var e = document.createEvent('Event'); e.initEvent('keep', true, false); \
             d.dispatchEvent(e); \
             d.addEventListener('cust', function (e) { \
               e.initCustomEvent('nope', false, true, 99); \
               r.push(e.type, e.bubbles, e.cancelable, e.detail); \
             }); \
             var c = document.createEvent('CustomEvent'); \
             c.initCustomEvent('cust', true, false, 3); \
             d.dispatchEvent(c); \
             c.initCustomEvent('after', false, true); \
             r.push(c.type, c.cancelable, String(c.detail)); \
             r.join('|')"
        ),
        // During dispatch the inits are ignored; after dispatch they apply,
        // and a missing detail argument becomes null.
        "keep|true|false|true|cust|true|false|3|after|true|null"
    );
}

/// #1486 (Talos's and Prometheus's HOLD): the create* paths take their owner and interface without
/// asking the host, so the page document's own slot record must say it is a document, and the
/// interface must come from the name the host keeps (ASCII-lowercased only). Expected values:
/// Chrome for Testing 148.0.7778.216 (`String(document.ownerDocument)` is "null"; `lin\u212A` stays
/// `lin\u212A`, an HTMLUnknownElement, not an HTMLLinkElement; every create* on either document
/// gives a node owned by that document).
#[test]
fn create_paths_keep_owner_and_interface() {
    let b = bound();
    assert_eq!(ev(&b, "String(document.ownerDocument)"), "null");
    assert_eq!(
        ev(
            &b,
            "var k = document.createElement('lin\\u212A'); \
             [k.localName === 'lin\\u212A', k instanceof HTMLLinkElement, \
              document.createElement('LINK') instanceof HTMLLinkElement].join()"
        ),
        "true,false,true"
    );
    assert_eq!(
        ev(
            &b,
            "var d = new DOMParser().parseFromString('<p>x</p>', 'text/html'); \
             [d.createElement('div'), d.createTextNode('t'), d.createComment('c'), d.createDocumentFragment()] \
               .map(function (n) { return n.ownerDocument === d; }).join()"
        ),
        "true,true,true,true"
    );
    assert_eq!(
        ev(
            &b,
            "[document.createElement('div'), document.createTextNode('t'), document.createComment('c'), \
              document.createDocumentFragment()].map(function (n) { return n.ownerDocument === document; }).join()"
        ),
        "true,true,true,true"
    );
}

/// NAMEDNODEMAP-NAMED-GETTER. Chrome for Testing 148.0.7778.216
/// (tools/parity_oracle/namednodemap_named_log.mjs): `attributes[name]` is the
/// Attr for a present name (HTML lowercases the lookup) and undefined for a
/// missing one; the names are own, non-enumerable properties after the indices;
/// a name the prototype chain has (`length`, `item`) is not shadowed; the map is
/// live. jQuery 1.x's support test reads `attributes['onfocusin']`.
/// Run by: `cargo test -p rustkit-bindings --lib node_apis_tests`.
#[test]
fn attributes_answers_named_properties_as_chrome_does() {
    let b = bound();
    assert_eq!(
        ev(
            &b,
            "var m = document.getElementById('main'), a = m.attributes, r = []; \
             r.push(String(a['onfocusin']), a['id'].value, a['id'] === a.getNamedItem('id'), a['data-x'].value, \
                    a['ID'] instanceof Attr, 'id' in a, 'onfocusin' in a, \
                    Object.prototype.hasOwnProperty.call(a, 'id'), Object.prototype.hasOwnProperty.call(a, 'onfocusin'), \
                    Object.keys(a).join('+'), Object.getOwnPropertyNames(a).join('+'), \
                    typeof a['length'], typeof a['item']); \
             m.setAttribute('late', '1'); r.push(a['late'].value); m.removeAttribute('late'); r.push(String(a['late'])); \
             r.join(',')"
        ),
        "undefined,main,true,1,true,true,false,true,false,0+1+2,0+1+2+id+class+data-x,number,function,1,undefined"
    );
}
