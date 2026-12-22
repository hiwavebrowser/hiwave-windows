// Custom Elements (HTML §4.13): customElements.define / get / getName /
// whenDefined / upgrade, a constructible HTMLElement, and the lifecycle
// reactions connectedCallback, disconnectedCallback and
// attributeChangedCallback.
//
// Pure JS over the DOM bindings: it wraps the tree-mutation and attribute
// methods of the node wrappers and does nothing (one length check) until
// a page defines its first element. Stated limits: autonomous custom
// elements only (`define(name, ctor, { extends })` throws NotSupportedError,
// as in Safari); adoptedCallback never fires (one document). `:defined` follows the names
// defined here: each define tells the DOM (`__rkShadowInternals`, 'define'),
// and the style engine reads that set.
// Shadow DOM is not here (see the shadow root work).
(function (g) {
    if (g.customElements) return;
    var document = g.document;
    if (!document || !g.HTMLElement) return;

    var OldHTMLElement = g.HTMLElement;
    var names = [];                 // defined names, in definition order
    // No prototype on either table: a name is page text (`constructor`, `__proto__`).
    var byName = Object.create(null);  // name -> definition
    var byCtor = typeof Map === 'function' ? new Map() : null;
    var pending = Object.create(null); // name -> [resolve] for whenDefined
    var state = typeof WeakMap === 'function' ? new WeakMap() : new Map();
    var stack = [];                 // upgrade/construct in progress
    var anyFormAssociated = false;  // some definition is form-associated
    var selector = '';              // joined defined names, for subtree scans
    // The natives already wrapped: kept here, not as a property of the function.
    var WRAPPED = new WeakSet();
    var shadowHost = g.__rkShadowInternals || null;  // tells the DOM a name is defined

    function domError(message, name) {
        return typeof g.DOMException === 'function' ? new g.DOMException(message, name) : (function () { var e = new Error(message); e.name = name; return e; })();
    }
    function report(e) {
        try { __rk.reportError(e); } catch (_) {}
    }
    function call(fn, thisArg, args) {
        try { fn.apply(thisArg, args); } catch (e) { report(e); }
    }

    // PotentialCustomElementName: a lowercase letter, a hyphen somewhere
    // after it, no uppercase, and not one of the reserved names.
    var RESERVED = ['annotation-xml', 'color-profile', 'font-face', 'font-face-src', 'font-face-uri',
                    'font-face-format', 'font-face-name', 'missing-glyph'];
    function validName(name) {
        return /^[a-z][-._0-9a-z·À-ÖØ-öø-ͽͿ-῿‌‍‿⁀⁰-↏Ⰰ-⿯、-퟿豈-﷏ﷰ-�]*-[-._0-9a-z·À-ÖØ-öø-ͽͿ-῿‌‍‿⁀⁰-↏Ⰰ-⿯、-퟿豈-﷏ﷰ-�]*$/.test(name) &&
            RESERVED.indexOf(name) < 0;
    }

    function stateOf(el) { return state.get(el); }

    // ---- reactions
    function connectedNow(el) { return !!el.isConnected; }
    function enqueueConnected(el, st) {
        if (st.connected || !connectedNow(el)) return;
        st.connected = true;
        if (st.def.connected) call(st.def.connected, el, []);
    }
    function enqueueDisconnected(el, st) {
        if (!st.connected || connectedNow(el)) return;
        st.connected = false;
        if (st.def.disconnected) call(st.def.disconnected, el, []);
    }

    // Upgrade: run the definition's constructor on an element that already
    // exists (HTML "upgrade an element").
    function upgrade(el, def) {
        var existing = stateOf(el);
        if (existing && (existing.def === def || existing.failed)) return;
        var record = { element: el, constructed: false };
        var st = { def: def, connected: false, failed: false };
        Object.setPrototypeOf(el, def.ctor.prototype);
        state.set(el, st);
        stack.push(record);
        var result, threw = false;
        try {
            result = new def.ctor();
        } catch (e) {
            threw = true;
            report(e);
        } finally {
            stack.pop();
        }
        if (threw || result !== el) {
            if (!threw) report(domError('The custom element constructor did not produce the element being upgraded.', 'InvalidStateError'));
            st.failed = true;
            return;
        }
        // Attributes present at upgrade time are "changed" from null.
        var observed = def.observedSet;
        if (def.observed.length && def.attributeChanged && typeof el.getAttributeNames === 'function') {
            el.getAttributeNames().forEach(function (n) {
                if (observed[n] === true) call(def.attributeChanged, el, [n, null, el.getAttribute(n)]);
            });
        }
        enqueueConnected(el, st);
    }

    // Everything in `root` (and root itself) whose name is defined.
    function candidates(root) {
        if (!selector || !root) return [];
        var out = [];
        try {
            if (root.nodeType === 1 && root.matches(selector)) out.push(root);
            if (typeof root.querySelectorAll === 'function') {
                var found = root.querySelectorAll(selector);
                for (var i = 0; i < found.length; i++) out.push(found[i]);
            }
        } catch (e) { report(e); }
        return out;
    }
    function definitionOf(el) {
        if (el.nodeType !== 1) return null;
        return byName[String(el.localName).toLowerCase()] || null;
    }
    // After an insertion: upgrade what can be, and connect what is now connected.
    function reconcile(root) {
        candidates(root).forEach(function (el) {
            var def = definitionOf(el);
            if (!def) return;
            var st = stateOf(el);
            if (!st) { upgrade(el, def); st = stateOf(el); }
            else if (!st.failed) enqueueConnected(el, st);
            if (st && !st.failed && st.def.formAssociated) syncOwner(el);
        });
    }
    // Before a removal: the connected custom elements that may leave the document.
    function connectedCustom(root) {
        return candidates(root).filter(function (el) {
            var st = stateOf(el);
            return st && !st.failed && st.connected;
        });
    }
    function afterRemoval(list) {
        list.forEach(function (el) {
            var st = stateOf(el);
            if (!st) return;
            enqueueDisconnected(el, st);
            if (!st.failed && st.def.formAssociated) syncOwner(el);
        });
    }

    // ---- the constructible HTMLElement
    function HTMLElement() {
        var target = new.target;
        if (!target) throw new TypeError("Failed to construct 'HTMLElement': Please use the 'new' operator, this DOM object constructor cannot be called as a function.");
        var def = byCtor ? byCtor.get(target) : null;
        if (!def) throw new TypeError('Illegal constructor');
        var top = stack[stack.length - 1];
        if (top && !top.constructed) {
            // Under an upgrade: `super()` hands back the element being upgraded.
            top.constructed = true;
            return top.element;
        }
        // `new MyElement()`: a fresh element with the defined name.
        var el = HOOKS.createPlain(document, def.name);
        Object.setPrototypeOf(el, target.prototype);
        state.set(el, { def: def, connected: false, failed: false });
        return el;
    }
    HTMLElement.prototype = OldHTMLElement.prototype;
    Object.defineProperty(HTMLElement.prototype, 'constructor', { value: HTMLElement, writable: true, configurable: true });
    Object.defineProperty(HTMLElement, 'name', { value: 'HTMLElement' });
    Object.setPrototypeOf(HTMLElement, Object.getPrototypeOf(OldHTMLElement));
    Object.defineProperty(g, 'HTMLElement', { value: HTMLElement, writable: true, configurable: true, enumerable: false });

    // document.createElement builds a defined element synchronously.
    function createdElement(el) {
        var def = definitionOf(el);
        if (def) {
            try {
                var made = new def.ctor();
                return made;
            } catch (e) {
                report(e);
                return el; // an element that failed to construct stays a plain one
            }
        }
        return el;
    };

    // The connected elements named `name`, in shadow-including tree order
    // (HTML §4.13.4 define, step "upgrade candidates"): a host's shadow
    // tree, closed ones too, comes before the host's children.
    function upgradeCandidates(name) {
        // One host call walks the document and every shadow tree (DEFINE-UPGRADE-SCAN): the walk this
        // replaced made three host calls per element for every define on a page with a shadow root.
        if (shadowHost) return shadowHost.nodes('named', document, name);
        return Array.prototype.slice.call(document.getElementsByTagName(name));
    }

    // ---- the registry
    function CustomElementRegistry() { throw new TypeError('Illegal constructor'); }
    CustomElementRegistry.prototype.define = function (name, ctor, options) {
        name = String(name);
        if (typeof ctor !== 'function') throw new TypeError("Failed to execute 'define' on 'CustomElementRegistry': The callback provided as parameter 2 is not a constructor.");
        if (!validName(name)) throw domError("Failed to execute 'define' on 'CustomElementRegistry': \"" + name + '" is not a valid custom element name', 'SyntaxError');
        if (byName[name]) throw domError("Failed to execute 'define' on 'CustomElementRegistry': the name \"" + name + '" has already been used with this registry', 'NotSupportedError');
        if (byCtor && byCtor.has(ctor)) throw domError("Failed to execute 'define' on 'CustomElementRegistry': this constructor has already been used with this registry", 'NotSupportedError');
        if (options && options.extends !== undefined && options.extends !== null) {
            __rk.unsupported('CustomElementRegistry', 'define(extends)');
            throw domError("Failed to execute 'define' on 'CustomElementRegistry': customized built-in elements are not supported", 'NotSupportedError');
        }
        var proto = ctor.prototype;
        if (proto === null || (typeof proto !== 'object' && typeof proto !== 'function')) {
            throw new TypeError("Failed to execute 'define' on 'CustomElementRegistry': The constructor's 'prototype' is not an object.");
        }
        function callback(key) {
            var fn = proto[key];
            if (fn !== undefined && fn !== null && typeof fn !== 'function') {
                throw new TypeError("Failed to execute 'define' on 'CustomElementRegistry': The '" + key + "' property is not callable.");
            }
            return fn || null;
        }
        var def = {
            name: name, ctor: ctor,
            connected: callback('connectedCallback'), disconnected: callback('disconnectedCallback'),
            attributeChanged: callback('attributeChangedCallback'), observed: [],
            observedSet: Object.create(null)
        };
        // `static disabledFeatures` (define, step 13): 'internals' makes attachInternals() throw. 'shadow' is read but not
        // acted on (attachShadow lives in web_shadow.js).
        def.disableInternals = false;
        var disabled = ctor.disabledFeatures;
        if (disabled !== undefined && disabled !== null) {
            Array.from(disabled).forEach(function (f) { if (String(f) === 'internals') def.disableInternals = true; });
        }
        // Form-associated custom elements (HTML §4.13.4 define, steps 14-15): the flag and the four form callbacks
        // are read once, here.
        def.formAssociated = !!ctor.formAssociated;
        if (def.formAssociated) {
            def.formAssociatedCb = callback('formAssociatedCallback');
            def.formDisabledCb = callback('formDisabledCallback');
            callback('formResetCallback'); callback('formStateRestoreCallback');
            anyFormAssociated = true;
            wrapFormData();
            if (def.formDisabledCb) watched.disabled = true;
        }
        if (def.attributeChanged) {
            var list = ctor.observedAttributes;
            if (list !== undefined && list !== null) def.observed = Array.from(list).map(String);
            // The names as a set, and the names any definition watches: the attribute write path asks these
            // two questions on every write, so they are property reads on null-prototype objects.
            for (var oi = 0; oi < def.observed.length; oi++) def.observedSet[def.observed[oi]] = watched[def.observed[oi]] = true;
        }
        byName[name] = def;
        if (byCtor) byCtor.set(ctor, def);
        names.push(name);
        if (HOOKS && !HOOKS.attrs) {
            HOOKS.watched = watched;
            HOOKS.attrs = attrHook;
            HOOKS.createdElement = createdElement;
            HOOKS.appending = appending;
        }
        selector = names.join(',');
        if (shadowHost) shadowHost.call('define', document, name);
        // Every connected element of that name that already exists upgrades,
        // shadow trees included.
        upgradeCandidates(name).forEach(function (el) {
            upgrade(el, def);
            if (def.formAssociated) syncOwner(el);
        });
        if (pending[name]) {
            pending[name].forEach(function (resolve) { resolve(ctor); });
            delete pending[name];
        }
    };
    CustomElementRegistry.prototype.get = function (name) {
        var def = byName[String(name)];
        return def ? def.ctor : undefined;
    };
    CustomElementRegistry.prototype.getName = function (ctor) {
        var def = byCtor ? byCtor.get(ctor) : null;
        return def ? def.name : null;
    };
    CustomElementRegistry.prototype.whenDefined = function (name) {
        name = String(name);
        if (!validName(name)) {
            return Promise.reject(domError("Failed to execute 'whenDefined' on 'CustomElementRegistry': \"" + name + '" is not a valid custom element name', 'SyntaxError'));
        }
        if (byName[name]) return Promise.resolve(byName[name].ctor);
        return new Promise(function (resolve) { (pending[name] || (pending[name] = [])).push(resolve); });
    };
    CustomElementRegistry.prototype.upgrade = function (root) {
        reconcile(root);
    };
    Object.defineProperty(CustomElementRegistry.prototype, Symbol.toStringTag, { value: 'CustomElementRegistry', configurable: true });
    var registry = Object.create(CustomElementRegistry.prototype);
    Object.defineProperty(g, 'CustomElementRegistry', { value: CustomElementRegistry, writable: true, configurable: true, enumerable: false });
    Object.defineProperty(g, 'customElements', { value: registry, writable: true, configurable: true, enumerable: true });

    // ---- wrapping the tree and attribute mutators
    function protoWith(name) {
        return [g.Node, g.Element, g.Document, g.DocumentFragment, g.CharacterData].filter(function (C) {
            return C && C.prototype && Object.prototype.hasOwnProperty.call(C.prototype, name);
        }).map(function (C) { return C.prototype; });
    }
    function nodesIn(args) {
        var out = [];
        Array.prototype.forEach.call(args, function (a) {
            if (a && typeof a === 'object' && a.nodeType) {
                if (a.nodeType === 11) Array.prototype.forEach.call(a.childNodes, function (c) { out.push(c); });
                else out.push(a);
            }
        });
        return out;
    }
    // Keep appendChild and createElement on the original methods. Calls
    // saved before the first define also pick up these hooks afterwards.
    function appending(node) {
        var inserted = nodesIn([node]), moving = [];
        inserted.forEach(function (n) { moving = moving.concat(connectedCustom(n)); });
        return function () { finishInsertion(moving, inserted); };
    }
    function finishInsertion(moving, inserted) {
        moving.forEach(function (el) {
            var st = stateOf(el);
            if (!st || !st.connected) return;
            st.connected = false;
            if (st.def.disconnected) call(st.def.disconnected, el, []);
        });
        inserted.forEach(reconcile);
    }
    // Insertions: reconcile what was inserted. `which` names the argument
    // positions that are nodes (all, or the first).
    function wrapInsert(name, firstOnly) {
        protoWith(name).forEach(function (proto) {
            var native = proto[name];
            if (typeof native !== 'function' || WRAPPED.has(native)) return;
            var wrapped = function () {
                if (!names.length) return native.apply(this, arguments);
                var inserted = nodesIn(firstOnly ? [arguments[0]] : arguments);
                // A node that is already connected and is inserted again is a
                // move: disconnected, then connected at its new place.
                var moving = [];
                inserted.forEach(function (n) { moving = moving.concat(connectedCustom(n)); });
                // A replacement also removes: collect what leaves first.
                var leaving = [];
                if (name === 'replaceChild' && arguments[1]) leaving = connectedCustom(arguments[1]);
                if (name === 'replaceWith') leaving = connectedCustom(this);
                if (name === 'replaceChildren') { var self = this; leaving = connectedCustom(this).filter(function (el) { return el !== self; }); }
                var result = native.apply(this, arguments);
                afterRemoval(leaving);
                finishInsertion(moving, inserted);
                return result;
            };
            WRAPPED.add(wrapped);
            Object.defineProperty(proto, name, { value: wrapped, writable: true, configurable: true, enumerable: Object.prototype.propertyIsEnumerable.call(proto, name) });
        });
    }
    ['insertBefore', 'replaceChild'].forEach(function (n) { wrapInsert(n, true); });
    ['append', 'prepend', 'before', 'after', 'replaceWith', 'replaceChildren'].forEach(function (n) { wrapInsert(n, false); });

    function wrapRemove(name, victim) {
        protoWith(name).forEach(function (proto) {
            var native = proto[name];
            if (typeof native !== 'function' || WRAPPED.has(native)) return;
            var wrapped = function () {
                if (!names.length) return native.apply(this, arguments);
                var leaving = connectedCustom(victim(this, arguments));
                var result = native.apply(this, arguments);
                afterRemoval(leaving);
                return result;
            };
            WRAPPED.add(wrapped);
            Object.defineProperty(proto, name, { value: wrapped, writable: true, configurable: true, enumerable: Object.prototype.propertyIsEnumerable.call(proto, name) });
        });
    }
    wrapRemove('removeChild', function (self, args) { return args[0]; });
    wrapRemove('remove', function (self) { return self; });

    // innerHTML / textContent setters replace the children: those leave.
    function wrapSetter(proto, prop, replacesChildren) {
        var d = Object.getOwnPropertyDescriptor(proto, prop);
        if (!d || !d.set || WRAPPED.has(d.set)) return;
        var set = d.set;
        var wrapped = function (v) {
            if (!names.length) return set.call(this, v);
            var leaving = connectedCustom(this).filter(function (el) { return el !== this; }, this);
            var result = set.call(this, v);
            afterRemoval(leaving);
            if (prop === 'innerHTML') reconcile(this);
            return result;
        };
        WRAPPED.add(wrapped);
        Object.defineProperty(proto, prop, { get: d.get, set: wrapped, enumerable: d.enumerable, configurable: true });
    }
    wrapSetter(g.Element.prototype, 'innerHTML');
    wrapSetter(g.Node.prototype, 'textContent');

    protoWith('insertAdjacentHTML').forEach(function (proto) {
        var native = proto.insertAdjacentHTML;
        if (WRAPPED.has(native)) return;
        var wrapped = function (where) {
            var result = native.apply(this, arguments);
            if (names.length) {
                var w = String(where).toLowerCase();
                reconcile(w === 'beforebegin' || w === 'afterend' ? this.parentNode : this);
            }
            return result;
        };
        WRAPPED.add(wrapped);
        Object.defineProperty(proto, 'insertAdjacentHTML', { value: wrapped, writable: true, configurable: true, enumerable: Object.prototype.propertyIsEnumerable.call(proto, 'insertAdjacentHTML') });
    });

    // Attributes: attributeChangedCallback for the observed ones. The DOM's one native
    // attribute write path asks `__rk.domHooks.attrs` before each write and runs the closure
    // it answers after it, so every writer reacts alike: setAttribute, removeAttribute,
    // classList, el.id, el.className. Nothing is installed until the first define.
    var HOOKS = __rk.domHooks;
    var getAttr = Function.prototype.call.bind(g.Element.prototype.getAttribute);
    var lower = Function.prototype.call.bind(String.prototype.toLowerCase);
    // The one name lookup that is not a property read: `state` is a WeakMap, and `WeakMap.prototype.get` is taken
    // here, before any page script runs.
    var stateGet = Function.prototype.call.bind((typeof WeakMap === 'function' ? WeakMap : Map).prototype.get);
    var watched = Object.create(null);  // names some definition observes
    // `lowered`: the caller's name is a literal that is already lower case ('id', 'class').
    function attrHook(el, op, key, lowered) {
        if (lowered !== true) key = lower(key);
        if (watched[key] !== true) return undefined;
        var st = stateGet(state, el);
        if (!st || st.failed) return undefined;
        var observed = !!st.def.attributeChanged && st.def.observedSet[key] === true;
        var disabling = key === 'disabled' && !!st.def.formDisabledCb;
        if (!observed && !disabling) return undefined;
        var old = getAttr(el, key);
        return function () {
            if (op === 'removeAttr' && old === null) return;
            var now = getAttr(el, key);
            if (observed) call(st.def.attributeChanged, el, [key, old, now]);
            if (disabling && (old !== null) !== (now !== null)) call(st.def.formDisabledCb, el, [now !== null]);
        };
    }

    // ---- ElementInternals (HTML §4.13.7): attachInternals(), form association (`static formAssociated`),
    // constraint validation, `states` and the ARIA defaults a custom element holds for itself. Stated limits:
    // a submit that navigates (web_forms.js noteSubmit) does not carry a custom element's value, only `new FormData(form)`
    // does; `disabledFeatures` 'shadow' is read but attachShadow is not refused; a change to `form` or to the named form's
    // id does not run formAssociatedCallback; `:state()` selectors are not matched; `labels` is a plain array of the labelling <label>s; a disabled
    // <fieldset> ancestor does not disable the element; formResetCallback and formStateRestoreCallback never fire.
    var internalsOf = new WeakMap(); // element -> its ElementInternals
    var records = new WeakMap();     // ElementInternals -> record (the brand of every ElementInternals member)
    var validityRecords = new WeakMap(); // ValidityState -> record (its own brand: not an ElementInternals)
    function ElementInternals() { throw new TypeError("Failed to construct 'ElementInternals': Illegal constructor"); }
    function CustomStateSet() { throw new TypeError("Failed to construct 'CustomStateSet': Illegal constructor"); }
    function ValidityStateCtor() { throw new TypeError("Failed to construct 'ValidityState': Illegal constructor"); }
    var NativeValidity = typeof g.ValidityState === 'function' ? g.ValidityState : null;
    var FLAGS = ['valueMissing', 'typeMismatch', 'patternMismatch', 'tooLong', 'tooShort', 'rangeUnderflow',
                 'rangeOverflow', 'stepMismatch', 'badInput', 'customError'];
    var ARIA_STRINGS = ["ariaAtomic", "ariaAutoComplete", "ariaBrailleLabel", "ariaBrailleRoleDescription", "ariaBusy", "ariaChecked", "ariaColCount", "ariaColIndex", "ariaColIndexText", "ariaColSpan", "ariaCurrent", "ariaDescription", "ariaDisabled", "ariaExpanded", "ariaHasPopup", "ariaHidden", "ariaInvalid", "ariaKeyShortcuts", "ariaLabel", "ariaLevel", "ariaLive", "ariaModal", "ariaMultiLine", "ariaMultiSelectable", "ariaOrientation", "ariaPlaceholder", "ariaPosInSet", "ariaPressed", "ariaReadOnly", "ariaRelevant", "ariaRequired", "ariaRoleDescription", "ariaRowCount", "ariaRowIndex", "ariaRowIndexText", "ariaRowSpan", "ariaSelected", "ariaSetSize", "ariaSort", "ariaValueMax", "ariaValueMin", "ariaValueNow", "ariaValueText"];
    var ARIA_ELEMENT = ["ariaActiveDescendantElement"];
    var ARIA_ELEMENTS = ["ariaControlsElements", "ariaDescribedByElements", "ariaDetailsElements", "ariaErrorMessageElements", "ariaFlowToElements", "ariaLabelledByElements"];

    function recordOf(self, iface, member) {
        var r = self !== null && typeof self === 'object' ? records.get(self) : undefined;
        if (!r) throw new TypeError('Illegal invocation');
        return r;
    }
    // Is `node` the component or inside it, crossing shadow roots (a shadow root's parent is its host)?
    function shadowIncludingInclusive(root, node) {
        for (var n = node, hops = 0; n && hops < 100000; n = n.parentNode || n.host, hops++) {
            if (n === root) return true;
        }
        return false;
    }
    function needAssociated(r, read, name) {
        if (r.def.formAssociated) return;
        throw domError((read ? "Failed to read the '" + name + "' property from" : "Failed to execute '" + name + "' on") +
            " 'ElementInternals': The target element is not a form-associated custom element.", 'NotSupportedError');
    }
    function define(proto, name, get, set) {
        Object.defineProperty(proto, name, { get: get, set: set, enumerable: true, configurable: true });
    }
    function method(proto, name, fn) {
        Object.defineProperty(proto, name, { value: fn, writable: true, enumerable: true, configurable: true });
    }
    Object.defineProperty(ElementInternals.prototype, Symbol.toStringTag, { value: 'ElementInternals', configurable: true });
    Object.defineProperty(CustomStateSet.prototype, Symbol.toStringTag, { value: 'CustomStateSet', configurable: true });

    // The form owner (HTML §4.10.18.3): the `form` attribute's id in the element's tree, else the nearest form ancestor.
    function formOwner(el) {
        var attr = el.getAttribute('form');
        if (attr !== null) {
            var root = typeof el.getRootNode === 'function' ? el.getRootNode() : document;
            var f = root && typeof root.getElementById === 'function' ? root.getElementById(attr) : null;
            return f && f.localName === 'form' ? f : null;
        }
        for (var p = el.parentNode; p; p = p.parentNode) if (p.nodeType === 1 && p.localName === 'form') return p;
        return null;
    }
    function isDisabled(el) { return el.hasAttribute('disabled'); }
    function isValid(r) {
        for (var i = 0; i < FLAGS.length; i++) if (r.flags[FLAGS[i]]) return false;
        return true;
    }

    var ValidityProto = (NativeValidity || ValidityStateCtor).prototype;
    if (!NativeValidity) {
        FLAGS.forEach(function (k) {
            define(ValidityProto, k, function () { var r = this !== null && typeof this === 'object' ? validityRecords.get(this) : undefined; if (!r) throw new TypeError('Illegal invocation'); return !!r.flags[k]; });
        });
        define(ValidityProto, 'valid', function () { var r = this !== null && typeof this === 'object' ? validityRecords.get(this) : undefined; if (!r) throw new TypeError('Illegal invocation'); return isValid(r); });
        Object.defineProperty(ValidityProto, Symbol.toStringTag, { value: 'ValidityState', configurable: true });
        Object.defineProperty(g, 'ValidityState', { value: ValidityStateCtor, writable: true, configurable: true, enumerable: false });
    }

    var proto = ElementInternals.prototype;
    define(proto, 'form', function () {
        var r = recordOf(this); needAssociated(r, true, 'form'); return formOwner(r.el);
    });
    define(proto, 'labels', function () {
        var r = recordOf(this); needAssociated(r, true, 'labels');
        var el = r.el, id = el.getAttribute('id'), out = [];
        Array.prototype.forEach.call(document.querySelectorAll('label'), function (l) {
            var forId = l.getAttribute('for');
            if (forId !== null ? forId === id && id !== '' : l.contains(el)) out.push(l);
        });
        return out;
    });
    define(proto, 'willValidate', function () {
        var r = recordOf(this); needAssociated(r, true, 'willValidate'); return !isDisabled(r.el);
    });
    define(proto, 'validity', function () {
        var r = recordOf(this); needAssociated(r, true, 'validity'); return r.validity;
    });
    define(proto, 'validationMessage', function () {
        var r = recordOf(this); needAssociated(r, true, 'validationMessage');
        return !isDisabled(r.el) && !isValid(r) ? r.message : '';
    });
    define(proto, 'shadowRoot', function () {
        var r = recordOf(this);
        return shadowHost ? shadowHost.node('root', r.el) || null : null;
    });
    define(proto, 'states', function () { return recordOf(this).states; });
    method(proto, 'setFormValue', function setFormValue(value) {
        var r = recordOf(this);
        needAssociated(r, false, 'setFormValue');
        if (arguments.length < 1) throw new TypeError("Failed to execute 'setFormValue' on 'ElementInternals': 1 argument required, but only 0 present.");
        if (value !== null && typeof value !== 'string' && !(g.File && value instanceof g.File) && !(g.FormData && value instanceof g.FormData)) value = String(value);
        if (g.FormData && value instanceof g.FormData) {
            var copy = new g.FormData();
            value.forEach(function (v, k) { copy.append(k, v); });
            value = copy;
        }
        r.value = value;
    });
    method(proto, 'setValidity', function setValidity(flags, message, anchor) {
        var r = recordOf(this);
        needAssociated(r, false, 'setValidity');
        if (arguments.length < 1) throw new TypeError("Failed to execute 'setValidity' on 'ElementInternals': 1 argument required, but only 0 present.");
        var next = {}, any = false;
        if (flags !== undefined && flags !== null) {
            if (typeof flags !== 'object' && typeof flags !== 'function') throw new TypeError("Failed to execute 'setValidity' on 'ElementInternals': The provided value is not of type 'ValidityStateFlags'.");
            FLAGS.forEach(function (k) { if (flags[k]) { next[k] = true; any = true; } });
        }
        if (any && (message === undefined || String(message) === '')) throw new TypeError("Failed to execute 'setValidity' on 'ElementInternals': The second argument should not be empty if one or more flags in the first argument are true.");
        if (anchor !== undefined && anchor !== null && !(anchor && anchor.nodeType === 1 && shadowIncludingInclusive(r.el, anchor))) {
            throw domError("Failed to execute 'setValidity' on 'ElementInternals': The Element argument should be a shadow-including inclusive descendant of the target element.", 'NotFoundError');
        }
        r.flags = next;
        r.message = any ? String(message) : '';
    });
    function invalidEvent(r) {
        var ev;
        try { ev = __rk.make('Event', 'invalid', { cancelable: true }); __rk.trust(ev); } catch (_) { return; }
        r.el.dispatchEvent(ev);
    }
    // The body of checkValidity, called by the prototype method and by a form's own check (`customForm`): a
    // form never calls a method a page can replace with an element's internals as `this`.
    function checkRecord(r) {
        if (isDisabled(r.el) || isValid(r)) return true;
        invalidEvent(r);
        return false;
    }
    method(proto, 'checkValidity', function checkValidity() {
        var r = recordOf(this); needAssociated(r, false, 'checkValidity');
        return checkRecord(r);
    });
    method(proto, 'reportValidity', function reportValidity() {
        var r = recordOf(this); needAssociated(r, false, 'reportValidity');
        if (isDisabled(r.el) || isValid(r)) return true;
        invalidEvent(r);
        return false;
    });
    // ARIA defaults: nullable strings, never reflected to the element's own attributes.
    ARIA_STRINGS.concat(['role']).forEach(function (k) {
        define(proto, k, function () { var r = recordOf(this); return r.aria[k] === undefined ? null : r.aria[k]; },
               function (v) { var r = recordOf(this); r.aria[k] = v === null || v === undefined ? null : String(v); });
    });
    ARIA_ELEMENT.forEach(function (k) {
        define(proto, k, function () { var r = recordOf(this); return r.aria[k] === undefined ? null : r.aria[k]; },
               function (v) { var r = recordOf(this); r.aria[k] = v === null || v === undefined ? null : v; });
    });
    ARIA_ELEMENTS.forEach(function (k) {
        define(proto, k, function () { var r = recordOf(this); return r.aria[k] === undefined || r.aria[k] === null ? null : r.aria[k].slice(); },
               function (v) { var r = recordOf(this); r.aria[k] = v === null || v === undefined ? null : Array.prototype.slice.call(v); });
    });

    // states: a set of strings, in insertion order.
    var setOf = new WeakMap();
    function members(self) {
        var s = self !== null && typeof self === 'object' ? setOf.get(self) : undefined;
        if (!s) throw new TypeError('Illegal invocation');
        return s;
    }
    var sp = CustomStateSet.prototype;
    method(sp, 'add', function add(v) { members(this).add(String(v)); return this; });
    method(sp, 'has', function has(v) { return members(this).has(String(v)); });
    method(sp, 'delete', function (v) { return members(this)['delete'](String(v)); });
    method(sp, 'clear', function clear() { members(this).clear(); });
    method(sp, 'forEach', function forEach(cb, thisArg) {
        if (typeof cb !== 'function') throw new TypeError("Failed to execute 'forEach' on 'CustomStateSet': The callback provided as parameter 1 is not a function.");
        var self = this;
        members(this).forEach(function (v) { cb.call(thisArg, v, v, self); });
    });
    method(sp, 'entries', function entries() { return members(this).entries(); });
    method(sp, 'keys', function keys() { return members(this).values(); });
    method(sp, 'values', function values() { return members(this).values(); });
    define(sp, 'size', function () { return members(this).size; });
    Object.defineProperty(sp, Symbol.iterator, { value: sp.values, writable: true, configurable: true });

    Object.defineProperty(g, 'ElementInternals', { value: ElementInternals, writable: true, configurable: true, enumerable: false });
    Object.defineProperty(g, 'CustomStateSet', { value: CustomStateSet, writable: true, configurable: true, enumerable: false });

    method(OldHTMLElement.prototype, 'attachInternals', function attachInternals() {
        var st = this !== null && typeof this === 'object' ? stateGet(state, this) : undefined;
        if (!st || st.failed || !st.def) {
            throw domError("Failed to execute 'attachInternals' on 'HTMLElement': Unable to attach ElementInternals to non-custom elements.", 'NotSupportedError');
        }
        if (st.def.disableInternals) {
            throw domError("Failed to execute 'attachInternals' on 'HTMLElement': ElementInternals is disabled by disabledFeature static field.", 'NotSupportedError');
        }
        if (internalsOf.has(this)) {
            throw domError("Failed to execute 'attachInternals' on 'HTMLElement': ElementInternals for the specified element was already attached.", 'NotSupportedError');
        }
        var made = Object.create(ElementInternals.prototype);
        var validity = Object.create(ValidityProto);
        var states = Object.create(CustomStateSet.prototype);
        var r = { el: this, def: st.def, flags: {}, message: '', value: null, aria: {}, validity: validity, states: states };
        records.set(made, r);
        validityRecords.set(validity, r);
        setOf.set(states, new Set());
        internalsOf.set(this, made);
        return made;
    });

    // A form-associated element's owner changes when it is inserted or removed: formAssociatedCallback(form | null).
    function syncOwner(el) {
        var st = stateOf(el);
        if (!st || st.failed || !st.def.formAssociated) return;
        var owner = formOwner(el);
        if ((st.owner || null) === owner) return;
        st.owner = owner;
        if (st.def.formAssociatedCb) call(st.def.formAssociatedCb, el, [owner]);
    }
    // What a form's own code (web_forms.js constraint validation, web_blob.js FormData) asks of its form-associated
    // custom elements.
    function associatedWith(form) {
        if (!anyFormAssociated || !selector) return [];
        var out = [];
        Array.prototype.forEach.call(document.querySelectorAll(selector), function (el) {
            var st = stateOf(el);
            if (st && !st.failed && st.def.formAssociated && formOwner(el) === form) out.push(el);
        });
        return out;
    }
    var customForm = __rk.customForm = {
        checkValidity: function (form) {
            var ok = true;
            associatedWith(form).forEach(function (el) {
                var i = internalsOf.get(el), r = i && records.get(i);
                if (r && !checkRecord(r)) ok = false;
            });
            return ok;
        },
        entries: function (form) {
            var out = [];
            associatedWith(form).forEach(function (el) {
                var i = internalsOf.get(el), r = i && records.get(i), name = el.getAttribute('name');
                if (!r || r.value === null || isDisabled(el)) return;
                var mine = [];
                if (g.FormData && r.value instanceof g.FormData) r.value.forEach(function (v, k) { mine.push([k, v]); });
                else if (name) mine.push([name, r.value]);
                if (mine.length) out.push({ el: el, entries: mine });
            });
            return out;
        }
    };
    // The form's own controls' entries come from web_blob.js (`__rk.formEntries`, with the submitter's); the
    // custom elements' groups are merged into them in tree order.
    function merged(form, custom, submitter) {
        var groups = __rk.formEntries(form, submitter).concat(custom);
        groups.sort(function (a, b) { return a.el === b.el ? 0 : (a.el.compareDocumentPosition(b.el) & 4) ? -1 : 1; });
        var out = [];
        groups.forEach(function (gr) { gr.entries.forEach(function (e) { out.push(e); }); });
        return out;
    }
    // `new FormData(form)` (web_blob.js, installed before this file) takes the form-associated elements' values from
    // the first definition of one on: the constructor is replaced then, by one that builds the same object and
    // appends them (same prototype, so `instanceof` and every method stay).
    function wrapFormData() {
        var Orig = g.FormData;
        if (typeof Orig !== 'function' || WRAPPED.has(Orig)) return;
        var append = Orig.prototype.append;
        var Wrapped = function FormData(form, submitter) {
            if (!new.target) return Orig.apply(this, arguments);
            var fd = Reflect.construct(Orig, arguments, new.target === Wrapped ? Orig : new.target);
            if (form !== undefined && form !== null) {
                var custom = customForm.entries(form);
                if (custom.length) {
                    var del = Orig.prototype['delete'];
                    Array.from(fd).forEach(function (e) { del.call(fd, e[0]); });
                    merged(form, custom, submitter).forEach(function (e) { append.call(fd, e[0], e[1]); });
                }
            }
            return fd;
        };
        Object.defineProperty(Wrapped, 'length', { value: Orig.length, configurable: true });
        Wrapped.prototype = Orig.prototype;
        Object.defineProperty(Orig.prototype, 'constructor', { value: Wrapped, writable: true, configurable: true });
        WRAPPED.add(Wrapped);
        Object.defineProperty(g, 'FormData', { value: Wrapped, writable: true, configurable: true, enumerable: false });
    }
})(typeof globalThis === 'object' ? globalThis : this);
