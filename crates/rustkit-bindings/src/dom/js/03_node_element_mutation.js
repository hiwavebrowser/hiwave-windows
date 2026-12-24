    getter(Node.prototype, 'nodeType', function () { return info(this, 'type'); });
    getter(Node.prototype, 'nodeName', function () { return info(this, 'name'); });
    function accessor(proto, name, get, set) {
        Object.defineProperty(proto, name, { get: get, set: set, configurable: true, enumerable: true });
    }
    // Writes to a node's own data. A string answer is the DOMException to
    // throw; an old-document wrapper names no node (-1) and throws NotFoundError.
    function setData(o, op, a, b, method) {
        var s = slotOf(o);
        var m = (domVersion++, HOOKS.mutation) && HOOKS.mutation.data(o, op, a);
        // Custom-element reaction: `HOOKS.attrs` answers a closure for a watched attribute (`HOOKS.watched`: the names some definition observes).
        var ar = HOOKS.attrs && (op === 'setAttr' || op === 'removeAttr') && HOOKS.attrs(o, op, a);
        // The steps that follow an attribute write act on three kinds of name only: `on<type>` (handlers),
        // `async` and `src` (scripts), `src` (frames), `src` and `srcset` (images). Whether the name begins with
        // o, s or a (either case) is one index read, with no call; every other name skips them.
        var c0 = a[0];
        var acts = !(op === 'setAttr' || op === 'removeAttr') ||
            c0 === 'o' || c0 === 's' || c0 === 'a' || c0 === 'O' || c0 === 'S' || c0 === 'A';
        // Removing an absent attribute runs no attribute-change steps (DOM
        // "remove an attribute by name"), so it must not drop an assigned
        // on<type> handler. N.attr matches the name as the write does.
        var changed = acts && (op === 'setAttr' ||
            (op === 'removeAttr' && s.gen === gen && N.attr(s.gen, s.id, a) !== null));
        var r = N.write(gen, op, s.gen === gen ? s.id : -1, a, b);
        if (typeof r === 'string') {
            throw new DOMException("Failed to execute '" + method + "'.", r);
        }
        if (m) m();
        if (acts) {
            if (changed) attributeChanged(o, a);
            if (HOOKS.scripts) HOOKS.scripts.changed(o, op, a);
            if (HOOKS.frames) HOOKS.frames.changed(o, op, a);
        }
        if (ar) ar();
        return r;
    }
    function create(kind, data, method) {
        var r = N.write(gen, 'create:' + kind, data);
        if (typeof r === 'string') {
            throw new DOMException("Failed to execute '" + method + "' on 'Document'.", r);
        }
        return wrap(r);
    }
    // textContent = null writes the empty string (DOM: [LegacyNullToEmptyString]).
    function text(v) { return v === null ? '' : String(v); }
    accessor(Node.prototype, 'textContent', function () { return info(this, 'text'); },
        // DOM-NODE-TABLE: a write that replaces the node's children (this, innerHTML, innerText)
        // changes its tree, as a tree write does: a tree held weakly goes back to strong first, so
        // the children it detaches are swept as roots of their own (Pollux, #1561 R1). In the
        // setters, not in setData: an attribute or style write must not pay the check.
        function (v) { promote(this); setData(this, 'setText', text(v), null, 'textContent'); });
    getter(Node.prototype, 'parentNode', function () { return related(this, 'parent'); });
    getter(Node.prototype, 'parentElement', function () {
        var p = related(this, 'parent'); return p && p.nodeType === 1 ? p : null;
    });
    getter(Node.prototype, 'firstChild', function () { return related(this, 'first'); });
    getter(Node.prototype, 'lastChild', function () { return related(this, 'last'); });
    getter(Node.prototype, 'nextSibling', function () { return related(this, 'next'); });
    getter(Node.prototype, 'previousSibling', function () { return related(this, 'prev'); });
    getter(Node.prototype, 'childNodes', function () { return cachedKids(this, false).list; });
    // A node in a DOMParser document is owned by it; every other node by
    // the global document.
    getter(Node.prototype, 'ownerDocument', function () {
        var s = slotOf(this);
        if (s.t === 9) return null;
        // A node of another document, in a tree or not (HTML2).
        var owner = info(this, 'owner');
        if (typeof owner === 'number' && owner > 0) {
            if (g.document && g.document[SLOT] && g.document[SLOT].id === owner) return g.document;
            var od = wrap(owner); if (od) return od;
        }
        var n = this;
        while (n.parentNode) n = n.parentNode;
        return n.nodeType === 9 ? n : g.document;
    });
    Node.prototype.hasChildNodes = function () { return this.firstChild !== null; };

    // Tree moves. Each is one host write; a failed validity check throws
    // the DOMException the host names and leaves the tree untouched.
    function nodeArg(o, method) {
        if (o == null || !o[SLOT]) {
            throw new TypeError("Failed to execute '" + method +
                "' on 'Node': parameter 1 is not of type 'Node'.");
        }
        return o[SLOT];
    }
    // `replacing`: `child` is the node this call takes out (replaceChild,
    // and replaceWith while `this` is still in place), so the Document
    // checks do not count it.
    // A wrapper from an older document names no node here: -1 makes the host answer NotFoundError
    // instead of reusing its bare id. One function, not one per write (DOM-BINDING-CALL).
    function here(s) { return s.gen === gen ? s.id : -1; }
    function write(op, parent, node, child, method, replacing) {
        var p = slotOf(parent), n = nodeArg(node, method);
        // DOM-NODE-TABLE: a tree held weakly goes back to strong before it changes.
        if (p.tok) promote(parent);
        if (n.tok) promote(node);
        if (child != null) promote(child);
        var c = child == null ? null : here(nodeArg(child, method));
        var isCharData = n.t === 3 || n.t === 8;
        var m = (domVersion++, HOOKS.mutation) && HOOKS.mutation.tree(op, parent, node, child);
        var inserted = op === 'insert' && HOOKS.freshScripts && HOOKS.scripts.inserting(node, parent);
        // A fragment's frames are read before it empties (web_frames.js `before`).
        var inside = op === 'insert' && n.t === 11 && HOOKS.frames ? HOOKS.frames.before(node) : null;
        var noFrames = N.mutate(gen, op, p.gen === gen ? p.id : -1, n.gen === gen ? n.id : -1, c, !!replacing);
        if (typeof noFrames === 'string') throw new DOMException("Failed to execute '" + method + "' on 'Node'.", noFrames);
        if (m) m();
        if (inserted) inserted();
        // A callback could have added frames since the host's check.
        if (!isCharData && (!noFrames || inserted || m) && HOOKS.frames) HOOKS.frames.tree(op, node, parent, inside, n.t);
        return node;
    }
    Node.prototype.appendChild = function (node) {
        var after = HOOKS.appending && HOOKS.appending(node);
        var result = write('insert', this, node, null, 'appendChild');
        if (after) after();
        return result;
    };
    Node.prototype.insertBefore = function (node, child) {
        if (arguments.length < 2) {
            throw new TypeError("Failed to execute 'insertBefore' on 'Node': 2 arguments required.");
        }
        return write('insert', this, node, child, 'insertBefore');
    };
    Node.prototype.removeChild = function (child) {
        return write('remove', this, child, null, 'removeChild');
    };
    // ChildNode.remove(): a no-op for a node without a parent.
    [Element, CharacterData].forEach(function (C) {
        C.prototype.remove = function () {
            var p = this.parentNode;
            if (p) p.removeChild(this);
        };
    });
    // DOM §4.2.3 replace: validate by inserting `node` first (insertBefore
    // throws before touching the tree), then take `child` out.
    Node.prototype.replaceChild = function (node, child) {
        if (arguments.length < 2) {
            throw new TypeError("Failed to execute 'replaceChild' on 'Node': 2 arguments required.");
        }
        nodeArg(node, 'replaceChild');
        nodeArg(child, 'replaceChild');
        if (node === child) {
            if (child.parentNode !== this) {
                throw new DOMException("Failed to execute 'replaceChild' on 'Node'.", 'NotFoundError');
            }
            return child;
        }
        var self = this;
        return batch(function () {
            write('insert', self, node, child, 'replaceChild', true);
            return write('remove', self, child, null, 'replaceChild');
        });
    };

    // ParentNode.append/prepend and ChildNode.before/after/replaceWith
    // (DOM §4.2.6, §4.2.8) take nodes or strings; a string becomes a Text
    // node. DOM gathers them into a DocumentFragment; there are no
    // fragments yet, so the nodes are detached first and then inserted one
    // by one at the same reference point, which gives the same tree. A
    // failed validity check part-way leaves the earlier nodes inserted.
    function toNodes(args) {
        var nodes = Array.prototype.map.call(args, function (a) {
            return a != null && a[SLOT] ? a : g.document.createTextNode(String(a));
        });
        nodes.forEach(function (n) { var p = n.parentNode; if (p) p.removeChild(n); });
        return nodes;
    }
    function insertAll(parent, nodes, ref, method, replacing) {
        nodes.forEach(function (n) { write('insert', parent, n, ref, method, replacing); });
    }
    // DOM queues one record per call of these; they make several writes,
    // which an observer merges into one while `fn` runs.
    function batch(fn) {
        var m = HOOKS.mutation;
        if (!m) return fn();
        m.batch(1);
        try { return fn(); } finally { m.batch(-1); }
    }
    function viableSibling(node, field, nodes) {
        var s = node[field];
        while (s && nodes.indexOf(s) >= 0) s = s[field];
        return s;
    }
    [Element, DocumentFragment].forEach(function (C) {
        C.prototype.append = function () {
            var self = this, nodes = toNodes(arguments);
            batch(function () { insertAll(self, nodes, null, 'append'); });
        };
        C.prototype.prepend = function () {
            var self = this, nodes = toNodes(arguments);
            batch(function () { insertAll(self, nodes, self.firstChild, 'prepend'); });
        };
        C.prototype.replaceChildren = function () {
            var self = this, nodes = toNodes(arguments);
            batch(function () {
                while (self.firstChild) self.removeChild(self.firstChild);
                insertAll(self, nodes, null, 'replaceChildren');
            });
        };
    });
    [Element, CharacterData].forEach(function (C) {
        C.prototype.before = function () {
            var p = this.parentNode;
            if (!p) return;
            var args = Array.prototype.slice.call(arguments);
            var prev = viableSibling(this, 'previousSibling', args);
            var nodes = toNodes(args);
            batch(function () { insertAll(p, nodes, prev ? prev.nextSibling : p.firstChild, 'before'); });
        };
        C.prototype.after = function () {
            var p = this.parentNode;
            if (!p) return;
            var args = Array.prototype.slice.call(arguments);
            var next = viableSibling(this, 'nextSibling', args);
            var nodes = toNodes(args);
            batch(function () { insertAll(p, nodes, next, 'after'); });
        };
        C.prototype.replaceWith = function () {
            var p = this.parentNode;
            if (!p) return;
            var args = Array.prototype.slice.call(arguments);
            var next = viableSibling(this, 'nextSibling', args);
            var self = this, nodes = toNodes(args);
            batch(function () {
                if (self.parentNode === p) {
                    insertAll(p, nodes, self, 'replaceWith', true);
                    p.removeChild(self);
                } else {
                    insertAll(p, nodes, next, 'replaceWith');
                }
            });
        };
    });
    Node.prototype.contains = function (other) {
        for (var n = other; n; n = n.parentNode) if (n === this) return true;
        return false;
    };
    Node.prototype.isSameNode = function (other) { return this === other; };
    Node.prototype.getRootNode = function (options) {
        var n = this;
        while (n.parentNode) n = n.parentNode;
        // { composed: true } continues through shadow roots to their hosts.
        for (var host; options && options.composed && HOOKS.hostOf && (host = HOOKS.hostOf(n));) {
            n = host;
            while (n.parentNode) n = n.parentNode;
        }
        return n;
    };
    Node.prototype.cloneNode = function (deep) {
        var copy = wrap(setData(this, 'clone', !!deep, null, 'cloneNode'));
        if (HOOKS.scripts) HOOKS.scripts.cloned(this, copy);
        return copy;
    };
    // DOM §4.4 "equals": same type, name, attributes (in any order) and
    // data, and equal children in order.
    function equalNodes(a, b) {
        if (a.nodeType !== b.nodeType || a.nodeName !== b.nodeName) return false;
        if (a.nodeType === 1) {
            // The same attributes, in any order (DOM §4.4 "equals").
            var names = a.getAttributeNames();
            if (names.length !== b.getAttributeNames().length) return false;
            for (var k = 0; k < names.length; k++) {
                if (!b.hasAttribute(names[k]) || a.getAttribute(names[k]) !== b.getAttribute(names[k])) return false;
            }
        } else if (a.nodeType === 3 || a.nodeType === 7 || a.nodeType === 8) {
            if (a.textContent !== b.textContent) return false;
        }
        var ac = a.childNodes, bc = b.childNodes;
        if (ac.length !== bc.length) return false;
        for (var i = 0; i < ac.length; i++) if (!equalNodes(ac[i], bc[i])) return false;
        return true;
    }
    Node.prototype.isEqualNode = function (other) {
        slotOf(this);
        if (other === null) return false;
        nodeArg(other, 'isEqualNode');
        return equalNodes(this, other);
    };
    var positions = { DOCUMENT_POSITION_DISCONNECTED: 1, DOCUMENT_POSITION_PRECEDING: 2,
                      DOCUMENT_POSITION_FOLLOWING: 4, DOCUMENT_POSITION_CONTAINS: 8,
                      DOCUMENT_POSITION_CONTAINED_BY: 16,
                      DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC: 32 };
    Object.keys(positions).forEach(function (k) { Node[k] = Node.prototype[k] = positions[k]; });
    function ancestry(n) { var out = []; for (; n; n = n.parentNode) out.unshift(n); return out; }
    // DOM §4.4 compareDocumentPosition, answered for `other` relative to
    // `this`. Nodes in different trees get a consistent order by NodeId.
    Node.prototype.compareDocumentPosition = function (other) {
        var o = nodeArg(other, 'compareDocumentPosition'), s = slotOf(this);
        if (this === other) return 0;
        var a = ancestry(this), b = ancestry(other);
        if (a[0] !== b[0]) return 1 | 32 | (s.id < o.id ? 4 : 2);
        var i = 0;
        while (i < a.length && i < b.length && a[i] === b[i]) i++;
        if (i === a.length) return 16 | 4;
        if (i === b.length) return 8 | 2;
        for (var n = a[i]; n; n = n.nextSibling) if (n === b[i]) return 4;
        return 2;
    };
    // DOM §4.4 normalize: merge adjacent Text nodes, drop empty ones.
    Node.prototype.normalize = function () {
        for (var n = this.firstChild; n; ) {
            var next = n.nextSibling;
            if (n.nodeType === 3) {
                var data = n.data;
                while (next && next.nodeType === 3) {
                    data += next.data;
                    var after = next.nextSibling;
                    this.removeChild(next);
                    next = after;
                }
                if (data === '') this.removeChild(n);
                else if (data !== n.data) n.data = data;
            } else {
                n.normalize();
            }
            n = next;
        }
    };
    // `data` is CharacterData's and brand-checks its receiver (WebIDL: Illegal invocation); the
    // native `setText` on an element or fragment replaces its children, so an unchecked setter
    // reached it with no promote (Pollux, #1561 delta R1). `nodeValue` is Node's: a CharacterData
    // node's data, null (and a write that does nothing) for the rest. Chrome for Testing
    // 148.0.7778.216 (tools/parity_oracle/node_table_promote_log.mjs).
    function isCharData(o) { var t = info(o, 'type'); return t === 3 || t === 8 || t === 4 || t === 7; }
    accessor(CharacterData.prototype, 'data',
        function () { if (!isCharData(this)) throw new TypeError('Illegal invocation'); return info(this, 'text'); },
        function (v) {
            if (!isCharData(this)) throw new TypeError('Illegal invocation');
            // Every caller of setText promotes first (textContent too), so none detaches children
            // of a tree held weakly.
            promote(this); setData(this, 'setText', text(v), null, 'data');
        });
    accessor(Node.prototype, 'nodeValue',
        function () { return isCharData(this) ? info(this, 'text') : null; },
        function (v) { if (isCharData(this)) { promote(this); setData(this, 'setText', text(v), null, 'nodeValue'); } });
    getter(CharacterData.prototype, 'length', function () { return (info(this, 'text') || '').length; });

    getter(Element.prototype, 'tagName', function () { return info(this, 'name'); });
    accessor(Element.prototype, 'innerHTML', function () { return info(this, 'innerHTML'); },
        function (v) { promote(this); setData(this, 'setHTML', text(v), null, 'innerHTML'); });
    // The outerHTML setter: the markup, parsed in the context of the
    // element's parent by a holder of the element's document, replaces the
    // element. As Chrome for Testing 148, and not as the HTML spec (which
    // has a no-op and a body context there): an element with no parent, or
    // whose parent is not an element, throws NoModificationAllowedError.
    accessor(Element.prototype, 'outerHTML', function () { return info(this, 'outerHTML'); }, function (v) {
        var parent = this.parentNode;
        if (!parent) {
            throw new DOMException("Failed to set the 'outerHTML' property on 'Element': This element has no parent node.", 'NoModificationAllowedError');
        }
        if (parent.nodeType !== 1) {
            throw new DOMException("Failed to set the 'outerHTML' property on 'Element': This element's parent is of type '" +
                parent.nodeName + "', which is not an element node.", 'NoModificationAllowedError');
        }
        var ctx = parent.localName;
        var holder = parent.namespaceURI === 'http://www.w3.org/2000/svg'
            ? document.createElementNS(parent.namespaceURI, ctx)
            : create('element', ctx, 'outerHTML');
        ownedBy(holder, this.ownerDocument);
        holder.innerHTML = text(v);
        var self = this;
        Array.prototype.slice.call(holder.childNodes).forEach(function (n) { parent.insertBefore(n, self); });
        parent.removeChild(self);
    });
    getter(Element.prototype, 'localName', function () { return info(this, 'local'); });
    accessor(HTMLElement.prototype, 'innerText', function () { return info(this, 'innerText'); },
        function (v) { promote(this); setData(this, 'setInnerText', text(v), null, 'innerText'); });
    // `id` and `className` read the attribute with the engine native and write it with the same
    // write `setAttribute` makes (the mutation record included), without the steps that only act
    // on another name (`on<type>` handlers, `async`, `src`): neither name is one.
    var accStr = String;
    // `name` is a literal that is already lower case, so the custom-element reaction is only asked for
    // when some definition watches it.
    function putPlain(el, name, text) {
        var s = el != null ? el[SLOT] : undefined;
        if (!s) throw new TypeError('Illegal invocation');
        var m = (domVersion++, HOOKS.mutation) && HOOKS.mutation.data(el, 'setAttr', name);
        var ar = HOOKS.attrs && HOOKS.watched[name] === true && HOOKS.attrs(el, 'setAttr', name, true);
        var r = N.write(gen, 'setAttr', s.gen === gen ? s.id : -1, name, text);
        if (typeof r === 'string') throw new DOMException("Failed to execute 'setAttribute'.", r);
        if (m) m();
        if (ar) ar();
    }
    // setAttribute and removeAttribute for a name that none of the steps after a write act on (below): the
    // same write and the same mutation record as `setData`, any case of name.
    function putAttr(el, op, name, text, method) {
        var s = slotOf(el);
        var m = (domVersion++, HOOKS.mutation) && HOOKS.mutation.data(el, op, name);
        var ar = HOOKS.attrs && HOOKS.attrs(el, op, name);
        var r = N.write(gen, op, s.gen === gen ? s.id : -1, name, text);
        if (typeof r === 'string') throw new DOMException("Failed to execute '" + method + "'.", r);
        if (m) m();
        if (ar) ar();
    }
    [['id', 'id'], ['className', 'class']].forEach(function (p) {
        var attr = p[1];
        accessor(Element.prototype, p[0], function () {
            var s = slotOf(this), v = N.attr(s.gen, s.id, attr);
            return v === null ? '' : v;
        }, function (v) { putPlain(this, attr, accStr(v)); });
    });
    getter(Element.prototype, 'children', function () { return cachedKids(this, true).list; });

    // ParentNode / NonDocumentTypeChildNode element traversal (DOM §4.2.6,
    // §4.2.7), over the same tree reads as childNodes and the siblings.
    function elementChildren(o) { return cachedKids(o, true); }
    function elementSibling(o, field) {
        var n = o[field];
        while (n && n.nodeType !== 1) n = n[field];
        return n;
    }
    [Element, Document, DocumentFragment].forEach(function (C) {
        getter(C.prototype, 'firstElementChild', function () { var c = elementChildren(this); return c.n ? c.items[0] : null; });
        getter(C.prototype, 'lastElementChild', function () {
            var c = elementChildren(this); return c.n ? c.items[c.n - 1] : null;
        });
        getter(C.prototype, 'childElementCount', function () { return elementChildren(this).n; });
    });
    [Document, DocumentFragment].forEach(function (C) {
        getter(C.prototype, 'children', function () { return cachedKids(this, true).list; });
    });
    [Element, CharacterData].forEach(function (C) {
        getter(C.prototype, 'nextElementSibling', function () { return elementSibling(this, 'nextSibling'); });
        getter(C.prototype, 'previousElementSibling', function () {
            return elementSibling(this, 'previousSibling');
        });
    });
    // A node is connected when its root is a document (the current one,
    // or a DOMParser one); an old document's wrappers have no parent and
    // are never connected.
    getter(Node.prototype, 'isConnected', function () {
        var n = this;
        while (n.parentNode) n = n.parentNode;
        // A node in a shadow tree is connected when its host is.
        for (var host; HOOKS.hostOf && (host = HOOKS.hostOf(n));) {
            n = host;
            while (n.parentNode) n = n.parentNode;
        }
        return n.nodeType === 9 && slotOf(n).gen === gen;
    });

    // HTML §4.12.3 template.content: the fragment its parsed children
    // were moved into (the host keeps one per template).
    getter(elementProtos.template, 'content', function () { return related(this, 'content'); });

    // HTMLElement reflected attributes (HTML §3.2.6) and dataset (§3.2.6.6).
    ['title', 'lang', 'dir'].forEach(function (k) {
        accessor(HTMLElement.prototype, k, function () { return this.getAttribute(k) || ''; },
            function (v) { this.setAttribute(k, v); });
    });
    accessor(HTMLElement.prototype, 'hidden', function () { return this.hasAttribute('hidden'); },
        function (v) { this.toggleAttribute('hidden', !!v); });
    var datasets = new WeakMap();
    function dataAttr(p) {
        if (typeof p !== 'string' || /-[a-z]/.test(p)) return null;
        return 'data-' + p.replace(/[A-Z]/g, function (c) { return '-' + c.toLowerCase(); });
    }
    // The DOMStringMap's names (HTML §3.2.6.6): each `data-*` attribute
    // with no ASCII upper alpha after the prefix, `-x` camel-cased.
    function dataNames(el) {
        var out = [];
        el.getAttributeNames().forEach(function (a) {
            if (a.slice(0, 5) === 'data-' && !/[A-Z]/.test(a.slice(5))) {
                out.push(a.slice(5).replace(/-([a-z])/g, function (m, c) { return c.toUpperCase(); }));
            }
        });
        return out;
    }
    getter(HTMLElement.prototype, 'dataset', function () {
        slotOf(this);
        var el = this, d = datasets.get(el);
        if (d) return d;
        d = new Proxy({}, {
            get: function (t, p) {
                var a = dataAttr(p);
                if (!a) return undefined;
                var v = el.getAttribute(a);
                return v === null ? undefined : v;
            },
            set: function (t, p, v) {
                var a = dataAttr(p);
                if (!a) {
                    throw new DOMException("Failed to set a named property on 'DOMStringMap': '" +
                        String(p) + "' is not a valid property name.", 'SyntaxError');
                }
                el.setAttribute(a, String(v));
                return true;
            },
            has: function (t, p) { var a = dataAttr(p); return !!a && el.hasAttribute(a); },
            // Enumeration (Object.keys, for-in, JSON.stringify).
            ownKeys: function () { return dataNames(el); },
            getOwnPropertyDescriptor: function (t, p) {
                var a = dataAttr(p), v = a ? el.getAttribute(a) : null;
                return v === null ? undefined
                    : { value: v, writable: true, enumerable: true, configurable: true };
            },
            deleteProperty: function (t, p) {
                var a = dataAttr(p);
                if (a) el.removeAttribute(a);
                return true;
            }
        });
        datasets.set(el, d);
        return d;
    });

    // HTMLScriptElement.src (HTML §4.12.1): the `src` attribute resolved
    // against the document's URL, '' when absent. webpack's `publicPath`
    // reads `document.currentScript.src`.
    accessor(HTMLScriptElement.prototype, 'src', function () {
        var v = this.getAttribute('src');
        if (v === null) return '';
        var r = N.resolve(g.location && g.location.href, v);
        return r === null ? v : r;
    }, function (v) { this.setAttribute('src', v); });

