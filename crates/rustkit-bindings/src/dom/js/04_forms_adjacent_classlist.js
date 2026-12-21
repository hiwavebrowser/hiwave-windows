    // Form controls (HTML §4.10). A text control's value lives host-side
    // (its dirty value, which the engine's edit state mirrors for paint);
    // the other input value modes read and write the `value` attribute.
    function controlValue(el, v) {
        var s = slotOf(el);
        var r = s.gen === gen ? (v === undefined ? N.value(s.gen, s.id) : N.value(s.gen, s.id, v)) : null;
        return r === null ? '' : r;
    }
    function inputMode(el) {
        var t = el.type;
        if (t === 'checkbox' || t === 'radio') return 'default/on';
        return /^(hidden|submit|image|reset|button)$/.test(t) ? 'default' : 'value';
    }
    var INPUT_TYPES = /^(hidden|text|search|tel|url|email|password|date|month|week|time|datetime-local|number|range|color|checkbox|radio|file|submit|image|reset|button)$/;
    accessor(HTMLInputElement.prototype, 'type', function () {
        var t = (this.getAttribute('type') || '').toLowerCase();
        return INPUT_TYPES.test(t) ? t : 'text';
    }, function (v) { this.setAttribute('type', v); });
    accessor(HTMLInputElement.prototype, 'value', function () {
        var m = inputMode(this);
        if (m === 'value') return controlValue(this);
        var a = this.getAttribute('value');
        return a === null ? (m === 'default/on' ? 'on' : '') : a;
    }, function (v) {
        v = v === null ? '' : String(v);
        if (inputMode(this) !== 'value') return this.setAttribute('value', v);
        setValueMovingCaret(this, v);
    });
    accessor(HTMLTextAreaElement.prototype, 'value', function () { return controlValue(this); },
        function (v) { setValueMovingCaret(this, v === null ? '' : String(v)); });
    // Setting a different value moves both ends of the selection to its
    // end; the same value leaves the selection alone (HTML §4.10.5.4).
    function setValueMovingCaret(el, v) {
        if (controlValue(el) === v) return;
        var n = controlValue(el, v).length;
        selectionOf(el).start = selectionOf(el).end = n;
    }
    // Script's view of the selection (HTML §4.10.5.2.10).
    // Once a control has an edit state (it was focused, typed in, or
    // script set its selection), the engine's state is the selection
    // (`engineSelection`, from dom/editing.js; CH2.E12); this copy stands
    // in before that.
    var selections = new WeakMap();
    var engineSelection = null;
    function selectionOf(el) {
        var s = selections.get(el);
        if (!s) { s = { start: 0, end: 0, dir: 'none' }; selections.set(el, s); }
        var e = engineSelection ? engineSelection(el) : null;
        if (e) { s.start = e.start; s.end = e.end; s.dir = e.dir; return s; }
        var n = controlValue(el).length;
        s.start = Math.min(s.start, n); s.end = Math.min(s.end, n);
        return s;
    }
    function setSelection(el, start, end, dir) {
        var s = selectionOf(el), n = el.value.length;
        s.end = Math.min(end >>> 0, n);
        s.start = Math.min(start >>> 0, s.end);
        s.dir = dir === 'forward' || dir === 'backward' ? dir : 'none';
        var e = engineSelection ? engineSelection(el, s.start, s.end, s.dir) : null;
        if (e) { s.start = e.start; s.end = e.end; s.dir = e.dir; }
    }
    // Validity (HTML §4.10.20.3) for the constraints this rung models.
    var customValidity = new WeakMap();
    function validityOf(el) {
        var v = el.value, min = el.minLength, max = el.maxLength, pat = el.getAttribute('pattern');
        var patternMismatch = false;
        if (pat !== null && v !== '') {
            try { patternMismatch = !new RegExp('^(?:' + pat + ')$').test(v); } catch (e) {}
        }
        var r = {
            valueMissing: el.required && v === '',
            tooShort: min > 0 && v !== '' && v.length < min,
            tooLong: max >= 0 && v.length > max,
            patternMismatch: patternMismatch,
            typeMismatch: false, stepMismatch: false, rangeUnderflow: false,
            rangeOverflow: false, badInput: false,
            customError: !!customValidity.get(el)
        };
        r.valid = !Object.keys(r).some(function (k) { return r[k]; });
        return r;
    }
    [HTMLInputElement, HTMLTextAreaElement].forEach(function (C) {
        var P = C.prototype;
        getter(P, 'selectionStart', function () { return selectionOf(this).start; });
        getter(P, 'selectionEnd', function () { return selectionOf(this).end; });
        getter(P, 'selectionDirection', function () { return selectionOf(this).dir; });
        P.setSelectionRange = function (start, end, dir) { setSelection(this, start, end, dir); };
        P.select = function () { setSelection(this, 0, this.value.length); };
        getter(P, 'validity', function () { return validityOf(this); });
        getter(P, 'willValidate', function () { return !this.disabled && !this.readOnly; });
        getter(P, 'validationMessage', function () { return customValidity.get(this) || ''; });
        P.setCustomValidity = function (msg) { customValidity.set(this, String(msg)); };
        P.checkValidity = function () {
            if (!this.willValidate || validityOf(this).valid) return true;
            this.dispatchEvent(new Event('invalid', { cancelable: true }));
            return false;
        };
        P.reportValidity = P.checkValidity;
        [['maxLength', 'maxlength'], ['minLength', 'minlength']].forEach(function (p) {
            accessor(P, p[0], function () {
                var n = parseInt(this.getAttribute(p[1]), 10);
                return n >= 0 ? n : -1;
            }, function (v) { this.setAttribute(p[1], String(v)); });
        });
    });
    // HTML §4.10.5.3.2: how many characters wide the field is; 20 unless
    // the attribute is a number above zero.
    // The attribute is read by the rules for parsing non-negative integers
    // (leading whitespace, an optional "+", then digits up to the first
    // other character) and is 20 unless that gives 1 to 2147483647; layout
    // reads it the same way (engine `input_size_attribute`). Setting the
    // property converts to unsigned long: 0 throws, and a value above
    // 2147483647 writes 20 (Chrome for Testing 148).
    accessor(HTMLInputElement.prototype, 'size', function () {
        var m = /^[\t\n\f\r ]*\+?([0-9]+)/.exec(this.getAttribute('size') || '');
        var n = m ? Number(m[1]) : 0;
        return n >= 1 && n <= 2147483647 ? n : 20;
    }, function (v) {
        v = v >>> 0;
        if (v === 0) {
            throw new g.DOMException("Failed to set the 'size' property on 'HTMLInputElement': The value provided is 0, which is an invalid size.", 'IndexSizeError');
        }
        this.setAttribute('size', String(v > 2147483647 ? 20 : v));
    });
    [['rows', 2], ['cols', 20]].forEach(function (p) {
        accessor(HTMLTextAreaElement.prototype, p[0], function () {
            var n = parseInt(this.getAttribute(p[0]), 10);
            return n > 0 ? n : p[1];
        }, function (v) { this.setAttribute(p[0], String(v)); });
    });
    getter(HTMLTextAreaElement.prototype, 'textLength', function () { return this.value.length; });
    getter(HTMLTextAreaElement.prototype, 'type', function () { return 'textarea'; });
    accessor(HTMLTextAreaElement.prototype, 'defaultValue', function () { return this.textContent; },
        function (v) { this.textContent = v; });
    accessor(HTMLInputElement.prototype, 'defaultValue', function () {
        return this.getAttribute('value') || '';
    }, function (v) { this.setAttribute('value', v); });
    [HTMLInputElement, HTMLTextAreaElement].forEach(function (C) {
        ['name', 'placeholder'].forEach(function (k) {
            accessor(C.prototype, k, function () { return this.getAttribute(k) || ''; },
                function (v) { this.setAttribute(k, v); });
        });
        [['disabled', 'disabled'], ['readOnly', 'readonly'], ['required', 'required']].forEach(function (p) {
            accessor(C.prototype, p[0], function () { return this.hasAttribute(p[1]); },
                function (v) { this.toggleAttribute(p[1], !!v); });
        });
        getter(C.prototype, 'form', function () {
            // The form owner (HTML §4.10.17.3): a `form` attribute names it by id
            // (no form when that is not a form), else the nearest form ancestor.
            var id = this.getAttribute('form');
            if (id === null) return this.closest('form');
            var f = this.isConnected ? this.ownerDocument.getElementById(id) : null;
            return f && f.localName === 'form' ? f : null;
        });
    });
    // HTML §4.10.21 form reset, for the controls this rung models: each text
    // control drops its dirty value and shows its default again.
    function controls(form, tags) {
        return Array.prototype.filter.call(form.getElementsByTagName('*'), function (el) {
            return tags.test(el.localName);
        });
    }
    // The form's reset (HTML: "reset" a form): the cancelable `reset`
    // event, then the text controls. Whether it went ahead. The engine's
    // own resets (a reset button) call this, not the form's `reset`
    // property, which a control named `reset` shadows and a page can
    // replace.
    function resetForm(form) {
        // Trusted, also when script called reset() (Chrome 148).
        var e = make('Event', 'reset', { bubbles: true, cancelable: true });
        trust(e);
        if (!dispatchTo(form, e)) return false;
        controls(form, /^(input|textarea)$/).forEach(function (el) {
            var s = slotOf(el);
            if (s.gen === gen && (el.localName === 'textarea' || inputMode(el) === 'value')) {
                N.value(s.gen, s.id, null);
            }
        });
        return true;
    }
    HTMLFormElement.prototype.reset = function reset() { resetForm(this); };
    // Navigation from script is not wired; submission stays engine-side.
    HTMLFormElement.prototype.submit = function () {};
    // `action` is web_reflect.js's: the attribute resolved against the
    // document's base URL.
    [['name', 'name'], ['target', 'target']].forEach(function (p) {
        accessor(HTMLFormElement.prototype, p[0], function () { return this.getAttribute(p[1]) || ''; },
            function (v) { this.setAttribute(p[1], v); });
    });
    getter(HTMLFormElement.prototype, 'method', function () {
        return (this.getAttribute('method') || '').toLowerCase() === 'post' ? 'post' : 'get';
    });
    // A static snapshot, like the other collections here.
    getter(HTMLFormElement.prototype, 'elements', function () {
        var els = controls(this, /^(input|textarea|select|button)$/);
        var out = Object.create(HTMLCollection.prototype);
        els.forEach(function (el, i) { out[i] = el; });
        Object.defineProperty(out, 'length', { value: els.length });
        return out;
    });
    // focus()/blur() and document.activeElement are in node_apis.js.

    Element.prototype.getAttribute = function (name) {
        var s = this != null ? this[SLOT] : undefined;
        if (!s) throw new TypeError('Illegal invocation');
        return N.attr(s.gen, s.id, typeof name === 'string' ? name : String(name));
    };
    Element.prototype.hasAttribute = function (name) {
        var s = this != null ? this[SLOT] : undefined;
        if (!s) throw new TypeError('Illegal invocation');
        return N.attr(s.gen, s.id, typeof name === 'string' ? name : String(name)) !== null;
    };
    // A write to an `<img>`'s `src` or `srcset` starts its load over
    // (E54): the marks script reads `complete` and `decode()` from are
    // updated at once, not on the next event.
    function imageWritten(el, name) {
        var n = String(name);
        if (n.length !== 3 && n.length !== 6) return;
        n = n.toLowerCase();
        if ((n === 'src' || n === 'srcset') && el.tagName === 'IMG' && __rk.imageWritten) {
            __rk.imageWritten(el);
        }
    }
    Element.prototype.setAttribute = function (name, value) {
        if (arguments.length < 2) {
            throw new TypeError("Failed to execute 'setAttribute' on 'Element': 2 arguments required.");
        }
        var n = String(name), c0 = n[0];
        // A name that begins with o, s or a (either case) may be one the steps after a write act on
        // (`on<type>`, `async`, `src`, `srcset`): those take the full write. Any other name is a plain write.
        if (c0 === 'o' || c0 === 's' || c0 === 'a' || c0 === 'O' || c0 === 'S' || c0 === 'A') {
            setData(this, 'setAttr', n, String(value), 'setAttribute');
            imageWritten(this, n);
        } else {
            putAttr(this, 'setAttr', n, String(value), 'setAttribute');
        }
    };
    Element.prototype.removeAttribute = function (name) {
        var n = String(name), c0 = n[0];
        if (c0 === 'o' || c0 === 's' || c0 === 'a' || c0 === 'O' || c0 === 'S' || c0 === 'A') {
            setData(this, 'removeAttr', n, null, 'removeAttribute');
            imageWritten(this, n);
        } else {
            putAttr(this, 'removeAttr', n, null, 'removeAttribute');
        }
    };
    Element.prototype.toggleAttribute = function (name, force) {
        var has = this.hasAttribute(name);
        var want = force === undefined ? !has : !!force;
        if (want && !has) this.setAttribute(name, '');
        if (!want && has) this.removeAttribute(name);
        return want;
    };
    Element.prototype.getAttributeNames = function () {
        var names = info(this, 'attrNames');
        return names ? names.split(' ') : [];
    };
    Element.prototype.hasAttributes = function () { return this.getAttributeNames().length > 0; };

    // DOM "insert adjacent" (insertAdjacentElement/Text) and HTML §8.5
    // insertAdjacentHTML. Answers the parent and the node to insert before.
    function adjacentSpot(el, where, method) {
        var w = String(where).toLowerCase();
        if (w === 'beforebegin') return [el.parentNode, el];
        if (w === 'afterbegin') return [el, el.firstChild];
        if (w === 'beforeend') return [el, null];
        if (w === 'afterend') return [el.parentNode, el.nextSibling];
        throw new DOMException("Failed to execute '" + method + "' on 'Element': The value provided ('" +
            where + "') is not one of 'beforeBegin', 'afterBegin', 'beforeEnd', or 'afterEnd'.",
            'SyntaxError');
    }
    Element.prototype.insertAdjacentElement = function (where, element) {
        if (!(element instanceof Element)) {
            throw new TypeError("Failed to execute 'insertAdjacentElement' on 'Element': " +
                "parameter 2 is not of type 'Element'.");
        }
        var spot = adjacentSpot(this, where, 'insertAdjacentElement');
        if (!spot[0]) return null;
        return spot[0].insertBefore(element, spot[1]);
    };
    Element.prototype.insertAdjacentText = function (where, data) {
        var t = g.document.createTextNode(String(data));
        var spot = adjacentSpot(this, where, 'insertAdjacentText');
        if (spot[0]) spot[0].insertBefore(t, spot[1]);
    };
    Element.prototype.insertAdjacentHTML = function (where, html) {
        var spot = adjacentSpot(this, where, 'insertAdjacentHTML');
        if (!spot[0] || spot[0].nodeType === 9) {
            throw new DOMException("Failed to execute 'insertAdjacentHTML' on 'Element': " +
                "The element has no parent.", 'NoModificationAllowedError');
        }
        // The fragment parses in the context of the element it lands in
        // (<html> parses as <body>), through a detached holder of that name.
        var ctx = spot[0].localName === 'html' ? 'body' : spot[0].localName;
        var holder = spot[0].namespaceURI === 'http://www.w3.org/2000/svg'
            ? document.createElementNS(spot[0].namespaceURI, ctx)
            : create('element', ctx, 'insertAdjacentHTML');
        // The holder is the target's document's, so the markup parses with
        // that document's scripting flag (Chrome for Testing 148).
        ownedBy(holder, spot[0].nodeType === 9 ? spot[0] : spot[0].ownerDocument);
        holder.innerHTML = String(html);
        Array.prototype.slice.call(holder.childNodes).forEach(function (n) {
            spot[0].insertBefore(n, spot[1]);
        });
    };

    // classList: a DOMTokenList over the class attribute, one per element.
    //
    // Every built-in used here is taken at install time (a page's own
    // `String.prototype.split`, `Array.prototype.indexOf`, `Element.prototype.
    // setAttribute` or `Reflect.get` cannot change what the list does), and the
    // class attribute is read and written through the engine's natives, not
    // through the element's JS methods. The token set is kept with the attribute
    // text it was made from: the same text is not parsed twice, and a token array
    // is never changed after it is stored (a change makes a new one), so one a
    // forEach or iterator holds stays a snapshot.
    var DOMTokenList = iface('DOMTokenList');
    var tlState = new WeakMap();
    var tlStr = String, tlSlice = uncurry(String.prototype.slice), tlCode = uncurry(String.prototype.charCodeAt);
    var tlTest = uncurry(RegExp.prototype.test), tlJoin = uncurry(Array.prototype.join), tlGet = Reflect.get;
    var tlCall = uncurry(Function.prototype.call), tlValues = uncurry(Array.prototype.values);
    var TL_SPACE = /[\t\n\f\r ]/, TL_INDEX = /^(0|[1-9][0-9]*)$/;
    function tlOf(list) {
        var st = mapGet(tlState, list);
        if (!st) throw new TypeError('Illegal invocation');
        return st;
    }
    function tlSpace(c) { return c === 32 || c === 9 || c === 10 || c === 12 || c === 13; }
    function tlIndexOf(ts, t) {
        for (var i = 0; i < ts.length; i++) if (ts[i] === t) return i;
        return -1;
    }
    function tlWithout(ts, at) {
        var out = [];
        for (var i = 0; i < ts.length; i++) if (i !== at) out[out.length] = ts[i];
        return out;
    }
    function tlWith(ts, t) {
        var out = [];
        for (var i = 0; i < ts.length; i++) out[i] = ts[i];
        out[out.length] = t;
        return out;
    }
    // The ordered set of tokens in `v`, and whether `v` already is the serialized
    // set (one space between tokens, none at the ends, no repeats).
    function tlParse(st, v) {
        var out = [], n = v.length, i = 0, clean = true;
        while (i < n) {
            if (tlSpace(tlCode(v, i))) {
                if (i === 0 || i === n - 1 || tlCode(v, i) !== 32 || tlSpace(tlCode(v, i + 1))) clean = false;
                i++;
                continue;
            }
            var j = i + 1;
            while (j < n && !tlSpace(tlCode(v, j))) j++;
            var t = tlSlice(v, i, j);
            if (tlIndexOf(out, t) < 0) out[out.length] = t; else clean = false;
            i = j;
        }
        st.ts = out;
        st.clean = clean;
        return out;
    }
    // The tokens now; `st.raw` is the class attribute's text (null: no attribute).
    function tokens(st) {
        var s = st.el[SLOT], v = N.attr(s.gen, s.id, 'class');
        if (st.ts !== null && v === st.raw) return st.ts;
        st.raw = v;
        return tlParse(st, v === null ? '' : v);
    }
    function checkToken(t, method) {
        if (typeof t !== 'string') t = tlStr(t);
        if (t === '') throw new DOMException("Failed to execute '" + method + "' on 'DOMTokenList': The token provided must not be empty.", 'SyntaxError');
        if (tlTest(TL_SPACE, t)) throw new DOMException("Failed to execute '" + method + "' on 'DOMTokenList': The token provided contains HTML space characters.", 'InvalidCharacterError');
        return t;
    }
    // The update steps: the class attribute becomes the serialized set. `text`
    // is that serialization when the caller has it already.
    // setData for the one attribute name `class`, without the steps that only act on another
    // name: `attributeChanged` (on<type> attributes), `HOOKS.scripts.changed` (`async`, `src`)
    // and `HOOKS.frames.changed` (`src`). It keeps the custom-element reaction (`HOOKS.attrs`). Same write, same mutation record, same errors.
    function putClass(el, text) {
        var s = el[SLOT];
        var m = (domVersion++, HOOKS.mutation) && HOOKS.mutation.data(el, 'setAttr', 'class');
        var ar = HOOKS.attrs && HOOKS.watched.class === true && HOOKS.attrs(el, 'setAttr', 'class', true);
        var r = N.write(gen, 'setAttr', s.gen === gen ? s.id : -1, 'class', text);
        if (typeof r === 'string') throw new DOMException("Failed to execute 'setAttribute'.", r);
        if (m) m();
        if (ar) ar();
    }
    function store(st, ts, text) {
        if (text === undefined) text = tlJoin(ts, ' ');
        putClass(st.el, text);
        st.raw = text; st.ts = ts; st.clean = true;
    }
    getter(DOMTokenList.prototype, 'length', function () { return tokens(tlOf(this)).length; });
    accessor(DOMTokenList.prototype, 'value', function () {
            var st = tlOf(this), s = slotOf(st.el), v = N.attr(s.gen, s.id, 'class');
            return v === null ? '' : v;
        },
        function (v) { putClass(tlOf(this).el, tlStr(v)); });
    DOMTokenList.prototype.toString = function () { return this.value; };
    DOMTokenList.prototype.item = function (i) { var ts = tokens(tlOf(this)); i = i >>> 0; return i < ts.length ? ts[i] : null; };
    DOMTokenList.prototype.contains = function (t) { return tlIndexOf(tokens(tlOf(this)), tlStr(t)) >= 0; };
    DOMTokenList.prototype.add = function () {
        var st = tlOf(this), n = arguments.length, args = [];
        for (var k = 0; k < n; k++) args[k] = checkToken(arguments[k], 'add');
        var ts = tokens(st), raw = st.raw, clean = st.clean, grown = false;
        for (var m = 0; m < n; m++) {
            if (tlIndexOf(ts, args[m]) < 0) { ts = tlWith(ts, args[m]); grown = true; }
        }
        // A token already there still rewrites the attribute (DOM's update steps
        // run, so the text is normalized and an observer gets a record).
        if (n === 1 && grown && clean) store(st, ts, raw === null || raw === '' ? args[0] : raw + ' ' + args[0]);
        else if (!grown && clean && raw !== null) store(st, ts, raw);
        else store(st, ts);
    };
    DOMTokenList.prototype.remove = function () {
        var st = tlOf(this), n = arguments.length, args = [];
        for (var k = 0; k < n; k++) args[k] = checkToken(arguments[k], 'remove');
        var ts = tokens(st), kept = ts;
        for (var m = 0; m < n; m++) {
            var at = tlIndexOf(kept, args[m]);
            if (at >= 0) kept = tlWithout(kept, at);
        }
        // DOM's update steps skip writing a class attribute that isn't there.
        if (st.raw === null) return;
        if (kept === ts && st.clean) store(st, ts, st.raw);
        else store(st, kept);
    };
    DOMTokenList.prototype.toggle = function (t, force) {
        t = checkToken(t, 'toggle');
        var st = tlOf(this), ts = tokens(st), i = tlIndexOf(ts, t);
        if (i >= 0 && force !== true) { store(st, tlWithout(ts, i)); return false; }
        if (i < 0 && force !== false) {
            store(st, tlWith(ts, t), st.clean && (st.raw === null || st.raw === '') ? t : st.clean ? st.raw + ' ' + t : undefined);
            return true;
        }
        return i >= 0;
    };
    DOMTokenList.prototype.replace = function (a, b) {
        a = checkToken(a, 'replace'); b = checkToken(b, 'replace');
        var st = tlOf(this), ts = tokens(st), i = tlIndexOf(ts, a);
        if (i < 0) return false;
        // The new token takes the place of whichever of the two came first; the other goes (DOM replace).
        var j = tlIndexOf(ts, b), out = [], first = j >= 0 && j < i ? j : i;
        for (var k = 0; k < ts.length; k++) {
            if (k === first) out[out.length] = b; else if (k !== i && k !== j) out[out.length] = ts[k];
        }
        store(st, out);
        return true;
    };
    // The callback gets (token, index, the list), as Chrome's does, never the kept array,
    // and the set is read again at each step (a callback that removes a class changes what
    // follows, Chrome 148).
    DOMTokenList.prototype.forEach = function (cb, self) {
        var st = tlOf(this), ts = tokens(st);
        if (typeof cb !== 'function') throw new TypeError("Failed to execute 'forEach' on 'DOMTokenList': parameter 1 is not of type 'Function'.");
        for (var i = 0; i < ts.length; i++) {
            tlCall(cb, self, ts[i], i, this);
            ts = tokens(st);
        }
    };
    // The iterator walks the cached token array itself. Safe only while that array is never
    // mutated after it is stored: every update builds a new array (tlWith/tlWithout/tlParse).
    DOMTokenList.prototype[Symbol.iterator] = function () { return tlValues(tokens(tlOf(this))); };
    var classLists = new WeakMap();
    getter(Element.prototype, 'classList', function () {
        slotOf(this);
        var l = mapGet(classLists, this);
        if (!l) {
            var st = { el: this, raw: null, ts: null, clean: true };
            // The indexed getter (`classList[0]`) answers like item(). A property
            // name that does not start with a digit cannot be an index.
            l = new Proxy(Object.create(DOMTokenList.prototype), {
                get: function (t, p, r) {
                    if (typeof p === 'string') {
                        var c = tlCode(p, 0);
                        if (c >= 48 && c <= 57 && tlTest(TL_INDEX, p)) return tokens(st)[+p];
                    }
                    return tlGet(t, p, r);
                }
            });
            mapSet(tlState, l, st);
            mapSet(classLists, this, l);
        }
        return l;
    });

    // Layout geometry (CSSOM View). The engine publishes where each element's
    // box is after a layout (`set_geometry_source`, built on the first read);
    // a read answers from the last
    // layout, so it can be stale between a script's own DOM writes and the
    // next layout. An element with no box (display:none, not rendered, or
    // measured before any layout) reads as all zeros, and has no offsetParent.
    function finite(v) { v = Number(v); return isFinite(v) ? v : 0; }
    function geom(el, why) {
        var raw = info(el, why ? 'geom:' + why : 'geom');
        if (!raw) return null;
        var p = raw.split(' ');
        var n = [];
        for (var i = 0; i < p.length; i++) n.push(finite(p[i]));
        return { x: n[0], y: n[1], w: n[2], h: n[3], bl: n[4], bt: n[5], cw: n[6], ch: n[7], sw: n[8], sh: n[9], pos: n[10], lx: n[11], ly: n[12], rw: n[13], rh: n[14] };
    }
    // What web_scroll.js scrolls an element with; it takes this and deletes
    // it. read: null when the element cannot scroll now.
    g.__rustkit_element_scroll = {
        read: function (el) {
            var raw = info(el, 'scroll');
            if (!raw) return null;
            var p = raw.split(' ');
            return { x: finite(p[0]), y: finite(p[1]) };
        },
        write: function (el, x, y) { var s = slotOf(el); N.scrollElement(s.gen, s.id, x, y); },
        chain: function (el) {
            var raw = info(el, 'scrollChain');
            if (!raw) return null;
            var p = raw.split(' ');
            return { window: p[0] === 'w', scrollers: p.slice(1).map(function (id) { return wrap(+id); }) };
        },
        byId: function (id) { return wrap(id); }
    };
