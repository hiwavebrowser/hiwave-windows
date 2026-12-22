    // An `<svg>` is one box in the layout. The shape of it a client point
    // is on, else the `<svg>`: found host-side, from the shapes' geometry
    // (svg_geometry.rs `shape_at`), with nothing a page can replace on the
    // way.
    var svgClientRect = Element.prototype.getBoundingClientRect;
    function svgShapeAt(svg, x, y) {
        var s = svg[SLOT];
        if (!s || s.gen !== gen) return svg;
        var r = svgClientRect.call(svg), b = geom(svg, 'client');
        var id = N.svgHit(s.gen, s.id, x - r.left - (b ? round(b.bl) : 0), y - r.top - (b ? round(b.bt) : 0), r.width, r.height);
        return id >= 0 ? (wrap(id) || svg) : svg;
    }
    function pointHit(x, y, method) {
        x = Number(x);
        y = Number(y);
        // WebIDL `double` throws on NaN and infinities. Chrome does the same
        // for elementFromPoint; the coordinates have to be finite before the call.
        if (!isFinite(x) || !isFinite(y)) {
            throw new TypeError("Failed to execute '" + method + "' on 'Document': The provided double value is non-finite.");
        }
        var w = g.innerWidth, h = g.innerHeight;
        if (typeof w === 'number' && typeof h === 'number' && (x < 0 || y < 0 || x >= w || y >= h)) return null;
        var id = N.hit(x, y);
        // A point of the viewport no box is under is the root element's
        // (Chrome for Testing 148: HTML below a short body, not BODY).
        if (id === -1) {
            var root = g.document.documentElement;
            return root && root[SLOT] ? root[SLOT].id : null;
        }
        return id == null ? null : id;
    }
    Document.prototype.elementFromPoint = function (x, y) {
        var id = pointHit(x, y, 'elementFromPoint');
        if (id == null) return null;
        var node = wrap(id);
        while (node && node.nodeType !== 1) node = node.parentElement || node.parentNode;
        // An `<svg>` is one box in the layout: the shape under the point
        // is found from its geometry (web_svg_geometry.js).
        if (node && node.localName === 'svg') node = svgShapeAt(node, Number(x), Number(y));
        return node && node.nodeType === 1 ? node : null;
    };
    Document.prototype.elementsFromPoint = function (x, y) {
        var el = pointHit(x, y, 'elementsFromPoint');
        if (el == null) return [];
        var node = wrap(el);
        while (node && node.nodeType !== 1) node = node.parentElement || node.parentNode;
        var out = [];
        for (; node && node.nodeType === 1; node = node.parentElement) out.push(node);
        return out;
    };
    // Named access on the Window object (web_named_access.js): the element
    // the id or name picks out, an HTMLCollection when several do, else
    // undefined. Looked up each time, so ids added or removed are seen.
    HOOKS.windowNamed = function (name) {
        var d = g.document;
        if (!d || typeof name !== 'string' || name === '') return undefined;
        var ids = collect(d, 'windowNamed', name);
        if (!ids) return undefined;
        if (ids === 'frame') return HOOKS.windowNamed.FRAME;
        var c = list(HTMLCollection.prototype, ids, true);
        return c.length === 0 ? undefined : c.length === 1 ? c[0] : c;
    };
    // Answered for a name only an iframe/frame carries (unsupported).
    Object.defineProperty(HOOKS.windowNamed, 'FRAME', { value: Object.freeze({}) });
    Document.prototype.getElementById = function (id) {
        var s = slotOf(this);
        if (this !== g.document) return findById(this, id);
        return s.gen === gen ? wrap(N.byId(s.gen, String(id))) : null;
    };
    // A DOMParser document answers these from its own tree.
    function childNamed(n, name) {
        for (var c = n && n.firstChild; c; c = c.nextSibling) {
            if (c.nodeType === 1 && (!name || c.localName === name)) return c;
        }
        return null;
    }
    ['documentElement', 'head', 'body'].forEach(function (k) {
        getter(Document.prototype, k, function () {
            var s = slotOf(this);
            if (this !== g.document) {
                var root = childNamed(this);
                return k === 'documentElement' ? root : childNamed(root, k);
            }
            return s.gen === gen ? wrap(N.root(s.gen, k)) : null;
        });
    });
    // `document.title` (HTML §3.1.3): the document's first HTML <title>
    // in tree order (an SVG <title> inside the page is not one). Read, it
    // is that element's own text with ASCII whitespace stripped and
    // collapsed; set, it replaces the element's children, making a <title>
    // at the end of the head when the document has none.
    // Chrome 148 goes one step past the standard: set with no <title> and
    // no <head> to hold one, the value is still read back until a <title>
    // appears. `titleless` keeps that value.
    var titleless = new WeakMap();
    function titleElement(doc) {
        var all = doc.querySelectorAll('title');
        for (var i = 0; i < all.length; i++) {
            if (all[i].namespaceURI === 'http://www.w3.org/1999/xhtml') return all[i];
        }
        return null;
    }
    function collapsed(text) {
        return text.replace(/[\t\n\f\r ]+/g, ' ').replace(/^ | $/g, '');
    }
    accessor(Document.prototype, 'title', function () {
        var t = titleElement(this);
        if (!t) return collapsed(titleless.get(this) || '');
        titleless.delete(this);
        var text = '';
        for (var c = t.firstChild; c; c = c.nextSibling) {
            if (c.nodeType === 3) text += c.data;
        }
        return collapsed(text);
    }, function (value) {
        value = String(value);
        var t = titleElement(this);
        if (!t) {
            var head = this.head;
            if (!head) { titleless.set(this, value); return; }
            t = this.createElement('title');
            head.appendChild(t);
        }
        titleless.delete(this);
        t.textContent = value;
    });

    // `document.currentScript` (HTML §3.1.1): the classic <script> element
    // being run, else null. Pages lean on it constantly: inline scripts
    // that end in `document.currentScript.remove()`, and webpack's
    // `publicPath` detection (`document.currentScript.src`). With it
    // missing, both threw "cannot convert null or undefined to object" and
    // the rest of the script never ran. The engine names the element
    // through `__rk.setCurrentScript(id)` before each script and clears it
    // after; the hook is not enumerable.
    var currentScript = null;
    getter(Document.prototype, 'currentScript', function () {
        var s = slotOf(this); return s.gen === gen ? currentScript : null;
    });
    __rk.setCurrentScript = function (id) { currentScript = typeof id === 'number' ? wrap(id) : null; };
    // The engine reports a script's outcome to its element: `load` or
    // `error`, which do not bubble (HTML "execute the script element").
    __rk.fireOn = function (id, type) {
        var target = typeof id === 'number' ? wrap(id) : null;
        if (target) dispatchTo(target, new Event(type));
    };
    // The engine reports that an `<img>`'s image failed to load (a 404, a
    // failed connection, bytes that do not decode, its budget spent): the
    // element is marked with the `src`/`srcset` that failed, which is what
    // `img.complete` reads (web_reflect.js), and hears `error`.
    var failedImages = new WeakMap();
    __rk.imageFailed = function (id) {
        var target = typeof id === 'number' ? wrap(id) : null;
        if (!target) return;
        loadedImages.delete(target);
        failedImages.set(target, [target.getAttribute('src'), target.getAttribute('srcset')]);
        var ev = make('Event', 'error');
        trust(ev);
        dispatchTo(target, ev);
        settleDecodes(target, false);
    };
    // The engine reports that an `<img>`'s image is in (E54): the element
    // is marked with the `src`/`srcset` that loaded, the image's own size
    // and the URL it came from, which `complete`, `naturalWidth`,
    // `naturalHeight` and `currentSrc` read (web_reflect.js), and then
    // hears `load`: trusted, at the element only. The mark and the event
    // are one step, so a handler never runs for an image that reads as
    // still loading.
    var loadedImages = new WeakMap();
    // MEDIA-AVF M1.2: each media element's state as the engine last pushed it, read
    // by the HTMLMediaElement getters. `__rk.mediaEvent(id, type, state)` sets it (when
    // `state` is given, as JSON) and then fires `type` (when given): trusted, at the
    // element only, so a handler reads the state as of its own event.
    // M1.4: what a playback call changed at once (`over`), the volume, muted and rate
    // script set, and the play() promises waiting (HTML §4.8.11.8): resolved when
    // `playing` fires, rejected when `pause` or a new load's `emptied` (AbortError) or a
    // source failure (NotSupportedError) does.
    var MEDIA_INITIAL = { rs: 0, ns: 0, duration: null, src: '', error: null, w: 0, h: 0, buffered: [], seekable: [], paused: true, seeking: false, ended: false, t: 0, seq: 0 };
    var mediaStates = new WeakMap();
    var mediaLocal = new WeakMap();
    function mediaLocalOf(el) {
        var l = mediaLocal.get(el);
        if (!l) {
            l = { seq: 0, over: null, volume: 1, muted: null, rate: 1, defaultRate: 1, pending: [] };
            mediaLocal.set(el, l);
        }
        return l;
    }
    __rk.mediaEvent = function (id, type, state) {
        var target = typeof id === 'number' ? wrap(id) : null;
        if (!target) return;
        if (state) {
            var st = JSON.parse(state);
            // JSON has no Infinity: an MSE stream of unknown length sends it as a string.
            if (st.duration === 'Infinity') st.duration = Infinity;
            mediaStates.set(target, st);
            var l = mediaLocal.get(target);
            if (l && l.over && st.seq >= l.seq) l.over = null;
        }
        if (!type) return;
        // A new load (HTML §4.8.11.5): playbackRate is back to defaultPlaybackRate (the
        // engine fires `ratechange` when that changed it).
        var reset = mediaLocal.get(target);
        if (type === 'emptied' && reset) reset.rate = reset.defaultRate;
        var ev = make('Event', type);
        trust(ev);
        dispatchTo(target, ev);
        var local = mediaLocal.get(target);
        if (!local || !local.pending.length) return;
        if (type === 'emptied') {
            local.pending.splice(0).forEach(function (x) {
                x[1](new g.DOMException('The play() request was interrupted by a new load request.', 'AbortError'));
            });
        } else if (type === 'playing') {
            local.pending.splice(0).forEach(function (x) { x[0](); });
        } else if (type === 'pause') {
            local.pending.splice(0).forEach(function (x) {
                x[1](new g.DOMException('The play() request was interrupted by a call to pause().', 'AbortError'));
            });
        } else if (type === 'error' && mediaStates.get(target).error === 4) {
            local.pending.splice(0).forEach(function (x) {
                x[1](new g.DOMException('The element has no supported sources.', 'NotSupportedError'));
            });
        }
    };
    // MEDIA-AVF M1 step 5: the engine asks for a `controls` media element's controls
    // (web_media_controls.js builds them).
    __rk.mediaControls = function (id) {
        var target = typeof id === 'number' ? wrap(id) : null;
        if (target && __rk.buildMediaControls) __rk.buildMediaControls(target);
    };
    __rk.imageLoaded = function (id, width, height, url) {
        var target = typeof id === 'number' ? wrap(id) : null;
        if (!target) return;
        failedImages.delete(target);
        // No URL: a `data:` image, which is its own `src`.
        loadedImages.set(target, [target.getAttribute('src'), target.getAttribute('srcset'), width, height, url || target.getAttribute('src') || '']);
        var ev = make('Event', 'load');
        trust(ev);
        dispatchTo(target, ev);
        settleDecodes(target, true);
    };
    // `decode()` promises waiting on an `<img>` (web_reflect.js): each with
    // the `src`/`srcset` it waits for. They settle with the image's event,
    // and resolve when the engine gives up on it (E54 R1: a slow image the
    // engine stopped loading hears nothing, and a decode waiting on it
    // would wait for good). A `src` change rejects them, as in Chrome.
    var pendingDecodes = new WeakMap();
    var gaveUpImages = new WeakMap();
    function decodeError() {
        var E = g.DOMException;
        return E ? new E('The source image cannot be decoded.', 'EncodingError') : new Error('The source image cannot be decoded.');
    }
    function sameSource(img, mark) {
        return !!mark && mark[0] === img.getAttribute('src') && mark[1] === img.getAttribute('srcset');
    }
    function settleDecodes(img, ok) {
        var list = pendingDecodes.get(img);
        if (!list) return;
        pendingDecodes.delete(img);
        list.forEach(function (p) { if (ok) p[2](); else p[3](decodeError()); });
    }
    __rk.decodeWait = function (img, resolve, reject) {
        if (sameSource(img, gaveUpImages.get(img))) return resolve();
        var list = pendingDecodes.get(img) || [];
        list.push([img.getAttribute('src'), img.getAttribute('srcset'), resolve, reject]);
        pendingDecodes.set(img, list);
    };
    __rk.imageGaveUp = function (id) {
        var target = typeof id === 'number' ? wrap(id) : null;
        if (!target) return;
        gaveUpImages.set(target, [target.getAttribute('src'), target.getAttribute('srcset')]);
        settleDecodes(target, true);
    };
    __rk.imageWritten = function (img) {
        // A failure is not held against the restarted load, nor is a
        // give-up; a successful image stays readable while the same
        // `src` reloads (its mark is checked against `src`).
        failedImages.delete(img);
        gaveUpImages.delete(img);
        var list = pendingDecodes.get(img);
        if (!list) return;
        var keep = list.filter(function (p) { return sameSource(img, p); });
        list.filter(function (p) { return !sameSource(img, p); }).forEach(function (p) { p[3](decodeError()); });
        if (keep.length) pendingDecodes.set(img, keep); else pendingDecodes.delete(img);
    };
    // The mark of the image an `<img>` shows now: null while its current
    // `src`/`srcset` has not loaded.
    __rk.imageLoadedFor = function (img) {
        var mark = loadedImages.get(img);
        if (!mark || mark[0] !== img.getAttribute('src') || mark[1] !== img.getAttribute('srcset')) return null;
        return mark;
    };
    __rk.imageFailedFor = function (img) { return failedImages.get(img) || null; };
    // The engine's CSS transitions report their phases (css-transitions-2
    // §4): a trusted TransitionEvent that bubbles; `transitionend` can be
    // cancelled, the others not. An element taken out of the document
    // still hears its `transitioncancel`.
    __rk.fireTransition = function (id, type, init) {
        var target = typeof id === 'number' ? wrap(id) : null;
        if (!target) return;
        init = bare(init);
        init.bubbles = true;
        init.cancelable = type === 'transitionend';
        var ev = make('TransitionEvent', type, init);
        trust(ev);
        dispatchTo(target, ev);
    };
    // Likewise the engine's `@keyframes` animations (css-animations-1 §5):
    // a trusted AnimationEvent that bubbles and cannot be cancelled.
    __rk.fireAnimation = function (id, type, init) {
        var target = typeof id === 'number' ? wrap(id) : null;
        if (!target) return;
        init = bare(init);
        init.bubbles = true;
        init.cancelable = false;
        var ev = make('AnimationEvent', type, init);
        trust(ev);
        dispatchTo(target, ev);
    };
    // The engine delivers the user's mouse input: a trusted event that
    // bubbles and can be cancelled (UI Events §3.4), except the enter and
    // leave events, which do neither and go to one element each.
    // `pointer*` and `click` are PointerEvents of the mouse (Pointer
    // Events §4, §12); `mousedown`, `mouseup` and `click` carry the click
    // count. Returns false when a listener called preventDefault().
    __rk.fireMouse = function (id, type, init) {
        var target = typeof id === 'number' ? wrap(id) : null;
        if (!target) return true;
        init = bare(init);
        // The pointer is on a shape of an `<svg>`, which the layout
        // sees as one box: the event's target is the shape.
        if (target.localName === 'svg' && typeof init.clientX === 'number') {
            target = svgShapeAt(target, init.clientX, init.clientY);
        }
        // `auxclick` and `contextmenu` are PointerEvents too (Chromium 143).
        var pointer = type === 'click' || type === 'auxclick' || type === 'contextmenu' ||
            type.indexOf('pointer') === 0;
        var edge = /(enter|leave)$/.test(type);
        var press = type === 'mousedown' || type === 'mouseup' || type === 'click' || type === 'auxclick';
        init.bubbles = !edge;
        init.cancelable = !edge && type !== 'pointercancel';
        init.composed = !edge;
        init.view = g;
        init.detail = typeof init.detail === 'number' ? init.detail : (press ? 1 : 0);
        init.relatedTarget = typeof init.related === 'number' ? wrap(init.related) : null;
        if (pointer) {
            init.pointerId = 1;
            init.pointerType = 'mouse';
            init.isPrimary = true;
            init.pressure = init.buttons ? 0.5 : 0;
        }
        var ev = make(pointer && __rk.hasCtor('PointerEvent') ? 'PointerEvent' : 'MouseEvent', type, init);
        // Where the point is in the document and in the target's box.
        var at = bare({
            pageX: init.clientX + (g.scrollX || 0), pageY: init.clientY + (g.scrollY || 0),
            offsetX: init.offsetX, offsetY: init.offsetY,
            movementX: init.movementX, movementY: init.movementY
        });
        // A move or a boundary event has no button of its own: `which`
        // is the primary button while it is held.
        if (!press && !pointer) at.which = init.buttons & 1;
        extra(ev, at);
        trust(ev);
        return dispatchTo(target, ev);
    };

    // Whether a wheel at this element can be cancelled: something on its
    // way up to the window listens for `wheel` and is not passive (an
    // `onwheel` handler never is). Chrome for Testing 148 asks the same
    // before it scrolls: with only passive listeners it scrolls first and
    // tells them afterwards.
    // On the host object, like the key dispatch: not the page's to call.
    // The path is walked with the dispatch's own parent links and plain
    // loops: nothing a page can replace (an array method, a parentNode
    // getter) runs here.
    function blocks(list) {
        if (!list) return false;
        for (var i = 0; i < list.length; i++) if (!list[i].removed && !list[i].passive) return true;
        return false;
    }
    __rk.wheelBlocks = function (id) {
            var n = typeof id === 'number' ? wrap(id) : null, probe = { type: 'wheel' };
            // The legacy type is looked for only when something could hear
            // it: each handler lookup reads the node's attributes.
            var legacy = mousewheelListeners > 0 || mousewheelHandler || N.wheelAttribute();
            while (n) {
                var all = LISTENERS.get(n);
                if (all && (blocks(all.wheel) || (legacy && blocks(all.mousewheel)))) return true;
                if (typeof handlerOf(n, 'wheel') === 'function' || (legacy && typeof handlerOf(n, 'mousewheel') === 'function')) return true;
                n = eventParent(n, probe);
            }
            return false;
    };
    // The engine delivers the user's wheel (UI Events §5.5): a trusted
    // WheelEvent that bubbles, in pixels, with the legacy deltas Chrome
    // reports (120 a notch, a notch per 100px and at least one). Before
    // the scroll when it can be cancelled (`wheelBlocks`), and then it
    // returns false when a listener called preventDefault(): the engine
    // leaves the scroll alone. After the scroll, and not cancelable, when
    // only passive listeners hear it.
    __rk.fireWheel = function (id, init, cancelable) {
            var target = typeof id === 'number' ? wrap(id) : null;
            if (!target || !__rk.hasCtor('WheelEvent')) return true;
            init = bare(init);
            if (target.localName === 'svg') target = svgShapeAt(target, init.clientX, init.clientY);
            init.bubbles = true;
            init.cancelable = cancelable !== false;
            init.composed = true;
            init.view = g;
            init.deltaZ = 0;
            init.deltaMode = 0;
            var notches = function (d) { return d === 0 ? 0 : -120 * (d < 0 ? -1 : 1) * mathMax(1, mathRound(mathAbs(d) / 100)); };
            init.wheelDeltaX = notches(init.deltaX);
            init.wheelDeltaY = notches(init.deltaY);
            var ev = make('WheelEvent', 'wheel', init);
            // A target with no `wheel` listener or handler hears the legacy
            // `mousewheel` instead (Chrome for Testing 148; the user's
            // wheel only). Kept in a private map, read by `invoke`.
            if (mousewheelListeners > 0 || mousewheelHandler || N.wheelAttribute()) mapSet(LEGACY_TYPE, ev, 'mousewheel');
            var at = bare({
                pageX: init.clientX + (g.scrollX || 0), pageY: init.clientY + (g.scrollY || 0),
                offsetX: init.offsetX, offsetY: init.offsetY
            });
            extra(ev, at);
            trust(ev);
            return dispatchTo(target, ev);
    };

    // The engine's drag-and-drop processing model (HTML §6.11.5) delivers
    // a trusted DragEvent with the drag's DataTransfer (web_dnd.js): every
    // drag event bubbles; dragleave and dragend cannot be cancelled. `op`
    // is the current drag operation. Returns 'notCancelled:operation',
    // the operation being what the dataTransfer's effects allow after the
    // listeners ran.
    __rk.fireDrag = function (id, type, init, op) {
        var store = __rk.dragStore;
        var target = typeof id === 'number' ? wrap(id) : null;
        if (!store || !target) return '1:none';
        init = bare(init);
        if (type === 'dragstart') store.begin(target);
        var dt = store.prepare(type, op);
        var cancelable = type !== 'dragleave' && type !== 'dragend';
        init.bubbles = true;
        init.cancelable = cancelable;
        init.composed = true;
        init.view = g;
        init.detail = 0;
        init.relatedTarget = typeof init.related === 'number' ? wrap(init.related) : null;
        init.dataTransfer = dt;
        var ev = make(__rk.hasCtor('DragEvent') ? 'DragEvent' : 'MouseEvent', type, init);

        var at = bare({
            pageX: init.clientX + (g.scrollX || 0), pageY: init.clientY + (g.scrollY || 0),
            offsetX: init.offsetX, offsetY: init.offsetY, movementX: 0, movementY: 0, dataTransfer: dt
        });
        extra(ev, at);
        trust(ev);
        var notCancelled = dispatchTo(target, ev);
        // A cancelled dragstart ends the drag before it began.
        var settled = store.settle(type === 'dragstart' && !notCancelled ? 'dragend' : type);
        return (notCancelled ? '1:' : '0:') + settled;
    };

    // The engine delivers the user's key press or release to the focused
    // element: a trusted KeyboardEvent that bubbles and can be cancelled
    // (UI Events §3.7). With nothing focused in the engine (`id` null) it
    // goes to the page's active element: what script focused, else the
    // body. Returns false when a listener called preventDefault().
    // On the host object, not the document: a page can neither call it
    // (the event is trusted) nor replace it. The key arrives as an
    // argument, never in script source (`DomBindings::fire_key_event`).
    __rk.fireKey = function (id, type, init) {
            // The focused element itself, inside a shadow tree too (not
            // `document.activeElement`, its host there).
            var target = typeof id === 'number' ? wrap(id) : (__rk.focusedElement() || g.document.activeElement);
            if (!target) return true;
            init = bare(init);
            init.bubbles = true;
            init.cancelable = true;
            init.composed = true;
            init.view = g;
            // The legacy codes (UI Events §7.3; Chrome for Testing 148):
            // `keydown` and `keyup` carry the key's virtual-key code and no
            // charCode; `keypress` carries the character in both.
            if (type === 'keypress') {
                init.keyCode = init.charCode = init.key === 'Enter' ? 13 : (init.key.codePointAt(0) || 0);
            } else {
                init.keyCode = virtualKey(init.key);
                init.charCode = 0;
            }
            var ev = make('KeyboardEvent', type, init);
            trust(ev);
            return dispatchTo(target, ev);
    };
    // A key's Windows virtual-key code, which is what `keyCode` is on every
    // platform, for a US layout: a letter is its capital, a shifted digit or
    // mark is the key it is on.
    var VK_NAMED = { Backspace: 8, Tab: 9, Enter: 13, Shift: 16, Control: 17, Alt: 18, Pause: 19, CapsLock: 20,
        Escape: 27, PageUp: 33, PageDown: 34, End: 35, Home: 36, ArrowLeft: 37, ArrowUp: 38, ArrowRight: 39,
        ArrowDown: 40, Insert: 45, Delete: 46, Meta: 91, ContextMenu: 93, NumLock: 144, ScrollLock: 145 };
    var VK_MARKS = { ' ': 32, ')': 48, '!': 49, '@': 50, '#': 51, '$': 52, '%': 53, '^': 54, '&': 55, '*': 56, '(': 57,
        ';': 186, ':': 186, '=': 187, '+': 187, ',': 188, '<': 188, '-': 189, '_': 189, '.': 190, '>': 190,
        '/': 191, '?': 191, '`': 192, '~': 192, '[': 219, '{': 219, '\\': 220, '|': 220, ']': 221, '}': 221,
        "'": 222, '"': 222 };
    function virtualKey(key) {
        if (hasOwn(VK_NAMED, key)) return VK_NAMED[key];
        if (hasOwn(VK_MARKS, key)) return VK_MARKS[key];
        if (/^[a-z]$/.test(key)) return key.charCodeAt(0) - 32;
        if (/^[A-Z0-9]$/.test(key)) return key.charCodeAt(0);
        var f = /^F([1-9]|1[0-9]|2[0-4])$/.exec(key);
        return f ? 111 + Number(f[1]) : 0;
    }
    // The text a key is about to insert in an editable element: a trusted
    // `textInput` TextEvent after the keypress, before the insertion and its
    // `input` (Chrome for Testing 148). Returns false when cancelled.
    // On the host object, as `fireKey` is.
    __rk.fireTextInput = function (id, data) {
            var target = typeof id === 'number' ? wrap(id) : null;
            if (!target || typeof __rk.newTextEvent !== 'function') return true;
            var ev = make('TextEvent', 'textInput', { bubbles: true, cancelable: true, composed: true, view: g, data: data });
            trust(ev);
            return dispatchTo(target, ev);
    };
    // What the user typed changed the control's value: `input`, which
    // bubbles and cannot be cancelled (Input Events §5.1). `data` is the
    // inserted text, null for a deletion.
    // These three are the engine's alone: on the host object (`__rk`),
    // which page script cannot reach, not on `document`.
    __rk.fireInput = function (id, data) {
            var target = typeof id === 'number' ? wrap(id) : null;
            if (!target) return;
            // The user edited it: `change` when it loses the focus
            // (node_apis.js).
            __rk.markEdited(target);
            var ev = make('InputEvent', 'input', {
                bubbles: true, composed: true, view: g, data: data,
                inputType: data === null ? 'deleteContentBackward' : 'insertText'
            });
            trust(ev);
            dispatchTo(target, ev);
    };
    // The user picked an option of a select in its drop-down or with a
    // key (web_forms.js's pick: selectedness, `input`, `change`). Returns
    // whether the selection changed.
    var pickOption = null;
    __rk.pickOption = function (id, index) {
        var target = typeof id === 'number' ? wrap(id) : null;
        return !!(target && pickOption && pickOption(target, index));
    };
    // Enter in a field (web_forms.js's implicit submission).
    var implicitSubmit = null;
    __rk.implicitSubmit = function (id) {
        var target = typeof id === 'number' ? wrap(id) : null;
        if (target && implicitSubmit) implicitSubmit(target);
    };

