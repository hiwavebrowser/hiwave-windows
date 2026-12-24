    var SLOT = Symbol('rustkit.node');
    // The record behind a wrapper: engine-owned, so it inherits nothing (a page's Object.prototype
    // cannot answer for a field it does not have). Fields: id, gen, and the children caches.
    function slotRecord(id, t) { var r = objCreate(null); r.id = id; r.gen = gen; r.tok = null; r.t = t; return r; }
    // Hooks web_shadow.js fills in so that events and tree queries can cross
    // a shadow boundary: `shadowParent(root, event)` is the host a composed
    // event goes on to from a shadow root, `retarget(target, against)` the
    // target as seen from another node's tree, `hostOf(root)` a shadow
    // root's host (or null for any other node). `mutation` is the
    // MutationObserver's (web_mutation_observer.js): set from the first
    // observe(), it sees every write below before it happens and gets back
    // what to record once it has. `scripts` is web_scripts.js's: it hears of
    // each element script creates, each insert before it happens (and gets
    // back what to run once it has), and each write to a node's own data.
    // It inherits from nothing and owns every hook from the start, so a
    // hook nobody installed reads as its own `undefined`.
    var HOOKS = objCreate(null);
    // Counts every tree and data write (attributes and character data included), whether or not a
    // MutationObserver is watching: web_xpath.js's iterators compare it, as Blink compares its DOM tree version.
    var domVersion = 0;
    HOOKS.version = function () { return domVersion; };
    HOOKS.shadowEvent = HOOKS.shadowParent = HOOKS.retarget = HOOKS.hostOf = HOOKS.mutation = HOOKS.scripts = undefined;
    HOOKS.windowNamed = HOOKS.hasListener = HOOKS.loadSnapshot = HOOKS.loadReplay = HOOKS.nodeId = HOOKS.byTag = HOOKS.hasMatcher = HOOKS.frames = HOOKS.attrs = HOOKS.watched = undefined;
    HOOKS.promote = undefined;
    // On the host object, for the embedder's other scripts.
    __rk.domHooks = HOOKS;
    var gen = 0;
    function currentSlot(node) {
        var s = node != null ? node[SLOT] : undefined;
        return s && s.gen === gen ? s : null;
    }
    function getter(proto, name, read, write) {
        var desc = { get: read, enumerable: true, configurable: true };
        if (write) desc.set = write;
        Object.defineProperty(proto, name, desc);
    }
    // For web_frames.js (installed only with nested browsing contexts on):
    // the node id of a wrapper of this document, or -1.
    HOOKS.nodeId = function (el) {
        var s = currentSlot(el);
        return s ? s.id : -1;
    };
    // The wrappers by node id. An object with index keys, not a Map: Boa reads, writes and
    // deletes an index property without a call, where each `Map` method is a native call.
    var cache = objCreate(null);
    // DOM-NODE-TABLE. A wrapper keeps its node: it is itself a native handle (`N.handle` with its
    // prototype). `cache` holds the wrappers of nodes in the document (and of detached trees not
    // yet swept, or held from Rust) strongly. A detached tree only script holds has its wrappers
    // in a token instead: the token holds a handle on the tree's root and every wrapper of the
    // tree, each wrapper holds the token (`rec.tok`), and `TOKENS` holds the token weakly, by
    // root id. The tree then lives while script can reach any of its wrappers, and goes as one
    // when it cannot (Chrome's lifetime for a detached tree). The sweep's move is native
    // (`N.sweep`); a wrapper in a token is found through its tree's root (`tokenOf`).
    var TOKENS = objCreate(null), tokCount = 0;
    var WeakRefCtor = g.WeakRef, wrDeref = uncurry(g.WeakRef.prototype.deref);
    // The live token of the detached tree rooted at `root`, or null (a dead one's entry goes).
    function tokenAt(root) {
        var r = TOKENS[root];
        if (!r) return null;
        var t = wrDeref(r);
        if (!t) { delete TOKENS[root]; tokCount--; }
        return t || null;
    }
    // The wrapper of node `id` in token `t`, or null. The index is built on the first lookup:
    // most swept trees are never looked into again.
    function tokenFind(t, id) {
        if (!t.byId) {
            t.byId = objCreate(null);
            for (var i = 0; i < t.n; i++) {
                var r = t.ws[i][SLOT];
                if (r.tok === t) t.byId[r.id] = t.ws[i];
            }
        }
        return t.byId[id] || null;
    }
    // The live token of the detached tree node `id` is in, or null. Asks for the tree's root only
    // while some token may live.
    function tokenOf(id) {
        if (!tokCount) return null;
        var root = N.treeRoot(gen, id);
        return root >= 0 ? tokenAt(root) : null;
    }
    // Put a token's wrappers back in `cache` and look at its tree again at the next sweep: done
    // before any tree write that involves a node of the tree, so a tree that goes back in the
    // document (or is changed) is never held weakly while it is in it.
    function promote(o) {
        var rec = currentSlot(o), t = rec && rec.tok;
        if (!t) return;
        for (var i = 0; i < t.n; i++) {
            var r = t.ws[i][SLOT];
            if (r.tok === t) { r.tok = null; cache[r.id] = t.ws[i]; }
        }
        if (tokenAt(t.root) === t) { delete TOKENS[t.root]; tokCount--; }
        N.noteDetached(gen, t.root);
    }
    // For web_shadow.js: attachShadow taking over a declarative root clears its children natively.
    HOOKS.promote = promote;
    __rk.sweepNodes = function () {
        var made = N.sweep(gen, cache, TOKENS, SLOT, tokenAt);
        if (!made) return;
        for (var i = 0; i < made.length; i += 2) {
            if (!TOKENS[made[i]]) tokCount++;
            TOKENS[made[i]] = new WeakRefCtor(made[i + 1]);
        }
    };

    function illegal() { throw new TypeError('Illegal constructor'); }
    // The node interfaces script may construct (DOM §4.5, §4.7, §4.10,
    // §4.14): their factories, filled in below with the document methods.
    // Every other interface here throws. A subclass's instance gets its
    // own prototype.
    var MAKE = objCreate(null);
    function iface(name, parent) {
        var ctor = function () {
            var make = MAKE[name];
            if (!make) illegal();
            if (!new.target) {
                throw new TypeError("Failed to construct '" + name + "': Please use the 'new' operator, " +
                    "this DOM object constructor cannot be called as a function.");
            }
            var made = make.apply(null, arguments);
            if (new.target !== ctor) Object.setPrototypeOf(made, new.target.prototype);
            return made;
        };
        Object.defineProperty(ctor, 'name', { value: name });
        if (parent) Object.setPrototypeOf(ctor.prototype, parent.prototype);
        Object.defineProperty(ctor.prototype, Symbol.toStringTag, { value: name });
        g[name] = ctor;
        return ctor;
    }
    // EventTarget is the one interface of this family script may construct
    // (DOM §2.7), on its own or as the base of a class. PLAIN holds the
    // objects made that way: they have no on<type> handler attributes.
    var PLAIN = new WeakSet();
    var EventTarget = function EventTarget() {
        if (!new.target) {
            throw new TypeError("Failed to construct 'EventTarget': Please use the 'new' operator, " +
                "this DOM object constructor cannot be called as a function.");
        }
        PLAIN.add(this);
    };
    Object.defineProperty(EventTarget.prototype, Symbol.toStringTag, { value: 'EventTarget' });
    g.EventTarget = EventTarget;
    var Node = iface('Node', EventTarget);
    var Document = iface('Document', Node);
    var CharacterData = iface('CharacterData', Node);
    var Text = iface('Text', CharacterData);
    var Comment = iface('Comment', CharacterData);
    var Element = iface('Element', Node);
    var HTMLElement = iface('HTMLElement', Element);
    var HTMLInputElement = iface('HTMLInputElement', HTMLElement);
    var HTMLTextAreaElement = iface('HTMLTextAreaElement', HTMLElement);
    var HTMLFormElement = iface('HTMLFormElement', HTMLElement);
    var HTMLScriptElement = iface('HTMLScriptElement', HTMLElement);
    // No prototype: a tag name is page text, and `constructor` or `toString` must not find a member.
    var elementProtos = objCreate(null);
    elementProtos.input = HTMLInputElement.prototype;
    elementProtos.textarea = HTMLTextAreaElement.prototype;
    elementProtos.form = HTMLFormElement.prototype;
    elementProtos.script = HTMLScriptElement.prototype;
    // The rest of the HTML element interfaces (HTML §4), so `el instanceof
    // HTMLAnchorElement` and `typeof HTMLImageElement` work on real nodes.
    // Tags without an interface of their own stay plain HTMLElement.
    (function () {
        var HTMLMediaElement = iface('HTMLMediaElement', HTMLElement);
        var byTag = {
            a: 'HTMLAnchorElement', area: 'HTMLAreaElement', audio: 'HTMLAudioElement', base: 'HTMLBaseElement',
            body: 'HTMLBodyElement', br: 'HTMLBRElement', button: 'HTMLButtonElement', canvas: 'HTMLCanvasElement',
            data: 'HTMLDataElement', details: 'HTMLDetailsElement', dialog: 'HTMLDialogElement', div: 'HTMLDivElement',
            dl: 'HTMLDListElement', embed: 'HTMLEmbedElement', fieldset: 'HTMLFieldSetElement', frameset: 'HTMLFrameSetElement', head: 'HTMLHeadElement',
            h1: 'HTMLHeadingElement', h2: 'HTMLHeadingElement', h3: 'HTMLHeadingElement', h4: 'HTMLHeadingElement',
            h5: 'HTMLHeadingElement', h6: 'HTMLHeadingElement', hr: 'HTMLHRElement', html: 'HTMLHtmlElement',
            iframe: 'HTMLIFrameElement', img: 'HTMLImageElement', label: 'HTMLLabelElement', legend: 'HTMLLegendElement',
            li: 'HTMLLIElement', link: 'HTMLLinkElement', map: 'HTMLMapElement', meta: 'HTMLMetaElement',
            meter: 'HTMLMeterElement', object: 'HTMLObjectElement', ol: 'HTMLOListElement', optgroup: 'HTMLOptGroupElement',
            option: 'HTMLOptionElement', output: 'HTMLOutputElement', p: 'HTMLParagraphElement', picture: 'HTMLPictureElement',
            pre: 'HTMLPreElement', progress: 'HTMLProgressElement', blockquote: 'HTMLQuoteElement', q: 'HTMLQuoteElement',
            select: 'HTMLSelectElement', slot: 'HTMLSlotElement', source: 'HTMLSourceElement', span: 'HTMLSpanElement',
            style: 'HTMLStyleElement', table: 'HTMLTableElement', td: 'HTMLTableCellElement', th: 'HTMLTableCellElement',
            tr: 'HTMLTableRowElement', thead: 'HTMLTableSectionElement', tbody: 'HTMLTableSectionElement',
            tfoot: 'HTMLTableSectionElement', template: 'HTMLTemplateElement', time: 'HTMLTimeElement',
            title: 'HTMLTitleElement', track: 'HTMLTrackElement', ul: 'HTMLUListElement', video: 'HTMLVideoElement'
        };
        var made = {};
        Object.keys(byTag).forEach(function (tag) {
            var name = byTag[tag];
            if (!made[name]) {
                var parent = (name === 'HTMLAudioElement' || name === 'HTMLVideoElement') ? HTMLMediaElement : HTMLElement;
                made[name] = iface(name, parent);
            }
            elementProtos[tag] = made[name].prototype;
        });
        // Canvas contexts are web_canvas.js's, which takes this way to a canvas's node
        // from the host object.
        __rk.canvasSlot = function (el) { var s = slotOf(el); return [s.gen, s.id]; };
        // MEDIA-AVF M1.2: the media element's state is the engine's, pushed with each
        // event (`__rk.mediaEvent` below) and read here; `load()` and `canPlayType()`
        // ask the engine (`__rk.mediaCall`, web_media.rs). M1.4: `play()`, `pause()`, a
        // `currentTime` write, `volume`, `muted` and `playbackRate` are calls the engine
        // runs at its next turn (where their events fire, as in Chrome 148,
        // docs/diagnostics/2026-12-07/media_play_cft148.json). What a call changes at
        // once (`paused`, `seeking`, `currentTime`) reads from the element's overrides
        // until the engine's state has seen the call (`seq`).
        var media = HTMLMediaElement.prototype;
        ['HAVE_NOTHING', 'HAVE_METADATA', 'HAVE_CURRENT_DATA', 'HAVE_FUTURE_DATA', 'HAVE_ENOUGH_DATA'].forEach(function (k, i) {
            HTMLMediaElement[k] = media[k] = i;
        });
        ['NETWORK_EMPTY', 'NETWORK_IDLE', 'NETWORK_LOADING', 'NETWORK_NO_SOURCE'].forEach(function (k, i) {
            HTMLMediaElement[k] = media[k] = i;
        });
        function mstate(el) { slotOf(el); return mediaStates.get(el) || MEDIA_INITIAL; }
        function mval(el, k) {
            var l = mediaLocal.get(el);
            if (l && l.over && k in l.over) return l.over[k];
            return mstate(el)[k];
        }
        function mcall(el, op, a, b) {
            var s = slotOf(el), r = __rk.mediaCall(s.gen, s.id, op, a, b);
            if (r === 'ok') mediaLocalOf(el).seq++;
            return r;
        }
        function mover(el, values) {
            var l = mediaLocalOf(el);
            l.over = l.over || {};
            for (var k in values) l.over[k] = values[k];
        }
        // `muted` starts as the element was made: with a `muted` attribute from the parser
        // or a clone, true (HTML §4.8.11.10). The attribute is never read again: set or
        // removed by script it changes nothing (Chrome 148, muted_attr_script /
        // muted_attr_parsed), and the engine reads the same default.
        function mmuted(el) {
            var l = mediaLocalOf(el);
            if (l.muted === null) l.muted = __rk.mediaCall(slotOf(el).gen, slotOf(el).id, 'defaultMuted') === true;
            return l.muted;
        }
        function finite(v, name) {
            v = Number(v);
            if (!isFinite(v)) throw new TypeError("Failed to set the '" + name + "' property on 'HTMLMediaElement': The provided double value is non-finite.");
            return v;
        }
        media.load = function load() {
            var s = slotOf(this);
            __rk.mediaCall(s.gen, s.id, 'load');
            // The load algorithm sets playbackRate back to defaultPlaybackRate at once
            // (Chrome 148, rate_limits); a new `src` does it at the load's `emptied`.
            var l = mediaLocal.get(this);
            if (l) l.rate = l.defaultRate;
        };
        media.canPlayType = function canPlayType(type) {
            if (arguments.length < 1) throw new TypeError("Failed to execute 'canPlayType' on 'HTMLMediaElement': 1 argument required, but only 0 present.");
            return __rk.mediaCall(0, 0, 'canPlayType', String(type));
        };
        media.play = function play() {
            var el = this, l = mediaLocalOf(el);
            if (mstate(el).error === 4) {
                return Promise.reject(new g.DOMException('The element has no supported sources.', 'NotSupportedError'));
            }
            var wasPaused = mval(el, 'paused');
            // An element attached to a MediaSource plays on the engine's clock, with no
            // player host (MSE-M2).
            var r = mcall(el, 'play', mmuted(el), mstate(el).mse != null);
            if (r === 'none') return Promise.reject(new g.DOMException('The element has no supported sources.', 'NotSupportedError'));
            if (r === 'blocked') {
                return Promise.reject(new g.DOMException("play() failed because the user didn't interact with the document first.", 'NotAllowedError'));
            }
            var p = new Promise(function (resolve, reject) { l.pending.push([resolve, reject]); });
            if (!wasPaused && mval(el, 'rs') >= 3) {
                // Already playing: the promise resolves (HTML §4.8.11.8, play() step 7).
                var now = l.pending.splice(0);
                Promise.resolve().then(function () { now.forEach(function (x) { x[0](); }); });
            }
            mover(el, { paused: false, ended: false });
            return p;
        };
        media.pause = function pause() {
            if (mcall(this, 'pause') === 'ok') mover(this, { paused: true });
        };
        getter(media, 'paused', function () { return mval(this, 'paused') !== false; });
        getter(media, 'ended', function () { return !!mval(this, 'ended'); });
        getter(media, 'seeking', function () { return !!mval(this, 'seeking'); });
        getter(media, 'currentTime', function () { return mval(this, 't') || 0; }, function (v) {
            v = finite(v, 'currentTime');
            var st = mstate(this);
            if (mcall(this, 'seek', v) !== 'ok') return;
            // Before metadata it is the default playback start position (Chrome 148:
            // the getter reads it, and the element seeks there once metadata is in).
            if (st.rs === 0) { mover(this, { t: Math.max(0, v) }); return; }
            var end = st.duration === null ? v : Math.min(v, st.duration);
            mover(this, { t: Math.max(0, end), seeking: true, ended: false });
        });
        getter(media, 'volume', function () { return mediaLocalOf(this).volume; }, function (v) {
            v = finite(v, 'volume');
            if (v < 0 || v > 1) {
                throw new g.DOMException("Failed to set the 'volume' property on 'HTMLMediaElement': The volume provided (" + v + ") is outside the range [0, 1].", 'IndexSizeError');
            }
            var l = mediaLocalOf(this);
            if (l.volume === v) return;
            l.volume = v;
            mcall(this, 'volume', mmuted(this) ? 0 : v, mmuted(this));
            mcall(this, 'event', 'volumechange');
        });
        getter(media, 'muted', function () { return mmuted(this); }, function (v) {
            v = !!v;
            var l = mediaLocalOf(this);
            if (mmuted(this) === v) { l.muted = v; return; }
            l.muted = v;
            mcall(this, 'volume', v ? 0 : l.volume, v);
            mcall(this, 'event', 'volumechange');
        });
        getter(media, 'defaultMuted', function () { return this.hasAttribute('muted'); }, function (v) {
            if (v) this.setAttribute('muted', ''); else this.removeAttribute('muted');
        });
        getter(media, 'playbackRate', function () { return mediaLocalOf(this).rate; }, function (v) {
            v = finite(v, 'playbackRate');
            // Chrome 148: 0, or [0.0625, 16]; else NotSupportedError, the rate unchanged.
            if (v !== 0 && (v < 0.0625 || v > 16)) {
                throw new g.DOMException("Failed to set the 'playbackRate' property on 'HTMLMediaElement': The provided playback rate (" + v + ") is not in the supported playback range.", 'NotSupportedError');
            }
            var l = mediaLocalOf(this);
            if (l.rate === v) return;
            l.rate = v;
            mcall(this, 'rate', v);
            mcall(this, 'event', 'ratechange');
        });
        getter(media, 'defaultPlaybackRate', function () { return mediaLocalOf(this).defaultRate; }, function (v) {
            v = finite(v, 'defaultPlaybackRate');
            // Chrome 148: a value playbackRate would refuse is ignored, with no error.
            if (v !== 0 && (v < 0.0625 || v > 16)) return;
            var l = mediaLocalOf(this);
            if (l.defaultRate === v) return;
            l.defaultRate = v;
            mcall(this, 'defaultRate', v);
            mcall(this, 'event', 'ratechange');
        });
        ['autoplay', 'loop', 'controls'].forEach(function (name) {
            getter(media, name, function () { return this.hasAttribute(name); }, function (v) {
                if (v) this.setAttribute(name, ''); else this.removeAttribute(name);
            });
        });
        getter(media, 'src', function () {
            var v = this.getAttribute('src');
            if (v === null) return '';
            try { return new g.URL(v, document.baseURI).href; } catch (_) { return v; }
        }, function (v) { this.setAttribute('src', String(v)); });
        getter(media, 'preload', function () {
            var v = this.getAttribute('preload');
            if (v === null) return 'metadata';
            v = v.toLowerCase();
            return v === '' ? 'auto' : (v === 'none' || v === 'metadata' || v === 'auto') ? v : 'metadata';
        }, function (v) { this.setAttribute('preload', String(v)); });
        // AUDIO-CTOR: the `Audio` named constructor (HTML §4.8.10.1): a new <audio> of the
        // window's document, not inserted, with preload="auto" and, when given, the `src`
        // attribute. Nothing loads or plays here (the element is an ordinary audio element).
        function Audio() {
            if (!new.target) {
                throw new TypeError("Failed to construct 'Audio': Please use the 'new' operator, " +
                    "this DOM object constructor cannot be called as a function.");
            }
            var el = g.document.createElement('audio');
            el.setAttribute('preload', 'auto');
            if (arguments.length > 0 && arguments[0] !== undefined) el.setAttribute('src', String(arguments[0]));
            return el;
        }
        Audio.prototype = made.HTMLAudioElement.prototype;
        Object.defineProperty(g, 'Audio', { value: Audio, writable: true, configurable: true, enumerable: false });
        getter(media, 'readyState', function () { return mstate(this).rs; });
        getter(media, 'networkState', function () { return mstate(this).ns; });
        getter(media, 'duration', function () { var d = mstate(this).duration; return d === null ? NaN : d; });
        getter(media, 'currentSrc', function () { return mstate(this).src; });
        // srcObject (HTML §4.8.11.2): Chrome 148's MediaProvider is MediaStream or
        // MediaSourceHandle, neither of which RustKit makes, so only null is taken; a
        // MediaSource attaches by object URL (media_mse_cft148 src_object).
        var srcObjects = new WeakMap();
        getter(media, 'srcObject', function () {
            var v = srcObjects.get(this);
            return v === undefined ? null : v;
        }, function (v) {
            if (v !== null && v !== undefined && !(typeof g.MediaStream === 'function' && v instanceof g.MediaStream)) {
                throw new TypeError("Failed to set the 'srcObject' property on 'HTMLMediaElement': The provided value is not of type '(MediaSourceHandle or MediaStream)'.");
            }
            srcObjects.set(this, v === undefined ? null : v);
        });
        getter(media, 'error', function () {
            var st = mstate(this);
            if (st.error === null) return null;
            if (!st.errorObject) {
                st.errorObject = Object.create(MediaError.prototype);
                Object.defineProperty(st.errorObject, 'code', { value: st.error, enumerable: true });
                Object.defineProperty(st.errorObject, 'message', { value: '', enumerable: true });
            }
            return st.errorObject;
        });
        // HTML §4.8.11.7: TimeRanges, read-only and not constructible.
        var TimeRanges = iface('TimeRanges');
        var rangesOf = new WeakMap();
        function ranges(list) {
            var r = Object.create(TimeRanges.prototype);
            rangesOf.set(r, list.slice());
            return r;
        }
        function rangeAt(r, i, end) {
            var list = rangesOf.get(r);
            if (!list) throw new TypeError('Illegal invocation');
            i = Number(i) >>> 0;
            if (i >= list.length) throw new g.DOMException("The index provided (" + i + ") is greater than or equal to the maximum bound (" + list.length + ").", 'IndexSizeError');
            return list[i][end ? 1 : 0];
        }
        getter(TimeRanges.prototype, 'length', function () { var l = rangesOf.get(this); if (!l) throw new TypeError('Illegal invocation'); return l.length; });
        TimeRanges.prototype.start = function start(i) { return rangeAt(this, i, false); };
        TimeRanges.prototype.end = function end(i) { return rangeAt(this, i, true); };
        // SourceBuffer.buffered (web_mse.js) answers the same interface.
        __rk.timeRanges = ranges;
        // An element attached to a MediaSource reads its buffered ranges live (MSE §2.4.4,
        // as Chrome 148 does at an append's updateend); any other, the engine's state.
        getter(media, 'buffered', function () {
            var st = mstate(this);
            var live = st.mse !== undefined && st.mse !== null && __rk.mseRanges ? __rk.mseRanges(st.mse) : null;
            return ranges(live || st.buffered);
        });
        getter(media, 'seekable', function () { return ranges(mstate(this).seekable); });
        var video = made.HTMLVideoElement.prototype;
        getter(video, 'videoWidth', function () { return mstate(this).w; });
        getter(video, 'videoHeight', function () { return mstate(this).h; });
        // `poster` reflects a URL attribute (HTML §4.8.9): absent is '', present is resolved against the base URL, the
        // way `src` above is.
        getter(video, 'poster', function () {
            var v = this.getAttribute('poster');
            if (v === null) return '';
            try { return new g.URL(v, document.baseURI).href; } catch (_) { return v; }
        }, function (v) { this.setAttribute('poster', String(v)); });
        // HTML §4.8.11. `MediaError` is the interface `video.error` would be,
        // and pages compare against the code constants. There is no playback
        // here, so the constructor stays illegal and `error` stays null.
        var MediaError = iface('MediaError');
        [['MEDIA_ERR_ABORTED', 1], ['MEDIA_ERR_NETWORK', 2], ['MEDIA_ERR_DECODE', 3], ['MEDIA_ERR_SRC_NOT_SUPPORTED', 4]].forEach(function (pair) {
            MediaError[pair[0]] = MediaError.prototype[pair[0]] = pair[1];
        });
        // Interface objects with no element of their own here: the checks
        // `x instanceof HTMLUnknownElement` / `SVGElement` still need a RHS.
        iface('HTMLUnknownElement', HTMLElement);
        var SVGElement = iface('SVGElement', Element);
        var SVGGraphicsElement = iface('SVGGraphicsElement', SVGElement);
        elementProtos.svg = iface('SVGSVGElement', SVGGraphicsElement).prototype;
    })();
    var DocumentFragment = iface('DocumentFragment', Node);
    var NodeList = iface('NodeList');
    var HTMLCollection = iface('HTMLCollection');

    var types = { ELEMENT_NODE: 1, TEXT_NODE: 3, PROCESSING_INSTRUCTION_NODE: 7,
                  COMMENT_NODE: 8, DOCUMENT_NODE: 9, DOCUMENT_TYPE_NODE: 10,
                  DOCUMENT_FRAGMENT_NODE: 11 };
    Object.keys(types).forEach(function (k) { Node[k] = Node.prototype[k] = types[k]; });

    function slotOf(o) {
        var s = o != null ? o[SLOT] : undefined;
        if (!s) throw new TypeError('Illegal invocation');
        return s;
    }
    // An element's interface; node_apis.js extends this by namespace.
    var elementProto = function (id) {
        return elementProtos[N.info(gen, id, 'local')] || HTMLElement.prototype;
    };
    // A shadow root is a fragment the DOM links to a host (dom/shadow.rs);
    // ShadowRoot is defined later, by web_interfaces.js.
    var fragmentProto = function () { return DocumentFragment.prototype; };
    function wrap(id) {
        if (typeof id !== 'number') return null;
        var w = cache[id];
        if (w) return w;
        // Marks the node wrapped; 256 is added for a node off the page's tree.
        var t = N.info(gen, id, 'wrap'), off = t >= 256, tok = null;
        if (off) {
            t -= 256;
            // A node of a detached tree held weakly: its wrapper, or the token a new one joins.
            tok = tokenOf(id);
            if (tok) {
                w = tokenFind(tok, id);
                if (w) return w;
            }
        }
        var proto = t === 1 ? elementProto(id)
                  : t === 3 ? Text.prototype : t === 9 ? Document.prototype
                  : t === 8 ? Comment.prototype : t === 11 ? fragmentProto(id)
                  : Node.prototype;
        // A node in the page's tree is held by the tree (and, once removed, until the sweep
        // gives it a token). Off the tree, the wrapper is the node's handle.
        w = (off && N.handle(gen, id, proto)) || objCreate(proto);
        var rec = slotRecord(id, t);
        defineOwn(w, SLOT, { value: rec });
        if (tok) {
            rec.tok = tok;
            tok.ws[tok.n++] = w;
            if (tok.byId) tok.byId[id] = w;
        } else {
            cache[id] = w;
        }
        return w;
    }
    // A node createElement / createTextNode / createComment / createDocumentFragment just made:
    // its type and interface are known, so no `info(wrap)` call. It is off the page's tree with no
    // token yet, so its wrapper is its handle, as on wrap()'s off-tree path (DOM-NODE-TABLE).
    // One descriptor, its `value` set per call: defineProperty reads it at once and keeps nothing of it.
    var SLOT_DESC = objCreate(null);
    function wrapNew(id, t, proto) {
        var w = N.handle(gen, id, proto) || objCreate(proto);
        SLOT_DESC.value = slotRecord(id, t);
        defineOwn(w, SLOT, SLOT_DESC);
        SLOT_DESC.value = undefined;
        cache[id] = w;
        return w;
    }
    // A wrapper from an older document answers null/empty: its gen no
    // longer matches, so the host functions return null for it.
    function info(o, field) { var s = slotOf(o); return N.info(s.gen, s.id, field); }
    function related(o, field) { var s = slotOf(o); return s.gen === gen ? wrap(N.info(s.gen, s.id, field)) : null; }
    function list(proto, ids, onlyElements) {
        var out = Object.create(proto), n = 0;
        if (typeof ids === 'string' && ids !== '') {
            ids.split(' ').forEach(function (id) {
                var w = wrap(Number(id));
                if (w && (!onlyElements || w.nodeType === 1)) out[n++] = w;
            });
        }
        Object.defineProperty(out, 'length', { value: n });
        return out;
    }
    // A node's children as the collection `children` (elements) or `childNodes` (nodes): the same
    // object while the child ids the engine reports are the same, as Chrome's live collections are (a
    // new one when they change; a held one stays the snapshot it was). The record keeps two things:
    // `list`, the collection the page gets, and `items`/`n`, the engine's own copy that its readers
    // (firstElementChild and the rest) use, so nothing a page does to its collection reaches them.
    // Built with plain loops and install-time built-ins. Each index of `list` is non-writable and
    // non-configurable, so a page's redefinition throws as Chrome's does.
    var lsSplit = uncurry(String.prototype.split), lsDef = Object.defineProperty;
    function cachedKids(o, onlyElements) {
        var s = slotOf(o);
        var ids = s.gen === gen ? N.info(s.gen, s.id, 'children') : '';
        var key = onlyElements ? 'kidsE' : 'kidsN';
        var c = s[key];
        if (c !== undefined && c.ids === ids) return c;
        var out = objCreate(onlyElements ? HTMLCollection.prototype : NodeList.prototype), n = 0, items = objCreate(null);
        if (typeof ids === 'string' && ids !== '') {
            var parts = lsSplit(ids, ' ');
            for (var i = 0; i < parts.length; i++) {
                var id = +parts[i], w = wrap(id);
                if (w && (!onlyElements || N.info(gen, id, 'type') === 1)) {
                    lsDef(out, n, { value: w, enumerable: true });
                    items[n] = w;
                    n++;
                }
            }
        }
        lsDef(out, 'length', { value: n });
        c = objCreate(null);
        c.ids = ids; c.list = out; c.items = items; c.n = n;
        s[key] = c;
        return c;
    }
    // The document's elements of one tag, for the embedder's scripts
    // (web_frames.js's scan): the native's answer read with plain loops,
    // no string or array method.
    // Whether a selector query can see a node outside the document (the engine's matcher is set).
    HOOKS.hasMatcher = function () {
        var s = doc ? doc[SLOT] : undefined;
        return !!s && s.gen === gen && N.collect(s.gen, s.id, 'hasMatcher', '') === true;
    };
    HOOKS.byTag = function (tag) {
        var s = doc ? doc[SLOT] : undefined, out = objCreate(null), n = 0;
        out.length = 0;
        if (!s || s.gen !== gen) return out;
        var ids = N.collect(s.gen, s.id, 'tag', tag);
        if (typeof ids !== 'string') return out;
        var id = -1;
        for (var i = 0; i <= ids.length; i++) {
            var c = i < ids.length ? ids[i] : ' ';
            if (c >= '0' && c <= '9') { id = (id < 0 ? 0 : id * 10) + (+c); continue; }
            if (id >= 0) { var w = wrap(id); if (w) out[n++] = w; }
            id = -1;
        }
        out.length = n;
        return out;
    };
    function collect(o, kind, arg) {
        var s = slotOf(o);
        return s.gen === gen ? N.collect(s.gen, s.id, kind, String(arg)) : '';
    }

    [NodeList, HTMLCollection].forEach(function (C) {
        C.prototype.item = function (i) { return this[i >>> 0] || null; };
        C.prototype[Symbol.iterator] = Array.prototype.values;
    });
    NodeList.prototype.forEach = Array.prototype.forEach;
    NodeList.prototype.entries = Array.prototype.entries;
    NodeList.prototype.keys = Array.prototype.keys;
    NodeList.prototype.values = Array.prototype.values;

