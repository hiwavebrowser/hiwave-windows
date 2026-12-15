//! Standard interface objects (dom.rs element interfaces and
//! web_interfaces.js). Its own test module so it does not collide with the
//! other families' tests in `lib.rs`.

use super::*;

const PAGE: &str = r#"<!DOCTYPE html><html><head><title>T</title></head>
<body><div id="d"><a id="a" href="/x">l</a><img id="im"><button id="b">b</button><select id="s"><option id="o">1</option></select>
<h2 id="h">h</h2><table id="t"><thead id="th"><tr id="tr"><td id="td">c</td></tr></thead></table>
<audio id="au"></audio><video id="vi"></video><input id="in"><x-foo id="xf"></x-foo><span id="sp"></span><svg id="sv"></svg></div></body></html>"#;

fn bound() -> DomBindings {
    let bindings = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    bindings.set_document(Rc::new(Document::parse_html(PAGE).unwrap())).unwrap();
    bindings
}

fn ev(bindings: &DomBindings, script: &str) -> String {
    match bindings.evaluate(script).unwrap() {
        JsValue::String(s) => s,
        JsValue::Boolean(b) => b.to_string(),
        JsValue::Number(n) => {
            if n.fract() == 0.0 { format!("{}", n as i64) } else { n.to_string() }
        }
        JsValue::Null => "null".to_string(),
        JsValue::Undefined => "undefined".to_string(),
        other => panic!("{script} evaluated to {other:?}"),
    }
}

/// `el instanceof HTMLAnchorElement` and friends work on real nodes.
#[test]
fn elements_are_instances_of_their_tags_interface() {
    let b = bound();
    let is = |id: &str, iface: &str| ev(&b, &format!("String(document.getElementById('{id}') instanceof {iface})"));
    for (id, iface) in [
        ("a", "HTMLAnchorElement"), ("im", "HTMLImageElement"), ("b", "HTMLButtonElement"), ("s", "HTMLSelectElement"),
        ("o", "HTMLOptionElement"), ("h", "HTMLHeadingElement"), ("t", "HTMLTableElement"), ("th", "HTMLTableSectionElement"),
        ("tr", "HTMLTableRowElement"), ("td", "HTMLTableCellElement"), ("d", "HTMLDivElement"), ("sp", "HTMLSpanElement"),
        ("au", "HTMLAudioElement"), ("vi", "HTMLVideoElement"), ("au", "HTMLMediaElement"), ("vi", "HTMLMediaElement"),
        ("in", "HTMLInputElement"), ("sv", "SVGSVGElement"), ("sv", "SVGElement"), ("sv", "Element"),
    ] {
        assert_eq!(is(id, iface), "true", "#{id} instanceof {iface}");
    }
    // Every HTML element is also an HTMLElement, Element and Node.
    assert_eq!(ev(&b, "var a = document.getElementById('a'); String([a instanceof HTMLElement, a instanceof Element, a instanceof Node, a instanceof EventTarget].join())"), "true,true,true,true");
    // And not of the wrong one.
    assert_eq!(ev(&b, "String([a instanceof HTMLImageElement, document.getElementById('d') instanceof HTMLAnchorElement, document.getElementById('au') instanceof HTMLVideoElement].join())"), "false,false,false");
    // Custom elements and unmapped tags stay plain HTMLElement.
    assert_eq!(ev(&b, "var xf = document.getElementById('xf'); String([xf instanceof HTMLElement, xf instanceof HTMLUnknownElement, xf instanceof HTMLAnchorElement].join())"), "true,false,false");
    assert_eq!(ev(&b, "Object.prototype.toString.call(a) + Object.prototype.toString.call(document.getElementById('h'))"), "[object HTMLAnchorElement][object HTMLHeadingElement]");
    // The interface objects are not constructible.
    assert_eq!(ev(&b, "var t1; try { new HTMLAnchorElement(); t1 = 'no throw'; } catch (e) { t1 = e.name + ':' + e.message; } t1"), "TypeError:Illegal constructor");
}

