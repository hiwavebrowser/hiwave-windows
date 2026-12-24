// XPath 1.0 over the DOM (DOM Level 3 XPath): document.evaluate / createExpression / createNSResolver,
// XPathEvaluator, XPathExpression, XPathResult. Pure JS over the node wrappers: an expression is parsed once into
// closures, node-sets are arrays in document order, and the order of a tree is read from one walk per evaluation.
// Stated limits: nodes the engine's parser inserts (not script) do not bump the DOM version, so an iterator walked
// across a parse is not invalidated; no namespace axis; no variables (`$x`); attribute nodes are the DOM's Attr objects; `lang()` reads
// only `xml:lang` (Chrome's answer for HTML pages); an iterator is invalidated by any write to the document (a DOM version counter, as Blink); the document reports.
(function (g) {
    var HOOKS = __rk.domHooks;
    if (g.XPathEvaluator || !g.Node || !g.Document) return;
    var XHTML = 'http://www.w3.org/1999/xhtml';

    function domError(message, name) {
        return typeof g.DOMException === 'function' ? new g.DOMException(message, name) : (function () { var e = new Error(message); e.name = name; return e; })();
    }
    function syntax(message) { return domError('Failed to execute \'evaluate\' on \'XPathEvaluator\': ' + message, 'SyntaxError'); }

    // ---- values: a node-set is an Array of nodes in document order; the rest are JS number, string and boolean.
    var isSet = Array.isArray;
    function textOf(n) {
        switch (n.nodeType) {
            case 9: return n.documentElement ? n.documentElement.textContent : '';
            case 1: case 11: return n.textContent;
            default: return n.nodeValue === null || n.nodeValue === undefined ? '' : String(n.nodeValue);
        }
    }
    function str(v) {
        if (isSet(v)) return v.length ? textOf(v[0]) : '';
        if (typeof v === 'number') return numToString(v);
        return String(v);
    }
    // Blink prints a number with six significant digits: exponent form (zeros kept) below 1e-6 and from 1e6 up.
    function numToString(x) {
        if (x !== x) return 'NaN';
        if (x === Infinity) return 'Infinity';
        if (x === -Infinity) return '-Infinity';
        if (x === 0) return '0';
        var t = x.toPrecision(6);
        return t.indexOf('e') < 0 && t.indexOf('.') >= 0 ? t.replace(/0+$/, '').replace(/\.$/, '') : t;
    }
    var NUM = /^[ \t\r\n]*-?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)[ \t\r\n]*$/;
    function strToNum(s) { return NUM.test(s) ? parseFloat(s) : NaN; }
    function num(v) {
        if (typeof v === 'number') return v;
        if (typeof v === 'boolean') return v ? 1 : 0;
        return strToNum(str(v));
    }
    function bool(v) {
        if (isSet(v)) return v.length > 0;
        if (typeof v === 'number') return v !== 0 && v === v;
        if (typeof v === 'string') return v.length > 0;
        return !!v;
    }

    // ---- document order. One walk of a tree numbers every node in it (an element, then its attributes, then its
    // children); the numbers live for one evaluation.
    function rootOf(n) {
        if (n.nodeType === 2) n = n.ownerElement || n;
        while (n.parentNode) n = n.parentNode;
        return n;
    }
    function Env() { this.orders = new Map(); }
    Env.prototype.ordinalOf = function (n) {
        var root = rootOf(n);
        var map = this.orders.get(root);
        if (!map) {
            map = new Map();
            var i = 0, x = root;
            for (;;) {
                map.set(x, i++);
                if (x.nodeType === 1 && x.attributes) {
                    var at = x.attributes;
                    for (var a = 0; a < at.length; a++) map.set(at[a], i++);
                }
                if (x.firstChild) { x = x.firstChild; continue; }
                while (x !== root && !x.nextSibling) x = x.parentNode;
                if (x === root) break;
                x = x.nextSibling;
            }
            this.orders.set(root, map);
        }
        var o = map.get(n);
        return o === undefined ? -1 : o;
    };
    Env.prototype.sorted = function (set) {
        if (set.length < 2) return set;
        var seen = new Set(), keyed = [];
        for (var i = 0; i < set.length; i++) {
            if (seen.has(set[i])) continue;
            seen.add(set[i]);
            keyed.push([this.ordinalOf(set[i]), set[i]]);
        }
        keyed.sort(function (a, b) { return a[0] - b[0]; });
        return keyed.map(function (k) { return k[1]; });
    };

    // ---- axes. Each yields the nodes in the axis's own order (reverse axes: nearest first).
    function attrsOf(n) { return n.nodeType === 1 ? Array.prototype.slice.call(n.attributes) : []; }
    function descendants(n, self, out) {
        if (self) out.push(n);
        var x = n.firstChild;
        while (x) {
            out.push(x);
            if (x.firstChild) { x = x.firstChild; continue; }
            while (x !== n && !x.nextSibling) x = x.parentNode;
            if (x === n) break;
            x = x.nextSibling;
        }
        return out;
    }
    function parentOf(n) { return n.nodeType === 2 ? n.ownerElement : n.parentNode; }
    var AXES = {
        'child': function (n) { var o = []; for (var c = n.firstChild; c; c = c.nextSibling) o.push(c); return o; },
        'descendant': function (n) { return descendants(n, false, []); },
        'descendant-or-self': function (n) { return descendants(n, true, []); },
        'parent': function (n) { var p = parentOf(n); return p ? [p] : []; },
        'ancestor': function (n) { var o = []; for (var p = parentOf(n); p; p = p.parentNode) o.push(p); return o; },
        'ancestor-or-self': function (n) { return [n].concat(AXES.ancestor(n)); },
        'following-sibling': function (n) { var o = []; if (n.nodeType === 2) return o; for (var s = n.nextSibling; s; s = s.nextSibling) o.push(s); return o; },
        'preceding-sibling': function (n) { var o = []; if (n.nodeType === 2) return o; for (var s = n.previousSibling; s; s = s.previousSibling) o.push(s); return o; },
        'following': function (n) {
            var o = [], x = n;
            if (n.nodeType === 2) { x = n.ownerElement; for (var c = x.firstChild; c; c = c.nextSibling) descendants(c, true, o); }
            for (; x; x = x.parentNode) {
                for (var s = x.nextSibling; s; s = s.nextSibling) descendants(s, true, o);
            }
            return o;
        },
        'preceding': function (n) {
            var o = [], x = n.nodeType === 2 ? n.ownerElement : n;
            for (; x; x = x.parentNode) {
                for (var s = x.previousSibling; s; s = s.previousSibling) {
                    var d = descendants(s, true, []);
                    for (var i = d.length - 1; i >= 0; i--) o.push(d[i]);
                }
            }
            return o;
        },
        'attribute': attrsOf,
        'self': function (n) { return [n]; }
    };
    var REVERSE = { 'ancestor': 1, 'ancestor-or-self': 1, 'preceding': 1, 'preceding-sibling': 1 };

    // ---- node tests
    function isHtmlDoc(n) { var d = n.nodeType === 9 ? n : n.ownerDocument; return !!d && d.contentType === 'text/html'; }
    function resolveNs(resolver, prefix) {
        if (!resolver) return null;
        if (typeof resolver === 'function') return resolver(prefix);
        if (typeof resolver.lookupNamespaceURI === 'function') return resolver.lookupNamespaceURI(prefix);
        return null;
    }
    function nameTest(prefix, local, principal, resolver) {
        var ns = null;
        if (prefix !== null) {
            ns = resolveNs(resolver, prefix);
            if (ns === null || ns === undefined || ns === '') {
                throw domError("Failed to execute 'evaluate' on 'XPathEvaluator': The string '" + prefix + ":" + local + "' contains an invalid prefix.", 'NamespaceError');
            }
        }
        var lower = local.toLowerCase();
        return function (n) {
            if (n.nodeType !== principal) return false;
            if (principal === 2) {
                if (local === '*') return true;
                return prefix === null ? n.localName === local && !n.namespaceURI : n.localName === local && n.namespaceURI === ns;
            }
            if (local !== '*') {
                var ln = n.localName;
                if (prefix === null) {
                    if (ln !== local && !(n.namespaceURI === XHTML && isHtmlDoc(n) && ln === lower)) return false;
                } else if (ln !== local) return false;
            }
            if (prefix === null) return !n.namespaceURI || n.namespaceURI === XHTML;
            return n.namespaceURI === ns;
        };
    }

    // ---- the parser: an expression becomes a closure (ctx, env) -> value; ctx is { n, pos, size }.
    var NCNAME = /^[A-Za-z_À-￿][A-Za-z0-9_.\-·À-￿]*/;
    var FUNCS = {
        'last': [0, 0], 'position': [0, 0], 'count': [1, 1], 'id': [1, 1], 'local-name': [0, 1], 'namespace-uri': [0, 1],
        'name': [0, 1], 'string': [0, 1], 'concat': [2, Infinity], 'starts-with': [2, 2], 'contains': [2, 2],
        'substring-before': [2, 2], 'substring-after': [2, 2], 'substring': [2, 3], 'string-length': [0, 1],
        'normalize-space': [0, 1], 'translate': [3, 3], 'boolean': [1, 1], 'not': [1, 1], 'true': [0, 0], 'false': [0, 0],
        'lang': [1, 1], 'number': [0, 1], 'sum': [1, 1], 'floor': [1, 1], 'ceiling': [1, 1], 'round': [1, 1]
    };
    var NODETYPES = { 'node': 1, 'text': 1, 'comment': 1, 'processing-instruction': 1 };

    function compile(src, resolver) {
        var s = String(src), i = 0;
        function fail() { throw syntax("The string '" + s + "' is not a valid XPath expression."); }
        function ws() { while (i < s.length && ' \t\r\n'.indexOf(s[i]) >= 0) i++; }
        function peek(t) { ws(); return s.substr(i, t.length) === t; }
        function eat(t) { if (peek(t)) { i += t.length; return true; } return false; }
        function expect(t) { if (!eat(t)) fail(); }
        function peekWord(w) {
            ws();
            if (s.substr(i, w.length) !== w) return false;
            var next = s[i + w.length];
            return !(next && /[A-Za-z0-9_.\-]/.test(next));
        }
        function name() {
            ws();
            var m = NCNAME.exec(s.slice(i));
            if (!m) return null;
            i += m[0].length;
            return m[0];
        }
        function bin(l, r, f) { return function (c, e) { return f(l(c, e), r(c, e), e); }; }

        function parseOr() {
            var l = parseAnd();
            while (peekWord('or')) { i += 2; l = bin(l, parseAnd(), function (a, b) { return bool(a) || bool(b); }); }
            return l;
        }
        function parseAnd() {
            var l = parseEq();
            while (peekWord('and')) { i += 3; l = bin(l, parseEq(), function (a, b) { return bool(a) && bool(b); }); }
            return l;
        }
        function parseEq() {
            var l = parseRel();
            for (;;) {
                var op = peek('!=') ? '!=' : (peek('=') ? '=' : null);
                if (!op) return l;
                i += op.length;
                l = bin(l, parseRel(), (function (o) { return function (a, b) { return compare(o, a, b); }; })(op));
            }
        }
        function parseRel() {
            var l = parseAdd();
            for (;;) {
                var op = peek('<=') ? '<=' : peek('>=') ? '>=' : peek('<') ? '<' : peek('>') ? '>' : null;
                if (!op) return l;
                i += op.length;
                l = bin(l, parseAdd(), (function (o) { return function (a, b) { return compare(o, a, b); }; })(op));
            }
        }
        function parseAdd() {
            var l = parseMul();
            for (;;) {
                ws();
                var op = s[i] === '+' ? '+' : s[i] === '-' ? '-' : null;
                if (!op) return l;
                i++;
                l = bin(l, parseMul(), (function (o) { return function (a, b) { return o === '+' ? num(a) + num(b) : num(a) - num(b); }; })(op));
            }
        }
        function parseMul() {
            var l = parseUnary();
            for (;;) {
                ws();
                var op = s[i] === '*' ? '*' : peekWord('div') ? 'div' : peekWord('mod') ? 'mod' : null;
                if (!op) return l;
                i += op.length;
                l = bin(l, parseUnary(), (function (o) {
                    return function (a, b) { var x = num(a), y = num(b); return o === '*' ? x * y : o === 'div' ? x / y : x % y; };
                })(op));
            }
        }
        function parseUnary() {
            ws();
            if (s[i] === '-') { i++; var v = parseUnary(); return function (c, e) { return -num(v(c, e)); }; }
            return parseUnion();
        }
        function parseUnion() {
            var l = parsePath();
            while (peek('|')) {
                i++;
                l = bin(l, parsePath(), function (x, y, e) {
                    if (!isSet(x) || !isSet(y)) throw new TypeError("The operands of '|' must be node sets.");
                    return e.sorted(x.concat(y));
                });
            }
            return l;
        }

        // PathExpr: an absolute or relative location path, or a filter expression with an optional path after it.
        function parsePath() {
            ws();
            if (s[i] === '/') {
                var dbl = s[i + 1] === '/';
                i += dbl ? 2 : 1;
                var steps = [];
                if (dbl) steps.push(descendantOrSelfStep());
                if (startsStep()) steps = steps.concat(parseSteps());
                else if (dbl) fail();
                return function (c, e) {
                    var r = rootOf(c.n);
                    return runSteps([r], steps, e);
                };
            }
            if (startsPrimary()) {
                var prim = parsePrimary();
                var preds = parsePredicates();
                var filt = preds.length ? function (c, e) {
                    var v = prim(c, e);
                    if (!isSet(v)) throw new TypeError('A predicate applies to a node set only.');
                    return applyPreds(v, preds, e);
                } : prim;
                if (peek('/')) {
                    var d2 = peek('//');
                    i += d2 ? 2 : 1;
                    var st = d2 ? [descendantOrSelfStep()] : [];
                    st = st.concat(parseSteps());
                    return function (c, e) {
                        var v = filt(c, e);
                        if (!isSet(v)) throw new TypeError('A path applies to a node set only.');
                        return runSteps(v, st, e);
                    };
                }
                return filt;
            }
            var rel = parseSteps();
            return function (c, e) { return runSteps([c.n], rel, e); };
        }
        function startsStep() {
            ws();
            var ch = s[i];
            return ch === '.' || ch === '@' || ch === '*' || (ch !== undefined && NCNAME.test(s.slice(i)));
        }
        function startsPrimary() {
            ws();
            var ch = s[i];
            if (ch === '(' || ch === '"' || ch === "'" || (ch >= '0' && ch <= '9') || (ch === '.' && s[i + 1] >= '0' && s[i + 1] <= '9')) return true;
            var m = NCNAME.exec(s.slice(i));
            if (!m) return false;
            var after = s.slice(i + m[0].length).replace(/^[ \t\r\n]+/, '');
            return after[0] === '(' && !NODETYPES[m[0]];
        }
        function descendantOrSelfStep() { return { axis: 'descendant-or-self', test: function () { return true; }, preds: [] }; }
        function parseSteps() {
            var steps = [parseStep()];
            for (;;) {
                ws();
                if (s.substr(i, 2) === '//') { i += 2; steps.push(descendantOrSelfStep()); steps.push(parseStep()); }
                else if (s[i] === '/') { i++; steps.push(parseStep()); }
                else return steps;
            }
        }
        function parseStep() {
            ws();
            if (s.substr(i, 2) === '..') { i += 2; return { axis: 'parent', test: function () { return true; }, preds: [] }; }
            if (s[i] === '.') { i++; return { axis: 'self', test: function () { return true; }, preds: [] }; }
            var axis = 'child';
            if (s[i] === '@') { i++; axis = 'attribute'; }
            else {
                var save = i, w = name();
                if (w !== null) {
                    ws();
                    if (s.substr(i, 2) === '::') {
                        if (!AXES[w]) fail();
                        i += 2; axis = w;
                    } else i = save;
                } else i = save;
            }
            var test = parseNodeTest(axis === 'attribute' ? 2 : 1);
            return { axis: axis, test: test, preds: parsePredicates() };
        }
        function parseNodeTest(principal) {
            ws();
            if (s[i] === '*') { i++; return nameTest(null, '*', principal, resolver); }
            var w = name();
            if (w === null) fail();
            ws();
            if (s[i] === '(' && NODETYPES[w]) {
                i++;
                ws();
                var target = null;
                if (w === 'processing-instruction' && (s[i] === '"' || s[i] === "'")) target = literal();
                expect(')');
                if (w === 'node') return function () { return true; };
                if (w === 'text') return function (n) { return n.nodeType === 3 || n.nodeType === 4; };
                if (w === 'comment') return function (n) { return n.nodeType === 8; };
                return function (n) { return n.nodeType === 7 && (target === null || n.target === target); };
            }
            if (s[i] === ':' && s[i + 1] !== ':') {
                i++;
                if (s[i] === '*') { i++; return nameTest(w, '*', principal, resolver); }
                var l = name();
                if (l === null) fail();
                return nameTest(w, l, principal, resolver);
            }
            return nameTest(null, w, principal, resolver);
        }
        function parsePredicates() {
            var preds = [];
            while (peek('[')) { i++; var e = parseOr(); expect(']'); preds.push(e); }
            return preds;
        }
        function literal() {
            var q = s[i++], end = s.indexOf(q, i);
            if (end < 0) fail();
            var v = s.slice(i, end);
            i = end + 1;
            return v;
        }
        function parsePrimary() {
            ws();
            var ch = s[i];
            if (ch === '(') { i++; var v = parseOr(); expect(')'); return v; }
            if (ch === '"' || ch === "'") { var lit = literal(); return function () { return lit; }; }
            if ((ch >= '0' && ch <= '9') || ch === '.') {
                var m = /^(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)/.exec(s.slice(i));
                if (!m) fail();
                i += m[0].length;
                var n = parseFloat(m[0]);
                return function () { return n; };
            }
            var fname = name();
            if (fname === null) fail();
            var spec = FUNCS[fname];
            expect('(');
            var args = [];
            if (!peek(')')) { args.push(parseOr()); while (eat(',')) args.push(parseOr()); }
            expect(')');
            if (!spec || args.length < spec[0] || args.length > spec[1]) fail();
            return functionCall(fname, args);
        }
        var top = parseOr();
        ws();
        if (i < s.length) fail();
        return top;
    }

    function applyPreds(nodes, preds, env) {
        for (var p = 0; p < preds.length; p++) {
            var out = [], size = nodes.length;
            for (var k = 0; k < size; k++) {
                var v = preds[p]({ n: nodes[k], pos: k + 1, size: size }, env);
                if (typeof v === 'number' ? v === k + 1 : bool(v)) out.push(nodes[k]);
            }
            nodes = out;
        }
        return nodes;
    }
    function runSteps(set, steps, env) {
        for (var si = 0; si < steps.length; si++) {
            var st = steps[si], next = [], axis = AXES[st.axis];
            for (var k = 0; k < set.length; k++) {
                var cand = axis(set[k]).filter(st.test);
                if (st.preds.length) cand = applyPreds(cand, st.preds, env);
                for (var j = 0; j < cand.length; j++) next.push(cand[j]);
            }
            set = env.sorted(next);
        }
        return set;
    }

    // ---- comparisons (XPath 1.0 §3.4)
    function compare(op, a, b) {
        var aset = isSet(a), bset = isSet(b);
        function cmp(x, y) {
            if (op === '=' || op === '!=') {
                var eq;
                if (typeof x === 'boolean' || typeof y === 'boolean') eq = bool(x) === bool(y);
                else if (typeof x === 'number' || typeof y === 'number') eq = num(x) === num(y);
                else eq = str(x) === str(y);
                return op === '=' ? eq : !eq;
            }
            var p = num(x), q = num(y);
            return op === '<' ? p < q : op === '<=' ? p <= q : op === '>' ? p > q : p >= q;
        }
        if (aset && bset) {
            for (var i = 0; i < a.length; i++) for (var j = 0; j < b.length; j++) {
                if (cmp(textOf(a[i]), textOf(b[j]))) return true;
            }
            return false;
        }
        if (aset || bset) {
            var set = aset ? a : b, other = aset ? b : a;
            if (typeof other === 'boolean') return aset ? cmp(set.length > 0, other) : cmp(other, set.length > 0);
            for (var k = 0; k < set.length; k++) {
                var sv = textOf(set[k]);
                var v = typeof other === 'number' ? num(sv) : sv;
                if (aset ? cmp(v, other) : cmp(other, v)) return true;
            }
            return false;
        }
        return cmp(a, b);
    }

    // ---- the core function library
    function nodeArg(args, c, e, fname) {
        if (!args.length) return c.n;
        var v = args[0](c, e);
        if (!isSet(v)) throw new TypeError('The argument of ' + fname + '() is not a node set.');
        return v.length ? v[0] : null;
    }
    function xround(x) { return x !== x || x === Infinity || x === -Infinity ? x : Math.floor(x + 0.5); }
    function functionCall(f, args) {
        function s(k, c, e) { return str(args[k](c, e)); }
        switch (f) {
            case 'last': return function (c) { return c.size; };
            case 'position': return function (c) { return c.pos; };
            case 'count': return function (c, e) { var v = args[0](c, e); if (!isSet(v)) throw new TypeError('count() needs a node set.'); return v.length; };
            case 'id': return function (c, e) {
                var v = args[0](c, e), ids = [];
                if (isSet(v)) v.forEach(function (n) { ids = ids.concat(textOf(n).split(/[ \t\r\n]+/)); });
                else ids = str(v).split(/[ \t\r\n]+/);
                var d = c.n.nodeType === 9 ? c.n : c.n.ownerDocument, out = [];
                ids.forEach(function (id) { if (id) { var el = d.getElementById(id); if (el) out.push(el); } });
                return e.sorted(out);
            };
            case 'local-name': return function (c, e) { var n = nodeArg(args, c, e, f); return !n ? '' : n.nodeType === 7 ? n.target : (n.nodeType === 1 || n.nodeType === 2) ? n.localName : ''; };
            case 'namespace-uri': return function (c, e) { var n = nodeArg(args, c, e, f); return n && (n.nodeType === 1 || n.nodeType === 2) && n.namespaceURI ? n.namespaceURI : ''; };
            case 'name': return function (c, e) {
                var n = nodeArg(args, c, e, f);
                if (!n) return '';
                if (n.nodeType === 7) return n.target;
                return n.nodeType === 1 || n.nodeType === 2 ? (n.nodeType === 2 ? n.name : n.localName) : '';
            };
            case 'string': return function (c, e) { return args.length ? s(0, c, e) : textOf(c.n); };
            case 'concat': return function (c, e) { var o = ''; for (var k = 0; k < args.length; k++) o += s(k, c, e); return o; };
            case 'starts-with': return function (c, e) { return s(0, c, e).indexOf(s(1, c, e)) === 0; };
            case 'contains': return function (c, e) { return s(0, c, e).indexOf(s(1, c, e)) >= 0; };
            case 'substring-before': return function (c, e) { var a = s(0, c, e), k = a.indexOf(s(1, c, e)); return k < 0 ? '' : a.slice(0, k); };
            case 'substring-after': return function (c, e) { var a = s(0, c, e), b = s(1, c, e), k = a.indexOf(b); return k < 0 ? '' : a.slice(k + b.length); };
            case 'substring': return function (c, e) {
                var a = s(0, c, e), from = xround(num(args[1](c, e)));
                var len = args.length > 2 ? xround(num(args[2](c, e))) : Infinity;
                if (from !== from || len !== len) return '';
                var end = from + len, o = '';
                for (var k = 0; k < a.length; k++) { var p = k + 1; if (p >= from && p < end) o += a[k]; }
                return o;
            };
            case 'string-length': return function (c, e) { return (args.length ? s(0, c, e) : textOf(c.n)).length; };
            case 'normalize-space': return function (c, e) { return (args.length ? s(0, c, e) : textOf(c.n)).replace(/[ \t\r\n]+/g, ' ').replace(/^ | $/g, ''); };
            case 'translate': return function (c, e) {
                var a = s(0, c, e), from = s(1, c, e), to = s(2, c, e), o = '';
                for (var k = 0; k < a.length; k++) { var x = from.indexOf(a[k]); if (x < 0) o += a[k]; else if (x < to.length) o += to[x]; }
                return o;
            };
            case 'boolean': return function (c, e) { return bool(args[0](c, e)); };
            case 'not': return function (c, e) { return !bool(args[0](c, e)); };
            case 'true': return function () { return true; };
            case 'false': return function () { return false; };
            case 'lang': return function (c, e) {
                var want = s(0, c, e).toLowerCase();
                for (var n = c.n.nodeType === 2 ? c.n.ownerElement : c.n; n && n.nodeType === 1; n = n.parentNode) {
                    var at = n.getAttribute('xml:lang');
                    if (at !== null) { var have = at.toLowerCase(); return have === want || have.indexOf(want + '-') === 0; }
                }
                return false;
            };
            case 'number': return function (c, e) { return args.length ? num(args[0](c, e)) : strToNum(textOf(c.n)); };
            case 'sum': return function (c, e) {
                var v = args[0](c, e);
                if (!isSet(v)) throw new TypeError('sum() needs a node set.');
                var t = 0;
                for (var k = 0; k < v.length; k++) t += strToNum(textOf(v[k]));
                return t;
            };
            case 'floor': return function (c, e) { return Math.floor(num(args[0](c, e))); };
            case 'ceiling': return function (c, e) { return Math.ceil(num(args[0](c, e))); };
            case 'round': return function (c, e) { return xround(num(args[0](c, e))); };
        }
    }

    // ---- results
    var T = { ANY_TYPE: 0, NUMBER_TYPE: 1, STRING_TYPE: 2, BOOLEAN_TYPE: 3, UNORDERED_NODE_ITERATOR_TYPE: 4,
              ORDERED_NODE_ITERATOR_TYPE: 5, UNORDERED_NODE_SNAPSHOT_TYPE: 6, ORDERED_NODE_SNAPSHOT_TYPE: 7,
              ANY_UNORDERED_NODE_TYPE: 8, FIRST_ORDERED_NODE_TYPE: 9 };
    var slots = new WeakMap();
    function XPathResult() { throw new TypeError('Illegal constructor'); }
    function XPathExpression() { throw new TypeError('Illegal constructor'); }
    function XPathEvaluator() {
        if (!new.target) throw new TypeError("Failed to construct 'XPathEvaluator': Please use the 'new' operator, this DOM object constructor cannot be called as a function.");
    }
    function slotOf(self) {
        var r = self !== null && typeof self === 'object' ? slots.get(self) : undefined;
        if (!r) throw new TypeError('Illegal invocation');
        return r;
    }
    function def(proto, name, get) { Object.defineProperty(proto, name, { get: get, enumerable: true, configurable: true }); }
    function meth(proto, name, fn) { Object.defineProperty(proto, name, { value: fn, writable: true, enumerable: true, configurable: true }); }
    Object.keys(T).forEach(function (k) {
        Object.defineProperty(XPathResult, k, { value: T[k], enumerable: true });
        Object.defineProperty(XPathResult.prototype, k, { value: T[k], enumerable: true });
    });
    var KINDS = { numberValue: 'a number', stringValue: 'a string', booleanValue: 'a boolean', singleNodeValue: 'a single node', snapshotLength: 'a snapshot' };
    function wrongType(what) { return new TypeError("Failed to read the '" + what + "' property from 'XPathResult': The result type is not " + KINDS[what] + "."); }
    def(XPathResult.prototype, 'resultType', function () { return slotOf(this).type; });
    def(XPathResult.prototype, 'numberValue', function () { var r = slotOf(this); if (r.type !== 1) throw wrongType('numberValue'); return r.value; });
    def(XPathResult.prototype, 'stringValue', function () { var r = slotOf(this); if (r.type !== 2) throw wrongType('stringValue'); return r.value; });
    def(XPathResult.prototype, 'booleanValue', function () { var r = slotOf(this); if (r.type !== 3) throw wrongType('booleanValue'); return r.value; });
    def(XPathResult.prototype, 'singleNodeValue', function () { var r = slotOf(this); if (r.type !== 8 && r.type !== 9) throw wrongType('singleNodeValue'); return r.nodes.length ? r.nodes[0] : null; });
    def(XPathResult.prototype, 'invalidIteratorState', function () { var r = slotOf(this); return (r.type === 4 || r.type === 5) && r.invalid(); });
    def(XPathResult.prototype, 'snapshotLength', function () { var r = slotOf(this); if (r.type !== 6 && r.type !== 7) throw wrongType('snapshotLength'); return r.nodes.length; });
    meth(XPathResult.prototype, 'iterateNext', function iterateNext() {
        var r = slotOf(this);
        if (r.type !== 4 && r.type !== 5) throw new TypeError("Failed to execute 'iterateNext' on 'XPathResult': The result type is not an iterator.");
        if (r.invalid()) throw domError("Failed to execute 'iterateNext' on 'XPathResult': The document has mutated since the result was returned.", 'InvalidStateError');
        return r.at < r.nodes.length ? r.nodes[r.at++] : null;
    });
    meth(XPathResult.prototype, 'snapshotItem', function snapshotItem(index) {
        var r = slotOf(this);
        if (arguments.length < 1) throw new TypeError("Failed to execute 'snapshotItem' on 'XPathResult': 1 argument required, but only 0 present.");
        if (r.type !== 6 && r.type !== 7) throw new TypeError("Failed to execute 'snapshotItem' on 'XPathResult': The result type is not a snapshot.");
        var k = Number(index) >>> 0;
        return k < r.nodes.length ? r.nodes[k] : null;
    });
    Object.defineProperty(XPathResult.prototype, Symbol.toStringTag, { value: 'XPathResult', configurable: true });
    Object.defineProperty(XPathExpression.prototype, Symbol.toStringTag, { value: 'XPathExpression', configurable: true });
    Object.defineProperty(XPathEvaluator.prototype, Symbol.toStringTag, { value: 'XPathEvaluator', configurable: true });

    // An iterator is invalid once the document has been written to (any tree, attribute or text write), as in Blink.
    function watch() {
        var version = HOOKS && HOOKS.version;
        if (typeof version !== 'function') return function () { return false; };
        var at = version();
        return function () { return version() !== at; };
    }
    function makeResult(value, type, ctxNode) {
        var t = type;
        if (t === 0 || t > 9) t = isSet(value) ? 4 : typeof value === 'number' ? 1 : typeof value === 'string' ? 2 : 3;
        var r = Object.create(XPathResult.prototype), rec = { type: t };
        if (t === 1) rec.value = num(value);
        else if (t === 2) rec.value = str(value);
        else if (t === 3) rec.value = bool(value);
        else {
            if (!isSet(value)) throw new TypeError("Failed to execute 'evaluate' on 'XPathExpression': The result is not a node set, and therefore cannot be converted to the desired type.");
            rec.nodes = value;
            if (t === 4 || t === 5) { rec.at = 0; rec.invalid = watch(); }
        }
        slots.set(r, rec);
        return r;
    }

    // ---- the expression object and its evaluators
    function createExpression(expr, resolver) {
        var e = Object.create(XPathExpression.prototype);
        slots.set(e, { fn: compile(expr, resolver) });
        return e;
    }
    function evaluateExpr(rec, ctx, type, who) {
        if (ctx === null || typeof ctx !== 'object' || !ctx.nodeType) {
            throw new TypeError("Failed to execute 'evaluate' on '" + who + "': parameter 2 is not of type 'Node'.");
        }
        var value = rec.fn({ n: ctx, pos: 1, size: 1 }, new Env());
        return makeResult(value, type === undefined || type === null ? 0 : Number(type) >>> 0, ctx);
    }
    meth(XPathExpression.prototype, 'evaluate', function evaluate(contextNode, type, result) {
        return evaluateExpr(slotOf(this), contextNode, type, 'XPathExpression');
    });
    meth(XPathEvaluator.prototype, 'createExpression', function createExpr(expression, resolver) {
        return createExpression(expression, resolver === undefined ? null : resolver);
    });
    meth(XPathEvaluator.prototype, 'createNSResolver', function createNSResolver(node) { return node; });
    meth(XPathEvaluator.prototype, 'evaluate', function evaluate(expression, contextNode, resolver, type, result) {
        return evaluateExpr(slotOf(createExpression(expression, resolver === undefined ? null : resolver)), contextNode, type, 'XPathEvaluator');
    });
    // The Document carries the same three (XPathEvaluatorBase).
    ['createExpression', 'createNSResolver', 'evaluate'].forEach(function (k) {
        var fn = XPathEvaluator.prototype[k];
        meth(g.Document.prototype, k, function () { return fn.apply(this, arguments); });
    });
    var exported = { XPathEvaluator: XPathEvaluator, XPathExpression: XPathExpression, XPathResult: XPathResult };
    Object.keys(exported).forEach(function (k) {
        Object.defineProperty(g, k, { value: exported[k], writable: true, configurable: true, enumerable: false });
    });
})(typeof globalThis === 'object' ? globalThis : this);
