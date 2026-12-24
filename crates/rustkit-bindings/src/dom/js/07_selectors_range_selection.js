    // querySelector/All, getElementsBy* on both Document and Element. The
    // collections are static snapshots (pin §4: live HTMLCollection later).
    function select(o, sel, method, kind) {
        var ids = collect(o, kind || 'selector', sel);
        if (ids === false) {
            throw new DOMException("Failed to execute '" + method + "': '" + sel +
                "' is not a valid selector.", 'SyntaxError');
        }
        return ids;
    }
    var queries = {
        querySelector: function (sel) {
            var ids = select(this, sel, 'querySelector', 'selector1');
            return ids ? wrap(Number(ids.split(' ')[0])) : null;
        },
        querySelectorAll: function (sel) {
            return list(NodeList.prototype, select(this, sel, 'querySelectorAll'), false);
        },
        getElementsByTagName: function (tag) {
            return list(HTMLCollection.prototype, collect(this, 'tag', tag), false);
        },
        getElementsByClassName: function (cls) {
            return list(HTMLCollection.prototype, collect(this, 'class', cls), false);
        }
    };
    Object.keys(queries).forEach(function (k) {
        Element.prototype[k] = queries[k];
        Document.prototype[k] = queries[k];
    });
    DocumentFragment.prototype.querySelector = queries.querySelector;
    DocumentFragment.prototype.querySelectorAll = queries.querySelectorAll;
    // NonElementParentNode on a fragment: the id table only knows the
    // document, so walk the fragment's own subtree.
    // A DOMParser document's ids are not in the table either.
    function findById(root, id) {
        id = String(id);
        function find(n) {
            for (var c = n.firstChild; c; c = c.nextSibling) {
                if (c.nodeType !== 1) continue;
                if (id !== '' && c.getAttribute('id') === id) return c;
                var hit = find(c);
                if (hit) return hit;
            }
            return null;
        }
        return find(root);
    }
    DocumentFragment.prototype.getElementById = function (id) { return findById(this, id); };
    function matches(el, sel, method) {
        var s = slotOf(el);
        if (s.gen !== gen) return false;
        var r = N.matches(s.gen, s.id, String(sel));
        if (r === 'SyntaxError') {
            throw new DOMException("Failed to execute '" + method + "' on 'Element': '" +
                sel + "' is not a valid selector.", 'SyntaxError');
        }
        return r === true;
    }
    Element.prototype.matches = function (sel) { return matches(this, sel, 'matches'); };
    Element.prototype.webkitMatchesSelector = function (sel) {
        return matches(this, sel, 'webkitMatchesSelector');
    };
    Element.prototype.closest = function (sel) {
        for (var el = this; el; el = el.parentElement) {
            if (matches(el, sel, 'closest')) return el;
        }
        return null;
    };
    // A node a document makes is that document's (`adoptTo`): one made by
    // a DOMParser document is in a document with scripting off.
    function ownedBy(node, doc) {
        var s = node && node[SLOT], d = doc && doc[SLOT];
        if (s && d && s.gen === gen && d.gen === gen && doc.nodeType === 9) N.write(gen, 'adoptTo', s.id, d.id);
        return node;
    }
    __rk.adoptTo = function (node, doc) {
        var s = node && node[SLOT], d = doc && doc[SLOT];
        if (s && d && s.gen === gen && d.gen === gen) N.write(gen, 'adoptTo', s.id, d.id);
    };
    // The custom element constructor also needs to create an unupgraded
    // element, without re-entering its own definition.
    HOOKS.createPlain = function (doc, tag) {
        tag = typeof tag === 'string' ? tag : String(tag);
        var d = doc && doc[SLOT];
        var ownerId = (d && d.gen === gen && d.t === 9) ? d.id : -1;
        var r = N.write(gen, 'create:element', tag, ownerId);
        if (typeof r === 'string') {
            throw new DOMException("Failed to execute 'createElement' on 'Document'.", r);
        }
        // The host lowercases ASCII only (`to_ascii_lowercase`); toLowerCase would also fold the
        // Kelvin sign. createElement makes an HTML element in every document, so its interface is
        // what elementProto gives the HTML namespace (node_apis.js answers base(id) for it).
        // A name already in the table is lowercase: the common one answers with one property read, no
        // regular expression (DOM-BINDING-CALL).
        var lt = tag, proto = elementProtos[tag];
        if (!proto) {
            lt = /[A-Z]/.test(tag) ? tag.replace(/[A-Z]+/g, function (c) { return c.toLowerCase(); }) : tag;
            proto = elementProtos[lt] || HTMLElement.prototype;
        }
        var el = wrapNew(r, 1, proto);
        // Only a <script> is told of its creation (`created` answers for anything else with no change).
        if (lt === 'script' && HOOKS.scripts) HOOKS.scripts.created(el);
        return el;
    };
    Document.prototype.createElement = function (tag) {
        var el = HOOKS.createPlain(this, tag);
        return HOOKS.createdElement ? HOOKS.createdElement(el) : el;
    };
    Document.prototype.createTextNode = function (data) {
        var d = this && this[SLOT];
        var ownerId = (d && d.gen === gen && d.t === 9) ? d.id : -1;
        var r = N.write(gen, 'create:text', typeof data === 'string' ? data : String(data), ownerId);
        if (typeof r === 'string') {
            throw new DOMException("Failed to execute 'createTextNode' on 'Document'.", r);
        }
        return wrapNew(r, 3, Text.prototype);
    };
    Document.prototype.createComment = function (data) {
        var d = this && this[SLOT];
        var ownerId = (d && d.gen === gen && d.t === 9) ? d.id : -1;
        var r = N.write(gen, 'create:comment', typeof data === 'string' ? data : String(data), ownerId);
        if (typeof r === 'string') {
            throw new DOMException("Failed to execute 'createComment' on 'Document'.", r);
        }
        return wrapNew(r, 8, Comment.prototype);
    };
    // DOM §4.5 importNode: a copy for this document. Nodes here all share
    // the one Rust Document, so importing is cloning.
    Document.prototype.importNode = function (node, deep) {
        nodeArg(node, 'importNode');
        if (node.nodeType === 9) {
            throw new DOMException("Failed to execute 'importNode' on 'Document': " +
                'The node provided is a document, which may not be imported.', 'NotSupportedError');
        }
        return ownedBy(node.cloneNode(!!deep), this);
    };
    Document.prototype.createDocumentFragment = function () {
        var d = this && this[SLOT];
        var ownerId = (d && d.gen === gen && d.t === 9) ? d.id : -1;
        var r = N.write(gen, 'create:fragment', '', ownerId);
        if (typeof r === 'string') {
            throw new DOMException("Failed to execute 'createDocumentFragment' on 'Document'.", r);
        }
        return wrapNew(r, 11, DocumentFragment.prototype);
    };
    // `new DocumentFragment()`, `new Text(data)` and `new Comment(data)` make
    // nodes of the current document, as its factories do; cargurus.com's
    // header (Radix UI Select) builds its portal in a `new DocumentFragment()`.
    MAKE.DocumentFragment = function () { return Document.prototype.createDocumentFragment.call(g.document); };
    MAKE.Text = function (data) { return Document.prototype.createTextNode.call(g.document, data === undefined ? '' : data); };
    MAKE.Comment = function (data) { return Document.prototype.createComment.call(g.document, data === undefined ? '' : data); };
    // `new Document()`: a new document with no children.
    MAKE.Document = function () {
        var d = new g.DOMParser().parseFromString('<html></html>', 'text/html');
        while (d.firstChild) d.removeChild(d.firstChild);
        return d;
    };
    // DOM Range (DOM §5) and createContextualFragment (DOM Parsing). A new
    // range is collapsed at the start of its document. createContextualFragment
    // parses in the context of the start node (a body, when that node is the
    // document) and returns a fragment; its scripts run when it is inserted.
    var RANGE = Symbol('rustkit.range');
    function nodeLength(node) {
        return (node.nodeType === 3 || node.nodeType === 8) ? node.length : node.childNodes.length;
    }
    function childIndex(parent, node) {
        var i = 0;
        for (var c = parent.firstChild; c; c = c.nextSibling, i++) if (c === node) return i;
        return -1;
    }
    // Is boundary `a` strictly before boundary `b`?
    function pointBefore(a, b) {
        if (a.node === b.node) return a.offset < b.offset;
        var pos = a.node.compareDocumentPosition(b.node);
        if (pos & 16) {
            var child = b.node;
            while (child.parentNode && child.parentNode !== a.node) child = child.parentNode;
            return a.offset <= childIndex(a.node, child);
        }
        if (pos & 8) {
            var down = a.node;
            while (down.parentNode && down.parentNode !== b.node) down = down.parentNode;
            return childIndex(b.node, down) < b.offset;
        }
        return (pos & 4) !== 0;
    }
    function rangeBoundary(node, offset, method) {
        if (node == null || !node[SLOT]) {
            throw new TypeError("Failed to execute '" + method + "' on 'Range': parameter 1 is not of type 'Node'.");
        }
        if (node.nodeType === 10) {
            throw new DOMException("Failed to execute '" + method + "' on 'Range': the given Node has an invalid node type.", 'InvalidNodeTypeError');
        }
        offset = Number(offset);
        var len = nodeLength(node);
        if (!isFinite(offset) || offset < 0 || offset > len) {
            throw new DOMException("Failed to execute '" + method + "' on 'Range': The offset is outside the node's length.", 'IndexSizeError');
        }
        return { node: node, offset: offset };
    }
    function makeRange(doc) {
        var range = Object.create(Range.prototype);
        range[RANGE] = {
            start: { node: doc, offset: 0 },
            end: { node: doc, offset: 0 }
        };
        return range;
    }
    function Range() {
        if (!new.target) {
            throw new TypeError("Failed to construct 'Range': Please use the 'new' operator, this DOM object constructor cannot be called as a function.");
        }
        var made = makeRange(g.document);
        Object.setPrototypeOf(made, Range.prototype);
        // makeRange already set the prototype via Object.create; copy the slot.
        this[RANGE] = made[RANGE];
    }
    Object.defineProperty(Range.prototype, Symbol.toStringTag, { value: 'Range' });
    g.Range = Range;
    // AbstractRange and StaticRange (DOM §5.3, §5.4): a StaticRange is four
    // plain values, never updated and never validated beyond its containers'
    // types. `InputEvent.getTargetRanges()` answers them.
    function AbstractRange() { throw new TypeError('Illegal constructor'); }
    Object.defineProperty(AbstractRange.prototype, Symbol.toStringTag, { value: 'AbstractRange', configurable: true });
    Object.setPrototypeOf(Range.prototype, AbstractRange.prototype);
    Object.setPrototypeOf(Range, AbstractRange);
    g.AbstractRange = AbstractRange;
    var STATIC = Symbol('rustkit.staticRange');
    function StaticRange(init) {
        if (!new.target) throw new TypeError("Failed to construct 'StaticRange': Please use the 'new' operator, this DOM object constructor cannot be called as a function.");
        if (arguments.length < 1) throw new TypeError("Failed to construct 'StaticRange': 1 argument required, but only 0 present.");
        if (init === null || typeof init !== 'object') throw new TypeError("Failed to construct 'StaticRange': The provided value is not of type 'StaticRangeInit'.");
        ['startContainer', 'startOffset', 'endContainer', 'endOffset'].forEach(function (k) {
            if (init[k] === undefined) {
                throw new TypeError("Failed to construct 'StaticRange': Failed to read the '" + k + "' property from 'StaticRangeInit': Required member is undefined.");
            }
        });
        [init.startContainer, init.endContainer].forEach(function (n) {
            if (!(n instanceof Node)) throw new TypeError("Failed to construct 'StaticRange': Failed to read a container from 'StaticRangeInit': it is not of type 'Node'.");
            if (n.nodeType === 10 || n.nodeType === 2) {
                throw new DOMException("Failed to construct 'StaticRange': Neither startContainer nor endContainer can be a DocumentType or Attribute node.", 'InvalidNodeTypeError');
            }
        });
        Object.defineProperty(this, STATIC, { value: {
            startContainer: init.startContainer, startOffset: init.startOffset >>> 0,
            endContainer: init.endContainer, endOffset: init.endOffset >>> 0 } });
    }
    StaticRange.prototype = Object.create(AbstractRange.prototype, { constructor: { value: StaticRange, writable: true, configurable: true } });
    Object.setPrototypeOf(StaticRange, AbstractRange);
    Object.defineProperty(StaticRange.prototype, Symbol.toStringTag, { value: 'StaticRange', configurable: true });
    ['startContainer', 'startOffset', 'endContainer', 'endOffset'].forEach(function (k) {
        getter(StaticRange.prototype, k, function () {
            var s = this[STATIC];
            if (!s) throw new TypeError('Illegal invocation');
            return s[k];
        });
    });
    getter(StaticRange.prototype, 'collapsed', function () {
        var s = this[STATIC];
        if (!s) throw new TypeError('Illegal invocation');
        return s.startContainer === s.endContainer && s.startOffset === s.endOffset;
    });
    g.StaticRange = StaticRange;
    function slots(range, method) {
        var r = range && range[RANGE];
        if (!r) {
            throw new TypeError("Failed to execute '" + method + "' on 'Range': Illegal invocation");
        }
        return r;
    }
    getter(Range.prototype, 'startContainer', function () { return slots(this, 'startContainer').start.node; });
    getter(Range.prototype, 'startOffset', function () { return slots(this, 'startContainer').start.offset; });
    getter(Range.prototype, 'endContainer', function () { return slots(this, 'endContainer').end.node; });
    getter(Range.prototype, 'endOffset', function () { return slots(this, 'endContainer').end.offset; });
    getter(Range.prototype, 'collapsed', function () {
        var r = slots(this, 'collapsed');
        return r.start.node === r.end.node && r.start.offset === r.end.offset;
    });
    getter(Range.prototype, 'commonAncestorContainer', function () {
        var r = slots(this, 'commonAncestorContainer');
        var seen = [];
        for (var n = r.start.node; n; n = n.parentNode) seen.push(n);
        for (var m = r.end.node; m; m = m.parentNode) if (seen.indexOf(m) >= 0) return m;
        return r.start.node;
    });
    Range.prototype.setStart = function (node, offset) {
        var r = slots(this, 'setStart');
        var p = rangeBoundary(node, offset, 'setStart');
        r.start = p;
        if (pointBefore(r.end, r.start)) r.end = { node: p.node, offset: p.offset };
    };
    Range.prototype.setEnd = function (node, offset) {
        var r = slots(this, 'setEnd');
        var p = rangeBoundary(node, offset, 'setEnd');
        r.end = p;
        if (pointBefore(r.end, r.start)) r.start = { node: p.node, offset: p.offset };
    };
    Range.prototype.selectNode = function (node) {
        slots(this, 'selectNode');
        if (node == null || !node[SLOT]) {
            throw new TypeError("Failed to execute 'selectNode' on 'Range': parameter 1 is not of type 'Node'.");
        }
        var parent = node.parentNode;
        if (!parent) {
            throw new DOMException("Failed to execute 'selectNode' on 'Range': the given Node has no parent.", 'InvalidNodeTypeError');
        }
        var index = childIndex(parent, node);
        this.setStart(parent, index);
        this.setEnd(parent, index + 1);
    };
    Range.prototype.selectNodeContents = function (node) {
        slots(this, 'selectNodeContents');
        this.setStart(node, 0);
        this.setEnd(node, nodeLength(node));
    };
    Range.prototype.collapse = function (toStart) {
        var r = slots(this, 'collapse');
        if (toStart || toStart === undefined) r.end = { node: r.start.node, offset: r.start.offset };
        else r.start = { node: r.end.node, offset: r.end.offset };
    };
    function contentsOf(range, cutting) {
        var r = slots(range, cutting ? 'deleteContents' : 'cloneContents');
        var frag = g.document.createDocumentFragment();
        if (r.start.node === r.end.node && r.start.offset === r.end.offset) return frag;
        var n = r.start.node;
        if (r.start.node === r.end.node) {
            if (n.nodeType === 3 || n.nodeType === 8) {
                var data = n.data.slice(r.start.offset, r.end.offset);
                // Cutting hands the removed text back too (extractContents, surroundContents).
                frag.appendChild(g.document.createTextNode(data));
                if (cutting) n.data = n.data.slice(0, r.start.offset) + n.data.slice(r.end.offset);
            } else {
                var kids = Array.prototype.slice.call(n.childNodes, r.start.offset, r.end.offset);
                kids.forEach(function (k) {
                    frag.appendChild(cutting ? k : k.cloneNode(true));
                });
            }
            if (cutting) r.end = { node: n, offset: r.start.offset };
            return frag;
        }
        // The ends sit in different nodes: clone or remove each whole node
        // strictly inside the range, and the partial character data at each end.
        function takeText(node, from, to) {
            var piece = node.data.slice(from, to);
            if (cutting) node.data = node.data.slice(0, from) + node.data.slice(to);
            else frag.appendChild(g.document.createTextNode(piece));
            if (cutting) frag.appendChild(g.document.createTextNode(piece));
        }
        if ((r.start.node.nodeType === 3 || r.start.node.nodeType === 8) && r.start.offset < r.start.node.length) {
            takeText(r.start.node, r.start.offset, r.start.node.length);
        }
        var cur = r.start.node;
        while (cur && cur !== r.end.node) {
            var next = cur.nextSibling || (cur.parentNode && cur.parentNode.nextSibling);
            if (cur !== r.start.node && cur.parentNode && pointBefore({ node: cur.parentNode, offset: childIndex(cur.parentNode, cur) }, r.end)
                && pointBefore(r.start, { node: cur.parentNode, offset: childIndex(cur.parentNode, cur) + 1 })) {
                frag.appendChild(cutting ? cur : cur.cloneNode(true));
            }
            cur = next;
            if (cur === r.start.node) break;
        }
        if ((r.end.node.nodeType === 3 || r.end.node.nodeType === 8) && r.end.offset > 0 && r.end.node !== r.start.node) {
            takeText(r.end.node, 0, r.end.offset);
        }
        if (cutting) r.end = { node: r.start.node, offset: r.start.offset };
        return frag;
    }
    Range.prototype.cloneContents = function () { return contentsOf(this, false); };
    Range.prototype.deleteContents = function () { contentsOf(this, true); };
    // DOM §5.5 extractContents: what deleteContents removes, handed back.
    Range.prototype.extractContents = function () { return contentsOf(this, true); };
    function isInclusiveAncestor(ancestor, node) {
        for (; node; node = node.parentNode) if (node === ancestor) return true;
        return false;
    }
    // DOM §5.5 insertNode: split a Text start node, insert before the reference
    // node, and (for a collapsed range) put the end after what went in.
    Range.prototype.insertNode = function (node) {
        var r = slots(this, 'insertNode');
        if (node == null || !node[SLOT]) {
            throw new TypeError("Failed to execute 'insertNode' on 'Range': parameter 1 is not of type 'Node'.");
        }
        var s = r.start.node;
        if (s.nodeType === 8 || (s.nodeType === 3 && !s.parentNode) || s === node) {
            throw new DOMException("Failed to execute 'insertNode' on 'Range': The node to be inserted cannot be placed at the range start.", 'HierarchyRequestError');
        }
        var wasCollapsed = r.start.node === r.end.node && r.start.offset === r.end.offset;
        var ref;
        var parent;
        if (s.nodeType === 3) {
            var off = r.start.offset;
            parent = s.parentNode;
            ref = g.document.createTextNode(s.data.slice(off));
            s.data = s.data.slice(0, off);
            parent.insertBefore(ref, s.nextSibling);
            // The end boundary that sat in the cut-off tail moves with it.
            if (!wasCollapsed && r.end.node === s && r.end.offset > off) {
                r.end = { node: ref, offset: r.end.offset - off };
            }
        } else {
            ref = r.start.offset < s.childNodes.length ? s.childNodes[r.start.offset] : null;
            parent = s;
        }
        if (node === ref) ref = ref.nextSibling;
        var newOffset = (ref ? childIndex(parent, ref) : nodeLength(parent)) + (node.nodeType === 11 ? node.childNodes.length : 1);
        parent.insertBefore(node, ref);
        if (wasCollapsed) r.end = { node: parent, offset: newOffset };
    };
    // DOM §5.5 surroundContents: refuse a range that cuts an element in two,
    // empty `newParent`, move the contents into it, and select it.
    Range.prototype.surroundContents = function (newParent) {
        var r = slots(this, 'surroundContents');
        if (newParent == null || !newParent[SLOT]) {
            throw new TypeError("Failed to execute 'surroundContents' on 'Range': parameter 1 is not of type 'Node'.");
        }
        function partiallyContained(node) {
            return node.nodeType !== 3 && isInclusiveAncestor(node, r.start.node) !== isInclusiveAncestor(node, r.end.node);
        }
        for (var a = r.start.node; a; a = a.parentNode) {
            if (partiallyContained(a)) {
                throw new DOMException("Failed to execute 'surroundContents' on 'Range': The Range has partially selected a non-Text node.", 'InvalidStateError');
            }
        }
        for (var b = r.end.node; b; b = b.parentNode) {
            if (partiallyContained(b)) {
                throw new DOMException("Failed to execute 'surroundContents' on 'Range': The Range has partially selected a non-Text node.", 'InvalidStateError');
            }
        }
        if (newParent.nodeType === 9 || newParent.nodeType === 10 || newParent.nodeType === 11) {
            throw new DOMException("Failed to execute 'surroundContents' on 'Range': The node provided is of an invalid type.", 'InvalidNodeTypeError');
        }
        var fragment = contentsOf(this, true);
        while (newParent.firstChild) newParent.removeChild(newParent.firstChild);
        this.insertNode(newParent);
        newParent.appendChild(fragment);
        this.selectNode(newParent);
    };
    function rangeContext(node) {
        if (node.nodeType === 1) return node;
        if (node.nodeType === 3 || node.nodeType === 8) return node.parentElement;
        return null;
    }
    Range.prototype.createContextualFragment = function (html) {
        var r = slots(this, 'createContextualFragment');
        var ctx = rangeContext(r.start.node);
        var tag = ctx && ctx.localName ? ctx.localName : 'body';
        var home = r.start.node.nodeType === 9 ? r.start.node : r.start.node.ownerDocument;
        var hs = home && home[SLOT];
        var made = N.write(gen, 'create:fragmentHTML', tag, String(html), hs && hs.gen === gen ? hs.id : -1);
        if (typeof made === 'string') {
            throw new DOMException("Failed to execute 'createContextualFragment' on 'Range'.", made);
        }
        var frag = wrap(made);
        // Mark every script in the fragment (not ones parked in a template's
        // content) so insertion prepares them. innerHTML does not.
        function markScripts(node) {
            if (node.nodeType === 1 && node.localName === 'script' && HOOKS.scripts) HOOKS.scripts.created(node);
            if (node.localName === 'template') return;
            for (var c = node.firstChild; c; c = c.nextSibling) markScripts(c);
        }
        markScripts(frag);
        return frag;
    };
    Document.prototype.createRange = function () {
        return makeRange(this.nodeType === 9 ? this : g.document);
    };
    // Range stringifier (DOM §5.5): the data of the Text nodes the range
    // contains, the partial ends included.
    function nextInTree(n) {
        if (n.firstChild) return n.firstChild;
        return nextSkipping(n);
    }
    function nextSkipping(n) {
        while (n) {
            if (n.nextSibling) return n.nextSibling;
            n = n.parentNode;
        }
        return null;
    }
    function rangeText(r) {
        var s = r.start, e = r.end;
        if (s.node === e.node && s.node.nodeType === 3) return s.node.data.slice(s.offset, e.offset);
        var out = s.node.nodeType === 3 ? s.node.data.slice(s.offset) : '';
        var n = s.node.nodeType === 3 ? nextSkipping(s.node)
              : (s.offset < s.node.childNodes.length ? s.node.childNodes[s.offset] : nextSkipping(s.node));
        while (n) {
            if (n === e.node) {
                if (n.nodeType === 3) {
                    out += n.data.slice(0, e.offset);
                    break;
                }
                n = nextInTree(n);
                continue;
            }
            var p = n.parentNode;
            if (!p || !pointBefore({ node: p, offset: childIndex(p, n) }, e)) break;
            if (n.nodeType === 3) out += n.data;
            n = nextInTree(n);
        }
        return out;
    }
    Range.prototype.toString = function () { return rangeText(slots(this, 'toString')); };
    // The rects of a range (CSSOM View §10.1): the client rects of each
    // element it selects whose parent it does not select, and of the part
    // of each text node it selects or ends in, in tree order. The text
    // rects are per line and per character (layout's `text_range_rects`).
    var DOMRectList = g.DOMRectList;
    if (typeof DOMRectList !== 'function') {
        DOMRectList = function DOMRectList() { throw new TypeError('Illegal constructor'); };
        Object.defineProperty(DOMRectList.prototype, Symbol.toStringTag, { value: 'DOMRectList' });
        DOMRectList.prototype.item = function (i) { i = i >>> 0; return i < this.length ? this[i] : null; };
        g.DOMRectList = DOMRectList;
    }
    function rectList(rects) {
        var list = Object.create(DOMRectList.prototype);
        rects.forEach(function (r, i) { Object.defineProperty(list, i, { value: r, enumerable: true }); });
        Object.defineProperty(list, 'length', { value: rects.length });
        return list;
    }
    function rangeRects(r) {
        // `out` in tree order, a text node as null until the one host call
        // below answers for all of them (`asks`).
        var out = [], asks = [], start = r.start, end = r.end;
        // The first node at or after the start, and the first one past the end.
        var node = start.node.nodeType === 1 || start.node.nodeType === 9 || start.node.nodeType === 11
            ? (start.node.childNodes[start.offset] || nextSkipping(start.node)) : start.node;
        var stop = end.node.nodeType === 1 || end.node.nodeType === 9 || end.node.nodeType === 11
            ? (end.node.childNodes[end.offset] || nextSkipping(end.node)) : nextSkipping(end.node);
        // A node is selected when the range holds all of it: neither end
        // is in it. (Every node this is asked about is one the walk below
        // visits, or the parent of one: none is wholly before the start or
        // wholly after the end.) Looked up in two sets made once, not by
        // counting siblings for each node: a range over a long list asked
        // about every item, and counted to it each time.
        var holdsAnEnd = new Set();
        [start.node, end.node].forEach(function (n) { for (; n; n = n.parentNode) holdsAnEnd.add(n); });
        function selected(n) { return !!n.parentNode && !holdsAnEnd.has(n); }
        for (; node && node !== stop; node = nextInTree(node)) {
            if (node.nodeType === 3) {
                var from = node === start.node ? start.offset : 0;
                var to = node === end.node ? end.offset : node.length;
                var s = node[SLOT];
                if (s && s.gen === gen) {
                    asks.push(s.id + ' ' + from + ' ' + to);
                    out.push(null);
                }
            } else if (node.nodeType === 1 && selected(node) && !(node.parentNode && node.parentNode.nodeType === 1 && selected(node.parentNode))) {
                var own = node.getClientRects();
                for (var k = 0; k < own.length; k++) out.push(own[k]);
            }
        }
        if (!asks.length) return out;
        var answers = JSON.parse(N.rangeTextRects(gen, asks.join(';'))), next = 0, all = [];
        var sx = scrollOffset('x'), sy = scrollOffset('y');
        out.forEach(function (item) {
            if (item !== null) { all.push(item); return; }
            var flat = answers[next++] || [];
            for (var i = 0; i + 3 < flat.length; i += 4) all.push(rect(flat[i] - sx, flat[i + 1] - sy, flat[i + 2], flat[i + 3]));
        });
        return all;
    }
    Range.prototype.getClientRects = function () {
        return rectList(rangeRects(slots(this, 'getClientRects')));
    };
    // The smallest rect around those that are not empty in both
    // directions; all zeros when there are none.
    Range.prototype.getBoundingClientRect = function () {
        var rects = rangeRects(slots(this, 'getBoundingClientRect')).filter(function (b) { return b.width !== 0 || b.height !== 0; });
        if (!rects.length) return rect(0, 0, 0, 0);
        var left = Infinity, top = Infinity, right = -Infinity, bottom = -Infinity;
        rects.forEach(function (b) {
            left = Math.min(left, b.left); top = Math.min(top, b.top);
            right = Math.max(right, b.right); bottom = Math.max(bottom, b.bottom);
        });
        return rect(left, top, right - left, bottom - top);
    };
    Range.prototype.cloneRange = function () {
        var r = slots(this, 'cloneRange');
        var made = makeRange(g.document);
        made[RANGE].start = { node: r.start.node, offset: r.start.offset };
        made[RANGE].end = { node: r.end.node, offset: r.end.offset };
        return made;
    };
    if (!Range.prototype.setStartBefore) {
        Range.prototype.setStartBefore = function (n) { this.setStart(n.parentNode, childIndex(n.parentNode, n)); };
        Range.prototype.setStartAfter = function (n) { this.setStart(n.parentNode, childIndex(n.parentNode, n) + 1); };
        Range.prototype.setEndBefore = function (n) { this.setEnd(n.parentNode, childIndex(n.parentNode, n)); };
        Range.prototype.setEndAfter = function (n) { this.setEnd(n.parentNode, childIndex(n.parentNode, n) + 1); };
    }
    Range.prototype.detach = function () {};

    // The document's selection (Selection API §2): at most one range, and a
    // direction that says which end is the anchor. The engine paints it and
    // moves it with the mouse: `__rk.setSelection` is how a drag reaches
    // script, `__rk.takeSelection` how a script's change reaches the engine.
    var SELN = { range: null, backward: false, gen: -1, sent: '', pending: false };
    function selRange() {
        if (SELN.gen !== gen) {
            SELN.range = null;
            SELN.gen = gen;
        }
        return SELN.range;
    }
    function selectionChanged() {
        if (SELN.pending) return;
        SELN.pending = true;
        Promise.resolve().then(function () {
            SELN.pending = false;
            if (!g.Event) return;
            dispatchTo(g.document, new Event('selectionchange', { bubbles: false, cancelable: false }));
        });
    }
    function setSel(anchor, focus) {
        selRange();
        if (!anchor) {
            if (!SELN.range) return;
            SELN.range = null;
            SELN.backward = false;
            selectionChanged();
            return;
        }
        var backward = pointBefore(focus, anchor);
        var range = makeRange(g.document);
        range[RANGE].start = backward ? focus : anchor;
        range[RANGE].end = backward ? anchor : focus;
        SELN.range = range;
        SELN.backward = backward;
        selectionChanged();
    }
    function selEnds() {
        var r = selRange();
        if (!r) return null;
        var s = r[RANGE];
        return SELN.backward ? { anchor: s.end, focus: s.start } : { anchor: s.start, focus: s.end };
    }
    function Selection() { throw new TypeError('Illegal constructor'); }
    var selection = Object.create(Selection.prototype);
    Object.defineProperty(Selection.prototype, Symbol.toStringTag, { value: 'Selection' });
    g.Selection = Selection;
    getter(Selection.prototype, 'anchorNode', function () { var e = selEnds(); return e ? e.anchor.node : null; });
    getter(Selection.prototype, 'anchorOffset', function () { var e = selEnds(); return e ? e.anchor.offset : 0; });
    getter(Selection.prototype, 'focusNode', function () { var e = selEnds(); return e ? e.focus.node : null; });
    getter(Selection.prototype, 'focusOffset', function () { var e = selEnds(); return e ? e.focus.offset : 0; });
    getter(Selection.prototype, 'isCollapsed', function () { var r = selRange(); return !r || r.collapsed; });
    getter(Selection.prototype, 'rangeCount', function () { return selRange() ? 1 : 0; });
    getter(Selection.prototype, 'type', function () {
        var r = selRange();
        return !r ? 'None' : r.collapsed ? 'Caret' : 'Range';
    });
    getter(Selection.prototype, 'direction', function () {
        var r = selRange();
        return !r || r.collapsed ? 'none' : SELN.backward ? 'backward' : 'forward';
    });
    Selection.prototype.getRangeAt = function (i) {
        var r = selRange();
        if (!r || Number(i) !== 0) {
            throw new DOMException("Failed to execute 'getRangeAt' on 'Selection': " + i + " is not a valid index.", 'IndexSizeError');
        }
        return r;
    };
    Selection.prototype.addRange = function (range) {
        slots(range, 'addRange');
        if (selRange()) return;
        SELN.range = range;
        SELN.backward = false;
        selectionChanged();
    };
    Selection.prototype.removeRange = function (range) {
        if (selRange() !== range) {
            throw new DOMException("Failed to execute 'removeRange' on 'Selection': The given range isn't in document.", 'NotFoundError');
        }
        setSel(null);
    };
    Selection.prototype.removeAllRanges = function () { setSel(null); };
    Selection.prototype.empty = Selection.prototype.removeAllRanges;
    Selection.prototype.collapse = function (node, offset) {
        if (node == null) return setSel(null);
        var p = rangeBoundary(node, offset || 0, 'collapse');
        setSel(p, { node: p.node, offset: p.offset });
    };
    Selection.prototype.setPosition = Selection.prototype.collapse;
    Selection.prototype.collapseToStart = function () {
        var r = selRange();
        if (!r) throw new DOMException("Failed to execute 'collapseToStart' on 'Selection': there is no selection.", 'InvalidStateError');
        var s = r[RANGE].start;
        setSel({ node: s.node, offset: s.offset }, { node: s.node, offset: s.offset });
    };
    Selection.prototype.collapseToEnd = function () {
        var r = selRange();
        if (!r) throw new DOMException("Failed to execute 'collapseToEnd' on 'Selection': there is no selection.", 'InvalidStateError');
        var e = r[RANGE].end;
        setSel({ node: e.node, offset: e.offset }, { node: e.node, offset: e.offset });
    };
    Selection.prototype.extend = function (node, offset) {
        var ends = selEnds();
        if (!ends) throw new DOMException("Failed to execute 'extend' on 'Selection': This Selection object doesn't have any Ranges.", 'InvalidStateError');
        var p = rangeBoundary(node, offset || 0, 'extend');
        setSel({ node: ends.anchor.node, offset: ends.anchor.offset }, p);
    };
    Selection.prototype.setBaseAndExtent = function (an, ao, fn, fo) {
        var a = rangeBoundary(an, ao, 'setBaseAndExtent');
        var f = rangeBoundary(fn, fo, 'setBaseAndExtent');
        setSel(a, f);
    };
    Selection.prototype.selectAllChildren = function (node) {
        var a = rangeBoundary(node, 0, 'selectAllChildren');
        setSel(a, { node: node, offset: node.childNodes.length });
    };
    Selection.prototype.deleteFromDocument = function () {
        var r = selRange();
        if (r) {
            r.deleteContents();
            selectionChanged();
        }
    };
    Selection.prototype.containsNode = function (node, partly) {
        var r = selRange();
        if (!r || !node || !node.parentNode) return false;
        var s = r[RANGE];
        var at = { node: node.parentNode, offset: childIndex(node.parentNode, node) };
        var after = { node: node.parentNode, offset: at.offset + 1 };
        if (partly) return pointBefore(at, s.end) && pointBefore(s.start, after);
        return !pointBefore(at, s.start) && !pointBefore(s.end, after);
    };
    Selection.prototype.modify = function () {};
    Selection.prototype.toString = function () {
        var r = selRange();
        return r ? rangeText(r[RANGE]) : '';
    };
    g.getSelection = function () { return selection; };
    Document.prototype.getSelection = function () { return selection; };
    // The engine moved the selection (a drag, a double-click): ids and
    // UTF-16 offsets, or null to clear it.
    __rk.setSelection = function (aId, aOff, fId, fOff) {
        var a = typeof aId === 'number' ? wrap(aId) : null;
        var f = typeof fId === 'number' ? wrap(fId) : null;
        if (!a || !f) setSel(null);
        else setSel({ node: a, offset: Math.min(aOff, nodeLength(a)) }, { node: f, offset: Math.min(fOff, nodeLength(f)) });
        SELN.sent = selKey();
    };
    function selKey() {
        var e = selEnds();
        if (!e) return '';
        var a = e.anchor.node[SLOT], f = e.focus.node[SLOT];
        if (!a || !f || a.gen !== gen || f.gen !== gen) return '';
        return a.id + ' ' + e.anchor.offset + ' ' + f.id + ' ' + e.focus.offset;
    }
    // Plain-text editing in a contenteditable host (CH2.E2): the engine
    // hands each editing key here; it edits the DOM at the selection,
    // moves the selection, and fires `input` at the host. Returns true
    // when something changed.
    function inside(host, node) {
        for (var n = node; n; n = n.parentNode) if (n === host) return true;
        return false;
    }
    function lastDeep(n) { while (n.lastChild) n = n.lastChild; return n; }
    function firstDeep(n) { while (n.firstChild) n = n.firstChild; return n; }
    function prevLeaf(host, n) {
        while (n && n !== host) {
            if (n.previousSibling) return lastDeep(n.previousSibling);
            n = n.parentNode;
        }
        return null;
    }
    function nextLeaf(host, n) {
        while (n && n !== host) {
            if (n.nextSibling) return firstDeep(n.nextSibling);
            n = n.parentNode;
        }
        return null;
    }
    function isLeaf(n) { return (n.nodeType === 3 && n.data.length > 0) || n.localName === 'br'; }
    // The text node or <br> just before / after a collapsed point, or null.
    function leafBefore(host, p) {
        var n = p.node.nodeType === 3 ? prevLeaf(host, p.node)
              : p.offset > 0 ? lastDeep(p.node.childNodes[p.offset - 1]) : prevLeaf(host, p.node);
        while (n && !isLeaf(n)) n = prevLeaf(host, n);
        return n;
    }
    function leafAfter(host, p) {
        var n = p.node.nodeType === 3 ? nextLeaf(host, p.node)
              : p.offset < p.node.childNodes.length ? firstDeep(p.node.childNodes[p.offset]) : nextLeaf(host, p.node);
        while (n && !isLeaf(n)) n = nextLeaf(host, n);
        return n;
    }
    function caretAt(node, offset) { setSel({ node: node, offset: offset }, { node: node, offset: offset }); }
    function insertText(host, p, text) {
        if (p.node.nodeType === 3) {
            p.node.data = p.node.data.slice(0, p.offset) + text + p.node.data.slice(p.offset);
            caretAt(p.node, p.offset + text.length);
            return;
        }
        var before = p.offset > 0 ? p.node.childNodes[p.offset - 1] : null;
        if (before && before.nodeType === 3) {
            before.data += text;
            caretAt(before, before.data.length);
            return;
        }
        var t = g.document.createTextNode(text);
        p.node.insertBefore(t, p.node.childNodes[p.offset] || null);
        caretAt(t, text.length);
    }
    function preformatted(host) {
        if (/^plaintext-only$/i.test(host.getAttribute('contenteditable') || '')) return true;
        var ws = g.getComputedStyle ? String(g.getComputedStyle(host).whiteSpace || '') : '';
        return /^(pre|pre-wrap|pre-line|break-spaces)$/.test(ws);
    }
    __rk.editKey = function (hostId, op, text) {
        var host = typeof hostId === 'number' ? wrap(hostId) : null;
        if (!host) return false;
        var r = selRange();
        if (!r || !inside(host, r[RANGE].start.node) || !inside(host, r[RANGE].end.node)) {
            caretAt(host, host.childNodes.length);
            r = selRange();
        }
        if (op === 'all') {
            setSel({ node: host, offset: 0 }, { node: host, offset: host.childNodes.length });
            return true;
        }
        var p = r[RANGE].start, leaf;
        if (op === 'left' || op === 'right') {
            if (!r.collapsed) {
                var end = op === 'left' ? r[RANGE].start : r[RANGE].end;
                caretAt(end.node, end.offset);
                return true;
            }
            if (op === 'left') {
                if (p.node.nodeType === 3 && p.offset > 0) { caretAt(p.node, p.offset - 1); return true; }
                leaf = leafBefore(host, p);
                if (!leaf) return false;
                if (leaf.nodeType === 3) caretAt(leaf, leaf.data.length - 1);
                else caretAt(leaf.parentNode, childIndex(leaf.parentNode, leaf));
            } else {
                if (p.node.nodeType === 3 && p.offset < p.node.data.length) { caretAt(p.node, p.offset + 1); return true; }
                leaf = leafAfter(host, p);
                if (!leaf) return false;
                if (leaf.nodeType === 3) caretAt(leaf, 1);
                else caretAt(leaf.parentNode, childIndex(leaf.parentNode, leaf) + 1);
            }
            return true;
        }
        var inputType, data = null, changed = false;
        if (!r.collapsed) {
            r.deleteContents();
            p = r[RANGE].start;
            caretAt(p.node, p.offset);
            changed = true;
        }
        if (op === 'insert') {
            inputType = 'insertText';
            data = String(text);
            // A typed space at an edge or beside another space would
            // collapse away: it goes in as a no-break space, as in Chrome.
            if (data === ' ' && !preformatted(host)) {
                var t = p.node.nodeType === 3 ? p.node.data : '';
                var prev = t.charAt(p.offset - 1), next = t.charAt(p.offset);
                if (!prev || !next || prev === ' ' || next === ' ') data = ' ';
            }
            insertText(host, p, data);
            changed = true;
        } else if (op === 'enter') {
            inputType = 'insertParagraph';
            if (preformatted(host)) {
                insertText(host, p, '\n');
            } else {
                var br = g.document.createElement('br');
                var after = null;
                if (p.node.nodeType === 3) {
                    var rest = p.node.data.slice(p.offset);
                    p.node.data = p.node.data.slice(0, p.offset);
                    p.node.parentNode.insertBefore(br, p.node.nextSibling);
                    after = g.document.createTextNode(rest);
                    br.parentNode.insertBefore(after, br.nextSibling);
                } else {
                    p.node.insertBefore(br, p.node.childNodes[p.offset] || null);
                }
                // A line break at the very end needs a second one to
                // show the new empty line.
                if (!leafAfter(host, { node: br.parentNode, offset: childIndex(br.parentNode, br) + 1 })) {
                    br.parentNode.insertBefore(g.document.createElement('br'), br.nextSibling);
                }
                if (after) caretAt(after, 0);
                else caretAt(br.parentNode, childIndex(br.parentNode, br) + 1);
            }
            changed = true;
        } else if (op === 'back' || op === 'del') {
            inputType = op === 'back' ? 'deleteContentBackward' : 'deleteContentForward';
            if (!changed) {
                if (op === 'back' && p.node.nodeType === 3 && p.offset > 0) {
                    var cut = p.offset - 1;
                    var code = p.node.data.charCodeAt(cut);
                    if (cut > 0 && code >= 0xDC00 && code <= 0xDFFF) cut--;
                    p.node.data = p.node.data.slice(0, cut) + p.node.data.slice(p.offset);
                    caretAt(p.node, cut);
                    changed = true;
                } else if (op === 'del' && p.node.nodeType === 3 && p.offset < p.node.data.length) {
                    var stop = p.offset + 1;
                    var hi = p.node.data.charCodeAt(p.offset);
                    if (hi >= 0xD800 && hi <= 0xDBFF) stop++;
                    p.node.data = p.node.data.slice(0, p.offset) + p.node.data.slice(stop);
                    caretAt(p.node, p.offset);
                    changed = true;
                } else {
                    leaf = op === 'back' ? leafBefore(host, p) : leafAfter(host, p);
                    if (leaf && leaf.nodeType === 3) {
                        if (op === 'back') {
                            leaf.data = leaf.data.slice(0, -1);
                            caretAt(leaf, leaf.data.length);
                        } else {
                            leaf.data = leaf.data.slice(1);
                            caretAt(leaf, 0);
                        }
                        changed = true;
                    } else if (leaf) {
                        var parent = leaf.parentNode, at = childIndex(parent, leaf);
                        parent.removeChild(leaf);
                        if (p.node.nodeType !== 3) caretAt(parent, at);
                        changed = true;
                    }
                }
            }
        }
        if (!changed) return false;
        var ev = make('InputEvent', 'input', { bubbles: true, composed: true, view: g, data: data, inputType: inputType });
        trust(ev);
        dispatchTo(host, ev);
        return true;
    };
    // The selection as the engine last heard it changed: null when it did
    // not, else '' (none) or "anchorId anchorOffset focusId focusOffset".
    __rk.takeSelection = function () {
        var key = selKey();
        if (key === SELN.sent) return null;
        SELN.sent = key;
        return key;
    };