/// github.com's landing page asks `canvas.getContext("webgl")` to see whether
/// it may show its 3D scene and calls `video.load()` on its hero video, both
/// in effects. Each threw "not a callable function", an error boundary caught
/// it and mounted the whole page again, on every turn of the live loop.
///
/// Chromium 143: `getContext('webgl')` is null and `getContext('2d')` a
/// CanvasRenderingContext2D (web_canvas.js); on a `<video>` with no source
/// `load()` and `pause()` return undefined, `paused` is true, `readyState` 0,
/// `canPlayType('x/y')` "", `currentTime` 0, `duration` NaN, `ended` false,
/// and `play()` returns a promise that rejects with a DOMException.
#[test]
fn a_canvas_has_no_webgl_context_and_a_media_element_plays_nothing_without_throwing() {
    let b = bound();
    b.evaluate("document.body.innerHTML = '<canvas id=\"c\"></canvas><video id=\"v\"></video><audio id=\"au2\"></audio>';").unwrap();
    assert_eq!(
        ev(&b, "var c = document.getElementById('c'); String([typeof c.getContext, c.getContext('webgl'), Object.prototype.toString.call(c.getContext('2d')), document.createElement('canvas').getContext('experimental-webgl')].join())"),
        "function,,[object CanvasRenderingContext2D],"
    );
    // The page's own check, as written.
    assert_eq!(
        ev(&b, "var e = document.createElement('canvas'), t = e.getContext('webgl') || e.getContext('experimental-webgl'); String(!!(t && t instanceof WebGLRenderingContext))"),
        "false"
    );
    assert_eq!(
        ev(&b, "var v = document.getElementById('v'); String([typeof v.load, v.load(), typeof v.pause, v.pause(), v.paused, v.readyState, JSON.stringify(v.canPlayType('video/mp4')), v.currentTime, v.duration, v.ended].join())"),
        "function,,function,,true,0,\"\",0,NaN,false"
    );
    assert_eq!(
        ev(&b, "String([HTMLMediaElement.HAVE_NOTHING, HTMLMediaElement.HAVE_METADATA, HTMLMediaElement.HAVE_CURRENT_DATA, HTMLMediaElement.HAVE_FUTURE_DATA, HTMLMediaElement.HAVE_ENOUGH_DATA, v.HAVE_CURRENT_DATA].join())"),
        "0,1,2,3,4,2"
    );
    // An <audio> and a created element answer the same; a <div> has none of it.
    assert_eq!(
        ev(&b, "String([typeof document.getElementById('au2').play, document.createElement('video').paused, typeof document.createElement('div').play, typeof document.createElement('div').getContext].join())"),
        "function,true,undefined,undefined"
    );
    b.evaluate("var played = 'pending', p = v.play(); p.then(function () { played = 'resolved'; }, function (e) { played = e.name + ':' + (e instanceof DOMException); });").unwrap();
    assert_eq!(ev(&b, "Object.prototype.toString.call(p) + ' ' + played"), "[object Promise] NotSupportedError:true");
}

/// `MediaError` is the interface a media element's `error` would be. Pages
/// read the code constants; there is no playback, so nothing constructs one
/// and `error` stays null.
#[test]
fn media_error_exists_with_its_code_constants() {
    let b = bound();
    assert_eq!(
        ev(&b, "[typeof MediaError, MediaError.MEDIA_ERR_ABORTED, MediaError.MEDIA_ERR_NETWORK, MediaError.MEDIA_ERR_DECODE, MediaError.MEDIA_ERR_SRC_NOT_SUPPORTED, MediaError.prototype.MEDIA_ERR_ABORTED].join()"),
        "function,1,2,3,4,1"
    );
    assert_eq!(
        ev(&b, "var t; try { new MediaError(); t = 'no throw'; } catch (e) { t = e.name + ':' + e.message; } t"),
        "TypeError:Illegal constructor"
    );
    assert_eq!(ev(&b, "String(document.getElementById('vi').error)"), "null");
    assert_eq!(ev(&b, "String(document.createElement('audio').error)"), "null");
}

