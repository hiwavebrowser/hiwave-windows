
(function (g) {
    var N = {
        root: __rustkit_dom_root, byId: __rustkit_dom_by_id,
        collect: __rustkit_dom_collect, info: __rustkit_dom_info,
        attr: __rustkit_dom_attr, mutate: __rustkit_dom_mutate,
        write: __rustkit_dom_write, matches: __rustkit_dom_matches,
        value: __rustkit_dom_value, resolve: __rustkit_dom_resolve,
        checked: __rustkit_dom_checked, indeterminate: __rustkit_dom_indeterminate, submit: __rustkit_dom_submit,
        navigate: __rustkit_dom_navigate, stop: __rustkit_dom_stop, insertedScript: __rustkit_dom_inserted_script,
        hit: __rustkit_dom_hit, svgHit: __rustkit_dom_svg_hit, noteWheel: __rustkit_dom_note_wheel,
        wheelAttribute: __rustkit_dom_wheel_attribute,
        rangeTextRects: __rustkit_dom_range_text_rects, setAdopted: __rustkit_dom_set_adopted,
        setSheetDisabled: __rustkit_dom_set_sheet_disabled,
        registerProperty: __rustkit_dom_register_property,
        scrollElement: __rustkit_dom_scroll_element,
        animate: __rustkit_dom_animate, cssAnimations: __rustkit_dom_css_animations,
        cssControl: __rustkit_dom_css_control, animated: __rustkit_dom_animated,
        styleRead: __rustkit_style_read, styleWrite: __rustkit_style_write,
        handle: __rustkit_dom_handle, sweep: __rustkit_dom_sweep,
        treeRoot: __rustkit_dom_tree_root, noteDetached: __rustkit_dom_note_detached
    };
    delete g.__rustkit_style_read;
    delete g.__rustkit_style_write;
    ['root', 'by_id', 'collect', 'info', 'attr', 'mutate', 'write', 'matches', 'value', 'resolve', 'checked', 'indeterminate', 'submit', 'navigate', 'stop',
        'inserted_script', 'hit', 'svg_hit', 'note_wheel', 'wheel_attribute', 'range_text_rects', 'set_adopted', 'set_sheet_disabled', 'register_property', 'scroll_element', 'animate', 'css_animations', 'css_control', 'animated',
        'handle', 'sweep', 'tree_root', 'note_detached'].forEach(function (n) {
        delete g['__rustkit_dom_' + n];
    });
    // The DOM's dirty flag (a native registered as a global), for
    // web_observers_live.js.
    __rk.domDirty = g.__rustkit_dom_dirty;
    __rk.parseColor = g.__rustkit_parse_color;
    delete g.__rustkit_parse_color;
    // The frame tree's top window as the engine knows it: this window,
    // until it is attached as a frame (`DomBindings::attach_frame`).
    __rk.realTop = g;
    delete g.__rustkit_dom_dirty;

    // Which events the engine made (DOM §2.2 `isTrusted`). The sets are
    // this closure's and are read with methods taken now, before any page
    // script: a page cannot add to them, and replacing `WeakSet.prototype.has`
    // or `Object.defineProperty` afterwards changes nothing here.
    var uncurry = Function.prototype.bind.bind(Function.prototype.call);
    // The constructor of install time too, for a set made later.
    var WeakSetNow = WeakSet;
    var setAdd = uncurry(WeakSet.prototype.add), setHas = uncurry(WeakSet.prototype.has),
        setDrop = uncurry(WeakSet.prototype['delete']);
    var defineOwn = Object.defineProperty;
    // The documents of a frame tree share these (`__rk.shared` is
    // one object for every realm of the runtime): an event made in one
    // window and dispatched in another is stamped once, and reads the same.
    var SHARED = __rk.shared;
    var TRUSTED = SHARED.trusted || (SHARED.trusted = new WeakSet()),
        UNDISPATCHED = SHARED.undispatched || (SHARED.undispatched = new WeakSet()),
        STAMPED = SHARED.stamped || (SHARED.stamped = new WeakSet());
    var TRUST_GET = SHARED.trustGet || (SHARED.trustGet =
        Object.getOwnPropertyDescriptor({ get isTrusted() { return setHas(TRUSTED, this); } }, 'isTrusted').get);
    // Which events are cancelled (DOM §2.2 "canceled flag"). Held here, so
    // `defaultPrevented` is read-only and only `preventDefault()` (or
    // `returnValue = false`, or an on<type> handler returning false) by a
    // listener that may cancel sets it: a passive listener cannot. Shared
    // by the frame tree, as the trust sets are: an event cancelled in one
    // window reads cancelled in the window that made it.
    var CANCELED = SHARED.canceled || (SHARED.canceled = new WeakSet());
    // Whether an event may be cancelled (WHL3): shared the same way, so
    // `cancelable` reads the same in every window of the frame tree. (The
    // slot's name is not an event member's name.)
    var CANCELABLE = SHARED.cancelables || (SHARED.cancelables = new WeakSet());
    function setCancelable(ev, on) { if (on) setAdd(CANCELABLE, ev); else setDrop(CANCELABLE, ev); }
    // A real event is one whose prototype chain holds the `Event.prototype`
    // of some window of the frame tree, not only this one's: an event made
    // in a frame and dispatched here keeps the canceled flag, not a
    // `defaultPrevented` property. Each realm adds its own prototype when
    // its `Event` is defined (below), and a frame's realm takes its own out
    // when the frame goes (`dropEventProto`; REALM-LEAK-FIX: the shared
    // table held every dropped frame's realm alive). A gone realm's slot is
    // null until a new realm takes it.
    var isProto = uncurry(Object.prototype.isPrototypeOf);
    var EVENT_PROTOS = SHARED.eventProtos || (SHARED.eventProtos = []);
    function isRealEvent(ev) {
        for (var k = 0; k < EVENT_PROTOS.length; k++) {
            var proto = EVENT_PROTOS[k];
            if (proto !== null && isProto(proto, ev)) return true;
        }
        return false;
    }
    // Give an event object its `isTrusted`: an own accessor with no setter
    // that cannot be redefined ([LegacyUnforgeable]). Throws a TypeError
    // for an object that will not take it.
    function stamp(ev) {
        if (setHas(STAMPED, ev)) return;
        defineOwn(ev, 'isTrusted', getterDesc(TRUST_GET));
        setAdd(STAMPED, ev);
    }
    // The engine made this event. It reads trusted through its one
    // dispatch, the next `dispatchEvent` of it; one dispatched again (by
    // a page that kept it) is not trusted any more.
    //
    // Only an event this code just made with a constructor kept at install
    // (`make`) can be trusted, and once: whatever a page has put on the
    // window since never builds an event the engine marks.
    //
    // The constructors and prototypes are each window's own (an event is
    // built on the prototype of the window that makes it). What is kept
    // about an event is the frame tree's, as the trust sets are: one
    // window makes an event, another may dispatch it, and a listener may
    // reach it through either window's prototypes; all of them read and
    // write the one record.
    var CTORS = Object.create(null), MADE = SHARED.made || (SHARED.made = new WeakSet());
    // The engine builds its events with nothing a page can reach: these
    // built-ins are taken now, and every descriptor has no prototype.
    var objCreate = Object.create, hasOwn = uncurry(Object.prototype.hasOwnProperty), isArray = Array.isArray, dateNow = Date.now;
    var setProto = Object.setPrototypeOf, mathMax = Math.max, mathRound = Math.round, mathAbs = Math.abs;
    // What describes an engine event (the embedder's literal) inherits
    // from nothing before the engine reads or writes a field of it.
    function bare(o) { return setProto(o, null); }
    // An event's dispatch state under the engine's own keys: own
    // properties of an engine event from the start (`make`). The keys are
    // the frame tree's, like the event state above: an event stopped
    // through one window's prototype is stopped in another's dispatch,
    // and its path reads the same through either.
    var STOP = SHARED.stop || (SHARED.stop = Symbol('rustkit.stop')),
        STOP_NOW = SHARED.stopNow || (SHARED.stopNow = Symbol('rustkit.stopNow'));
    var ORIGIN = SHARED.origin || (SHARED.origin = Symbol('rustkit.origin')),
        PATH = SHARED.path || (SHARED.path = Symbol('rustkit.path'));
    function getterDesc(get) {
        var d = objCreate(null);
        d.get = get; d.set = undefined; d.enumerable = true; d.configurable = false;
        return d;
    }
    function fixed(o, k, v) {
        var d = objCreate(null);
        d.value = v; d.writable = true; d.enumerable = true; d.configurable = false;
        defineOwn(o, k, d);
    }
    // What the engine adds to its event past the interface's fields (a
    // point's page and offset coordinates), defined as the fields are.
    function extra(ev, at) {
        for (var k in at) {
            if (!hasOwn(at, k)) continue;
            if (hasOwn(ev, k)) { fixed(ev, k, at[k]); continue; }
            var d = objCreate(null);
            d.value = at[k]; d.writable = false; d.enumerable = true; d.configurable = true;
            defineOwn(ev, k, d);
        }
    }
    // This window becomes a frame's (`DomBindings::attach_frame`): its
    // `parent`, the frame tree's `top` and its `frameElement`, defined with
    // the built-ins of install whatever the frame's page has done since.
    __rk.becomeFrame = function (up, top, el) {
        function own(name, value, writable) {
            var d = objCreate(null);
            d.value = value; d.writable = writable; d.enumerable = true; d.configurable = true;
            defineOwn(g, name, d);
        }
        own('parent', up, true);
        own('top', top, false);
        own('frameElement', el, false);
        __rk.realTop = top;
        // A frame's document has open/write/close (JETSTREAM-IFRAME-SYNC).
        if (__rk.installFrameWrite) __rk.installFrameWrite(el);
    };
    // An interface's own fields (`[name, default]` pairs), its parent and
    // a finishing step (a direct call; WheelEvent's legacy deltas).
    var FIELDS = Object.create(null), PARENT = Object.create(null), FINISH = Object.create(null);
    // The install scripts give the engine its constructors here (host
    // object only; the last one an install script gives wins).
    var PROTOS = Object.create(null), EVTYPE = SHARED.evType || (SHARED.evType = new WeakMap()),
        KIND = SHARED.kind || (SHARED.kind = new WeakMap());
    // An event's dispatch state, private: `target`, `currentTarget` and
    // `eventPhase` are read-only getters over these (as in Chrome), and an
    // event being dispatched is in DISPATCHING, which the initializers
    // check. Shared by the frame tree: an event in flight in one window
    // is in flight for every window's `initEvent` and `dispatchEvent`, and
    // its target reads the same through every window's `Event.prototype`.
    var EV_TARGET = SHARED.evTarget || (SHARED.evTarget = new WeakMap()),
        EV_CURRENT = SHARED.evCurrent || (SHARED.evCurrent = new WeakMap()),
        EV_PHASE = SHARED.evPhase || (SHARED.evPhase = new WeakMap()),
        DISPATCHING = SHARED.dispatching || (SHARED.dispatching = new WeakSet()),
        // The path of a dispatch that crossed a shadow tree: each node's shadow-adjusted target,
        // relatedTarget and closed-tree flags (DOM §2.9), what composedPath() and each listener read.
        PINFO = SHARED.pinfo || (SHARED.pinfo = new WeakMap());
    __rk.isDispatching = function (e) { return setHas(DISPATCHING, e); };
    var mapGet = uncurry(WeakMap.prototype.get), mapSet = uncurry(WeakMap.prototype.set), mapHas = uncurry(WeakMap.prototype.has);
    __rk.keepCtor = function (name, C, parent, fields) {
        if (typeof C !== 'function') return;
        CTORS[name] = C;
        PROTOS[name] = C.prototype;
        if (typeof parent === 'string') { PARENT[name] = parent; FIELDS[name] = fields || []; }
        // An interface's prototype cannot be replaced (Web IDL).
        try { defineOwn(C, 'prototype', { writable: false }); } catch (_) {}
    };
    // An event's type as its constructor or initEvent set it: what dispatch
    // and activation read, whatever a page defines on the prototypes.
    // An engine event is always in the map; only a page's own event, which
    // is never trusted, falls back to its `type`.
    function evType(e) { return mapHas(EVTYPE, e) ? mapGet(EVTYPE, e) : e.type; }
    __rk.keepFinish = function (name, fn) { if (typeof fn === 'function') FINISH[name] = fn; };
    // A click made by the engine as a mouse or pointer event, or made by
    // script with the MouseEvent of install time.
    function isMouseClick(e) {
        var k = mapGet(KIND, e);
        if (k !== undefined) return k === 'MouseEvent' || k === 'PointerEvent';
        return !!PROTOS.MouseEvent && isProto(PROTOS.MouseEvent, e);
    }
    __rk.hasCtor = function (name) { return typeof CTORS[name] === 'function'; };
    // The engine's event: an object of the interface's prototype with
    // every field an own, non-configurable property, built here and
    // nowhere else (no constructor, no call through a built-in a page can
    // replace). `init` is the engine's own object literal.
    function make(name, type, init) {
        if (!PROTOS[name] || (name !== 'Event' && !FIELDS[name])) name = 'Event';
        var i = init || objCreate(null);
        function arg(k) { return hasOwn(i, k) ? i[k] : undefined; }
        var ev = objCreate(PROTOS[name]);
        mapSet(EVTYPE, ev, '' + type);
        defineOwn(ev, 'type', getterDesc(TYPE_GET));
        fixed(ev, 'bubbles', !!arg('bubbles'));
        setCancelable(ev, !!arg('cancelable'));
        fixed(ev, 'composed', !!arg('composed'));
        stamp(ev);
        // On performance.now()'s clock, the page clock (`__rk.perfNow`, out of page script's reach).
        fixed(ev, 'timeStamp', typeof __rk.perfNow === 'function' ? __rk.perfNow() : dateNow());
        fixed(ev, ORIGIN, null); fixed(ev, PATH, null);
        fixed(ev, STOP, false); fixed(ev, STOP_NOW, false);
        // The fields, the root interface's first.
        var chain = objCreate(null), depth = 0, n;
        for (n = name; n !== 'Event' && FIELDS[n]; n = PARENT[n]) chain[depth++] = n;
        while (depth > 0) {
            var fields = FIELDS[chain[--depth]];
            for (var j = 0; j < fields.length; j++) {
                var f = fields[j], v = arg(f[0]);
                fixed(ev, f[0], v === undefined ? (isArray(f[1]) ? [] : f[1]) : v);
            }
        }
        var finish = FINISH[name];
        if (finish) finish(ev, i);
        mapSet(KIND, ev, name);
        setAdd(MADE, ev);
        return ev;
    }
    __rk.make = make;
    function trust(ev) {
        if (!setHas(MADE, ev) || !mapHas(EVTYPE, ev)) throw new TypeError('not an engine-made event');
        setDrop(MADE, ev);
        stamp(ev);
        setAdd(TRUSTED, ev);
        setAdd(UNDISPATCHED, ev);
        return ev;
    }
    // For the embedder's other scripts, which hold the host object.
    __rk.trust = trust;
    // A field the user edited (it commits with `change` when it loses the
    // focus): kept here, not as a property of the element.
    var EDITED = new WeakSet();
    __rk.markEdited = function (el) { setAdd(EDITED, el); };
    __rk.takeEdited = function (el) { var was = setHas(EDITED, el); if (was) setDrop(EDITED, el); return was; };

    if (typeof g.DOMException !== 'function') {
        g.DOMException = function DOMException(message, name) {
            if (!(this instanceof DOMException)) illegal();
            this.message = message === undefined ? '' : String(message);
            this.name = name === undefined ? 'Error' : String(name);
        };
        // The legacy `code` of the named errors (DOMException.code), as Chrome reports them.
        var DOM_CODES = { IndexSizeError: 1, HierarchyRequestError: 3, WrongDocumentError: 4, InvalidCharacterError: 5,
            NoModificationAllowedError: 7, NotFoundError: 8, NotSupportedError: 9, InUseAttributeError: 10,
            InvalidStateError: 11, SyntaxError: 12, InvalidModificationError: 13, NamespaceError: 14, InvalidAccessError: 15,
            TypeMismatchError: 17, SecurityError: 18, NetworkError: 19, AbortError: 20, URLMismatchError: 21,
            QuotaExceededError: 22, TimeoutError: 23, InvalidNodeTypeError: 24, DataCloneError: 25 };
        Object.setPrototypeOf(DOM_CODES, null);
        g.DOMException.prototype = Object.create(Error.prototype, {
            constructor: { value: g.DOMException, writable: true, configurable: true },
            code: { get: function () { return DOM_CODES[this.name] || 0; }, configurable: true, enumerable: true }
        });
    }
    var DOMException = g.DOMException;