/// A timestamp with more than three fractional digits, or an offset written
/// `+HHMM`, used to be Invalid Date. `toISOString` then throws RangeError
/// Invalid time value.
#[test]
fn iso_dates_with_a_long_fraction_or_a_basic_offset_parse() {
    let b = bound();
    assert_eq!(
        ev(&b, "new Date('2024-10-16T18:22:11.123000+0000').toISOString()"),
        "2024-10-16T18:22:11.123Z"
    );
    assert_eq!(ev(&b, "String(new Date('2024-10-16T18:22:11.1Z').getUTCMilliseconds())"), "100");
    assert_eq!(ev(&b, "new Date('2024-10-16T18:22:11.1234Z').toISOString()"), "2024-10-16T18:22:11.123Z");
    assert_eq!(ev(&b, "new Date('2024-10-16 18:22:11Z').toISOString()"), "2024-10-16T18:22:11.000Z");
    assert_eq!(ev(&b, "String(isNaN(Date.parse('not-a-date')))"), "true");
    assert_eq!(
        ev(&b, "new Date('2020-06-08T09:16:15.779-07:30').toISOString()"),
        "2020-06-08T16:46:15.779Z"
    );
}

#[test]
fn event_subclasses_extend_event_with_their_init_members() {
    let b = bound();
    assert_eq!(
        ev(&b, "var k = new KeyboardEvent('keydown', { key: 'a', code: 'KeyA', ctrlKey: true, bubbles: true, keyCode: 65 }); \
                [k.type, k.key, k.code, k.ctrlKey, k.shiftKey, k.repeat, k.keyCode, k.bubbles, k instanceof UIEvent, k instanceof Event, k.getModifierState('Control')].join('|')"),
        "keydown|a|KeyA|true|false|false|65|true|true|true|true"
    );
    assert_eq!(
        ev(&b, "var m = new MouseEvent('click', { clientX: 10, clientY: 20, button: 2, relatedTarget: document.body }); \
                [m.clientX, m.clientY, m.x, m.pageY, m.offsetX, m.button, m.buttons, m.detail, m.relatedTarget === document.body, m instanceof UIEvent].join('|')"),
        "10|20|10|20|10|2|0|0|true|true"
    );
    // Defaults, with a fresh array per instance.
    assert_eq!(ev(&b, "var m1 = new MessageEvent('message', { data: { a: 1 }, origin: 'https://x.test' }); var m2 = new MessageEvent('message'); m1.ports.push(1); [m1.data.a, m1.origin, String(m2.data), m2.ports.length, m1.lastEventId === ''].join('|')"), "1|https://x.test|null|0|true");
    assert_eq!(ev(&b, "var e = new ErrorEvent('error', { message: 'boom', lineno: 7 }); [e.message, e.lineno, e.colno, String(e.error)].join('|')"), "boom|7|0|null");
    assert_eq!(ev(&b, "var p = new ProgressEvent('progress', { lengthComputable: true, loaded: 5, total: 10 }); [p.lengthComputable, p.loaded, p.total].join()"), "true,5,10");
    assert_eq!(ev(&b, "var w = new WheelEvent('wheel', { deltaY: 100 }); [w.deltaY, w.deltaX, w instanceof MouseEvent].join()"), "100,0,true");
    assert_eq!(ev(&b, "[new FocusEvent('focus') instanceof UIEvent, new PopStateEvent('popstate', { state: 3 }).state, new HashChangeEvent('hashchange', { newURL: 'u' }).newURL, new PageTransitionEvent('pageshow', { persisted: true }).persisted].join()"), "true,3,u,true");
    // They dispatch through the real event system.
    assert_eq!(
        ev(&b, "var got = []; document.getElementById('b').addEventListener('click', function (e) { got.push(e.constructor === MouseEvent, e.clientX, e instanceof Event, e.isTrusted); }); \
                document.getElementById('b').dispatchEvent(new MouseEvent('click', { clientX: 5, bubbles: true })); got.join()"),
        "true,5,true,false"
    );
    // `new` and an argument are required.
    assert_eq!(ev(&b, "var n1; try { MouseEvent('x'); n1 = 'no throw'; } catch (e) { n1 = e.name; } n1"), "TypeError");
    assert_eq!(ev(&b, "var n2; try { new KeyboardEvent(); n2 = 'no throw'; } catch (e) { n2 = e.name; } n2"), "TypeError");
    assert_eq!(ev(&b, "Object.prototype.toString.call(k)"), "[object KeyboardEvent]");
}

#[test]
fn geometry_types_compute_edges_and_serialise() {
    let b = bound();
    assert_eq!(ev(&b, "var r = new DOMRect(10, 20, 30, 40); [r.x, r.y, r.width, r.height, r.top, r.right, r.bottom, r.left].join()"), "10,20,30,40,20,40,60,10");
    // Negative sizes: the edges are the min and max.
    assert_eq!(ev(&b, "var n = new DOMRect(10, 20, -4, -6); [n.top, n.bottom, n.left, n.right].join()"), "14,20,6,10");
    assert_eq!(ev(&b, "JSON.stringify(DOMRect.fromRect({ x: 1, y: 2, width: 3, height: 4 }))"), r#"{"x":1,"y":2,"width":3,"height":4,"top":2,"right":4,"bottom":6,"left":1}"#);
    assert_eq!(ev(&b, "[r instanceof DOMRectReadOnly, new DOMRectReadOnly() instanceof DOMRect, new DOMRect().width].join()"), "true,false,0");
    assert_eq!(ev(&b, "var pt = new DOMPoint(1, 2); [pt.x, pt.y, pt.z, pt.w, pt instanceof DOMPointReadOnly, JSON.stringify(DOMPoint.fromPoint({ x: 5 }))].join('|')"), r#"1|2|0|1|true|{"x":5,"y":0,"z":0,"w":1}"#);
}

#[test]
fn existing_singletons_get_their_interfaces_and_the_rest_are_interface_only() {
    let b = bound();
    assert_eq!(
        ev(&b, "[navigator instanceof Navigator, history instanceof History, location instanceof Location, screen instanceof Screen, \
                performance instanceof Performance, localStorage instanceof Storage, sessionStorage instanceof Storage, \
                window instanceof Window, ({}) instanceof Window, matchMedia('(min-width: 1px)') instanceof MediaQueryList].join()"),
        "true,true,true,true,true,true,true,true,false,true"
    );
    // matchMedia results still work, and gain addListener.
    assert_eq!(ev(&b, "var q = matchMedia('(min-width: 1px)'); [typeof q.addListener, typeof q.removeListener, q.media].join()"), "function,function,(min-width: 1px)");
    // Interface-only objects exist, are not constructible, and chain correctly.
    assert_eq!(ev(&b, "[typeof ShadowRoot, typeof Attr, typeof NamedNodeMap, typeof CSSStyleSheet, typeof Range, typeof Selection, typeof FileList].join()"), "function,function,function,function,function,function,function");
    assert_eq!(ev(&b, "[ShadowRoot.prototype instanceof DocumentFragment, CSSStyleSheet.prototype instanceof StyleSheet, Attr.prototype instanceof Node].join()"), "true,true,true");
    assert_eq!(ev(&b, "var t; try { new ShadowRoot(); t = 'no throw'; } catch (e) { t = e.name; } t"), "TypeError");
    assert_eq!(ev(&b, "var w; try { new Window(); w = 'no throw'; } catch (e) { w = e.name; } w"), "TypeError");
    // Constructors for features the engine does not have stay UNDEFINED, so
    // `typeof WebAssembly` style feature detection keeps working.
    assert_eq!(
        ev(&b, "[typeof WebAssembly, typeof Notification, typeof AudioContext, typeof OffscreenCanvas].join()"),
        "undefined,undefined,undefined,undefined"
    );
    // BroadcastChannel is real now (web_broadcast.js, web_broadcast_tests.rs).
    assert_eq!(ev(&b, "typeof BroadcastChannel"), "function");
}

#[test]
fn cdatasection_and_processinginstruction_interfaces_exist() {
    let b = bound();
    assert_eq!(
        ev(&b, "[typeof CDATASection, typeof ProcessingInstruction].join()"),
        "function,function"
    );
    assert_eq!(
        ev(&b, "[CDATASection.prototype instanceof Text, CDATASection.prototype instanceof CharacterData, CDATASection.prototype instanceof Node].join()"),
        "true,true,true"
    );
    assert_eq!(
        ev(&b, "[ProcessingInstruction.prototype instanceof CharacterData, ProcessingInstruction.prototype instanceof Node].join()"),
        "true,true"
    );
    assert_eq!(
        ev(&b, "var t1; try { new CDATASection(); t1 = 'no throw'; } catch (e) { t1 = e.name; } t1"),
        "TypeError"
    );
    assert_eq!(
        ev(&b, "var t2; try { new ProcessingInstruction(); t2 = 'no throw'; } catch (e) { t2 = e.name; } t2"),
        "TypeError"
    );
    // YouTube webcomponents-sd Tag 878 iteration
    assert_eq!(
        ev(&b, "['Document','DocumentFragment','Element','Text','Comment','CDATASection','ProcessingInstruction'].every(function(a){ return typeof Object.create(window[a].prototype) === 'object'; })"),
        "true"
    );
}

#[test]
fn window_inherits_from_window_prototype_and_event_target_prototype() {
    let b = bound();
    // 1. Object.getPrototypeOf(window) === Window.prototype
    assert_eq!(
        ev(&b, "String(Object.getPrototypeOf(window) === Window.prototype)"),
        "true"
    );
    // 2. window instanceof Window
    assert_eq!(
        ev(&b, "String(window instanceof Window)"),
        "true"
    );
    // 3. window instanceof EventTarget
    assert_eq!(
        ev(&b, "String(window instanceof EventTarget)"),
        "true"
    );
    // 4. a property defined on EventTarget.prototype is visible on window
    assert_eq!(
        ev(&b, "EventTarget.prototype.__custom_test_prop = 'from_event_target'; window.__custom_test_prop"),
        "from_event_target"
    );
    // 5. webcomponents-sd __shady_native_addEventListener pattern works on window
    assert_eq!(
        ev(&b, "var called = false; EventTarget.prototype.__shady_native_addEventListener = function() { called = true; }; window.__shady_native_addEventListener('test', function(){}, true); String(called)"),
        "true"
    );
}


/// The interfaces the SVG transform DOM adds (#1171), as Chrome for Testing 148.0.7778.216 has them: each a
/// global function that cannot be constructed, inheriting from what Chrome's does, and the paint servers'
/// elements instances of theirs. There is no published list of global names in this repository; this pins
/// the seven.
#[test]
fn the_svg_transform_and_paint_server_interfaces_exist_as_in_chrome() {
    let bindings = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    bindings
        .set_document(Rc::new(
            Document::parse_html(
                "<!DOCTYPE html><svg><linearGradient id=lg></linearGradient><radialGradient id=rg></radialGradient><pattern id=pt></pattern></svg>",
            )
            .unwrap(),
        ))
        .unwrap();
    assert_eq!(
        ev(
            &bindings,
            "var names = ['SVGTransform', 'SVGTransformList', 'SVGAnimatedTransformList', 'SVGGradientElement', \
               'SVGLinearGradientElement', 'SVGRadialGradientElement', 'SVGPatternElement']; \
             var out = names.map(function (n) { var C = window[n], t; try { new C(); t = 'no'; } catch (e) { t = e.name; } \
               return n + ':' + typeof C + ':' + t + ':' + Object.getPrototypeOf(C.prototype).constructor.name; }); \
             var $ = function (i) { return document.getElementById(i); }; \
             out.push([$('lg') instanceof SVGLinearGradientElement, $('lg') instanceof SVGGradientElement, \
               $('rg') instanceof SVGRadialGradientElement, $('pt') instanceof SVGPatternElement, \
               $('pt') instanceof SVGGradientElement].join(',')); \
             out.join(' ')"
        ),
        "SVGTransform:function:TypeError:Object SVGTransformList:function:TypeError:Object \
         SVGAnimatedTransformList:function:TypeError:Object SVGGradientElement:function:TypeError:SVGElement \
         SVGLinearGradientElement:function:TypeError:SVGGradientElement SVGRadialGradientElement:function:TypeError:SVGGradientElement \
         SVGPatternElement:function:TypeError:SVGElement true,true,true,true,false"
    );
}

/// AUDIO-CTOR: `new Audio(src)` (HTML §4.8.10.1). youtube.com's kevlar_base makes its voice
/// search sounds with `new Audio` and stopped with "Audio is not defined".
///
/// Chrome for Testing 148.0.7778.216 (tools/parity_oracle/audio_ctor_log.mjs): an
/// HTMLAudioElement (and HTMLMediaElement), tagName AUDIO, `preload="auto"` set as an attribute,
/// no `src` attribute without an argument (`new Audio(undefined)` too), `src` set as given and read
/// back resolved, `null` set as "null", not connected and not in the document, a new element each
/// call, `Audio.prototype === HTMLAudioElement.prototype`, name "Audio", length 0, a writable,
/// configurable, non-enumerable global, and a TypeError when called without `new`.
#[test]
fn audio_named_constructor_makes_a_detached_audio_element() {
    let b = bound();
    b.set_location(&url::Url::parse("http://oracle.test/dir/page.html").unwrap()).unwrap();
    // `getElementsByTagName('audio')` is 1: PAGE's own <audio id="au">, not the new element.
    assert_eq!(
        ev(&b, "var a = new Audio(); String([a instanceof HTMLAudioElement, a instanceof HTMLMediaElement, a.tagName, a.preload, a.getAttribute('preload'), JSON.stringify(a.src), a.hasAttribute('src'), a.isConnected, a.parentNode, document.getElementsByTagName('audio').length, a.outerHTML].join('|'))"),
        "true|true|AUDIO|auto|auto|\"\"|false|false||1|<audio preload=\"auto\"></audio>"
    );
    assert_eq!(
        ev(&b, "var s = new Audio('sounds/x.mp3'); String([s.src, s.getAttribute('src'), s.outerHTML].join('|'))"),
        "http://oracle.test/dir/sounds/x.mp3|sounds/x.mp3|<audio preload=\"auto\" src=\"sounds/x.mp3\"></audio>"
    );
    assert_eq!(
        ev(&b, "String([new Audio(undefined).hasAttribute('src'), new Audio(null).getAttribute('src'), new Audio() !== new Audio()].join('|'))"),
        "false|null|true"
    );
    assert_eq!(
        ev(&b, "var d = Object.getOwnPropertyDescriptor(globalThis, 'Audio'); String([typeof Audio, Audio.name, Audio.length, Audio.prototype === HTMLAudioElement.prototype, Object.getPrototypeOf(a) === HTMLAudioElement.prototype, a.constructor === HTMLAudioElement, d.writable, d.enumerable, d.configurable].join('|'))"),
        "function|Audio|0|true|true|true|true|false|true"
    );
    assert_eq!(
        ev(&b, "var t; try { Audio(); t = 'no throw'; } catch (e) { t = e.constructor.name + ': ' + e.message; } t"),
        "TypeError: Failed to construct 'Audio': Please use the 'new' operator, this DOM object constructor cannot be called as a function."
    );
    // Nothing plays: the element answers as a fresh media element does.
    assert_eq!(ev(&b, "String([a.paused, a.readyState, a.networkState].join('|'))"), "true|0|0");
}

/// cargurus.com's header (Radix UI Select) calls `new DocumentFragment()` and
/// HiWave threw "Illegal constructor"; React's error boundary then took the
/// page down. Chrome lets script construct DocumentFragment, Text, Comment,
/// Range, Document and StaticRange (DOM §4.7, §4.10, §4.11, §4.14, §4.5,
/// §5.4); Node, CharacterData, Element, HTMLElement, CDATASection,
/// ProcessingInstruction and AbstractRange stay illegal.
#[test]
fn dom_node_constructors_match_chrome() {
    let b = bound();
    // DocumentFragment: an empty fragment of the current document.
    assert_eq!(ev(&b, "var f = new DocumentFragment(); [f.nodeType, f.ownerDocument === document, f instanceof DocumentFragment, f instanceof Node, f.childNodes.length, Object.prototype.toString.call(f)].join()"),
        "11,true,true,true,0,[object DocumentFragment]");
    // It works as one: appendChild, querySelector, then moved into the document later (a portal's container).
    assert_eq!(ev(&b, "var f2 = new DocumentFragment(); var sp = document.createElement('span'); sp.id = 'portal'; f2.appendChild(sp); \
        var found = f2.querySelector('#portal') === sp; document.body.appendChild(f2); \
        [found, document.getElementById('portal') === sp, sp.parentNode === document.body, f2.childNodes.length].join()"),
        "true,true,true,0");
    // Text and Comment take their data, default empty.
    assert_eq!(ev(&b, "var t = new Text('x'); [t.data, t.nodeType, t instanceof Text, t.ownerDocument === document, new Text().data === ''].join()"),
        "x,3,true,true,true");
    assert_eq!(ev(&b, "var c = new Comment('c'); [c.data, c.nodeType, c instanceof Comment, c.ownerDocument === document, new Comment().data === ''].join()"),
        "c,8,true,true,true");
    assert_eq!(ev(&b, "var t2 = new Text('moved'); document.getElementById('sp').appendChild(t2); document.getElementById('sp').textContent"), "moved");
    // Range: collapsed at the start of the document.
    assert_eq!(ev(&b, "var r = new Range(); [r.collapsed, r.startContainer === document, r.startOffset, r instanceof Range].join()"),
        "true,true,0,true");
    // Document: a new, empty document.
    assert_eq!(ev(&b, "var d = new Document(); [d.nodeType, d instanceof Document, d !== document, d.childNodes.length].join()"),
        "9,true,true,0");
    // StaticRange from its four members.
    assert_eq!(ev(&b, "var n = document.getElementById('d'); var s = new StaticRange({ startContainer: n, startOffset: 0, endContainer: n, endOffset: 1 }); \
        [s.startContainer === n, s.endOffset, s.collapsed, s instanceof StaticRange].join()"),
        "true,1,false,true");
    // A subclass of a constructible interface gets its own prototype.
    assert_eq!(ev(&b, "class MyFrag extends DocumentFragment {} var mf = new MyFrag(); [mf instanceof MyFrag, mf instanceof DocumentFragment, mf.nodeType].join()"),
        "true,true,11");
    // Still illegal.
    for name in ["Node", "CharacterData", "Element", "HTMLElement", "CDATASection", "ProcessingInstruction", "AbstractRange"] {
        assert_eq!(ev(&b, &format!("var e1; try {{ new {name}(); e1 = 'no throw'; }} catch (e) {{ e1 = e.name; }} e1")), "TypeError", "new {name}()");
    }
    // Called without `new`, the constructible ones throw a TypeError too.
    for name in ["DocumentFragment", "Text", "Comment", "Range", "Document"] {
        assert_eq!(ev(&b, &format!("var e2; try {{ {name}(); e2 = 'no throw'; }} catch (e) {{ e2 = e.name; }} e2")), "TypeError", "{name}()");
    }
}
