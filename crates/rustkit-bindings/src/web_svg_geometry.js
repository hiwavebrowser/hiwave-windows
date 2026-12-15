// SVGGraphicsElement.getBBox and SVGGeometryElement.getTotalLength /
// getPointAtLength (SVG 2 §4.6.3, §9.9; STR-8). The numbers are
// svg_geometry.rs's; this layer reads a shape's attributes, and for a
// container (`g`, `svg`) unions its children's boxes, each through the
// child's own `transform`.
//
// Not here yet: `text` (its box is the glyphs'), `use`, `image`, nested
// `svg` viewports, percentages and units in lengths, and `pathLength`.
(function (g) {
    var geometry = g.__rustkit_svg_geometry;
    delete g.__rustkit_svg_geometry;
    var Graphics = g.SVGGraphicsElement, Geometry = g.SVGGeometryElement;
    if (typeof geometry !== 'function' || !Graphics || !Geometry) return;
    var SVG_NS = 'http://www.w3.org/2000/svg';

    function illegal() { throw new TypeError('Illegal constructor'); }
    function valueType(name, fields) {
        var ctor = function () { illegal(); };
        Object.defineProperty(ctor, 'name', { value: name });
        Object.defineProperty(ctor.prototype, Symbol.toStringTag, { value: name });
        if (g[name] === undefined) Object.defineProperty(g, name, { value: ctor, writable: true, configurable: true });
        return function (values) {
            var o = Object.create(ctor.prototype);
            fields.forEach(function (f, i) { o[f] = values[i]; });
            return o;
        };
    }
    var makeRect = valueType('SVGRect', ['x', 'y', 'width', 'height']);
    // An SVGRect's fields are `float` (Chrome for Testing 148 reads 5.4 back as 5.400000095367432).
    function rect(values) {
        return makeRect(values.map(function (v) { return typeof v === 'number' ? Math.fround(v) : v; }));
    }
    var point = valueType('SVGPoint', ['x', 'y']);

    // An absent or unreadable attribute is written `x`: the default.
    function numbers(el, names) {
        return names.map(function (name) {
            var n = parseFloat(el.getAttribute(name));
            return isFinite(n) ? String(n) : 'x';
        }).join(' ');
    }
    var SPEC = {
        path: function (el) { return el.getAttribute('d') || ''; },
        polyline: function (el) { return el.getAttribute('points') || ''; },
        polygon: function (el) { return el.getAttribute('points') || ''; },
        rect: function (el) { return numbers(el, ['x', 'y', 'width', 'height', 'rx', 'ry']); },
        circle: function (el) { return numbers(el, ['cx', 'cy', 'r']); },
        ellipse: function (el) { return numbers(el, ['cx', 'cy', 'rx', 'ry']); },
        line: function (el) { return numbers(el, ['x1', 'y1', 'x2', 'y2']); }
    };
    function measure(el, at) {
        var kind = el.localName, spec = SPEC[kind];
        if (!spec) return null;
        return JSON.parse(geometry(kind, spec(el), at === undefined ? 0 : at));
    }

    // A `transform` attribute as [a, b, c, d, e, f].
    function multiply(m, n) {
        return [m[0] * n[0] + m[2] * n[1], m[1] * n[0] + m[3] * n[1],
                m[0] * n[2] + m[2] * n[3], m[1] * n[2] + m[3] * n[3],
                m[0] * n[4] + m[2] * n[5] + m[4], m[1] * n[4] + m[3] * n[5] + m[5]];
    }
    function transformOf(el) {
        var text = el.getAttribute('transform'), m = [1, 0, 0, 1, 0, 0];
        if (!text) return null;
        var re = /(matrix|translate|scale|rotate|skewX|skewY)\s*\(([^)]*)\)/g, hit;
        while ((hit = re.exec(text))) {
            var a = hit[2].split(/[\s,]+/).filter(function (s) { return s !== ''; }).map(Number);
            if (a.some(function (n) { return !isFinite(n); })) return null;
            var t = null, r;
            switch (hit[1]) {
                case 'matrix': if (a.length === 6) t = a; break;
                case 'translate': if (a.length >= 1) t = [1, 0, 0, 1, a[0], a.length > 1 ? a[1] : 0]; break;
                case 'scale': if (a.length >= 1) t = [a[0], 0, 0, a.length > 1 ? a[1] : a[0], 0, 0]; break;
                case 'rotate':
                    if (a.length >= 1) {
                        r = a[0] * Math.PI / 180;
                        t = [Math.cos(r), Math.sin(r), -Math.sin(r), Math.cos(r), 0, 0];
                        if (a.length >= 3) t = multiply(multiply([1, 0, 0, 1, a[1], a[2]], t), [1, 0, 0, 1, -a[1], -a[2]]);
                    }
                    break;
                case 'skewX': if (a.length === 1) t = [1, 0, Math.tan(a[0] * Math.PI / 180), 1, 0, 0]; break;
                case 'skewY': if (a.length === 1) t = [1, Math.tan(a[0] * Math.PI / 180), 0, 1, 0, 0]; break;
            }
            if (!t) return null;
            m = multiply(m, t);
        }
        return m;
    }

    // [x, y, width, height] in the element's own user space, or null when
    // it has nothing to measure.
    // One call's boxes, by element: a target that nested uses reach by many paths (each group
    // holding two uses of the next) is measured once per call, not once per path (#1835 R2).
    var MEMO = null, OUTER = null;
    function boxOf(el) {
        var top = MEMO === null;
        if (top) { MEMO = new NewWeakMap(); DISPLAY_NONE = new NewWeakMap(); OUTER = el; }
        try {
            var hit = mapGet(MEMO, el);
            if (hit) return hit.box;
            var box = el.localName === 'use' ? useBox(el) : boxOfElement(el);
            mapSet(MEMO, el, { box: box });
            return box;
        } finally {
            if (top) { MEMO = null; DISPLAY_NONE = null; OUTER = null; }
        }
    }
    function boxOfElement(el) {
        var own = measure(el);
        if (own) return (el.localName === 'path' || el.localName === 'polyline' || el.localName === 'polygon') &&
            own[2] === 0 && own[3] === 0 && own[4] === 0 ? null : own.slice(0, 4);
        return boxOfChildren(el);
    }
    // The box around an element's graphics children, each under its own transform.
    function boxOfChildren(el) {
        var x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
        var kids = el.children;
        for (var i = 0; i < kids.length; i++) {
            var kid = kids[i];
            if (kid.namespaceURI !== SVG_NS || !(kid instanceof Graphics) || kid.localName === 'defs') continue;
            // A `display: none` child draws nothing and adds nothing (#1835 R1, o_desc_none).
            if (displayNone(kid)) continue;
            var b = boxOf(kid);
            if (!b) continue;
            var m = localMatrix(kid);
            var corners = [[b[0], b[1]], [b[0] + b[2], b[1]], [b[0], b[1] + b[3]], [b[0] + b[2], b[1] + b[3]]];
            corners.forEach(function (c) {
                var x = m ? m[0] * c[0] + m[2] * c[1] + m[4] : c[0];
                var y = m ? m[1] * c[0] + m[3] * c[1] + m[5] : c[1];
                x0 = Math.min(x0, x); y0 = Math.min(y0, y); x1 = Math.max(x1, x); y1 = Math.max(y1, y);
            });
        }
        return x0 === Infinity ? null : [x0, y0, x1 - x0, y1 - y0];
    }
    // `box` through matrix `m`: the box around its four corners.
    function mapBox(m, b) {
        var x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
        [[b[0], b[1]], [b[0] + b[2], b[1]], [b[0], b[1] + b[3]], [b[0] + b[2], b[1] + b[3]]].forEach(function (c) {
            var x = m[0] * c[0] + m[2] * c[1] + m[4], y = m[1] * c[0] + m[3] * c[1] + m[5];
            x0 = Math.min(x0, x); y0 = Math.min(y0, y); x1 = Math.max(x1, x); y1 = Math.max(y1, y);
        });
        return [x0, y0, x1 - x0, y1 - y0];
    }
    // C2X-SVG-USE-BOX: a `<use>`'s box is its target's as instantiated (SVG 2 §5.6.2): the target
    // under its own `transform`; a `<symbol>` (or `<svg>`) target through its viewBox in a viewport
    // of the use's width and height, else the target's own, else 100% of the nearest viewport's (a
    // zero size leaves the viewBox unmapped); then moved by the use's x and y (a percentage of the
    // nearest viewport's). The use's own `transform` is `localMatrix`'s, as for any element, so
    // getBBox leaves it out and getBoundingClientRect counts it (Chrome for Testing 148,
    // docs/diagnostics/2026-12-10/svg_use_box_cft148.txt). A missing target, or one that leads
    // back to a use being measured, has no box.
    var USING = [];
    function useTarget(use) {
        var ref = use.getAttribute('href') || use.getAttributeNS('http://www.w3.org/1999/xlink', 'href') || '';
        if (ref.charAt(0) !== '#' || ref.length < 2) return null;
        var root = use.getRootNode ? use.getRootNode() : use.ownerDocument;
        var scope = root && typeof root.getElementById === 'function' ? root : use.ownerDocument;
        var t = scope ? scope.getElementById(ref.slice(1)) : null;
        return isSvg(t) ? t : null;
    }
    // The size percentages on a use resolve against: the nearest viewport's viewBox, else its size.
    function useViewport(use) {
        var owner = ownerSvg(use);
        if (!owner) return [0, 0];
        var vb = (owner.getAttribute('viewBox') || '').split(/[\s,]+/).filter(function (s) { return s !== ''; }).map(Number);
        return vb.length === 4 && vb[2] > 0 && vb[3] > 0 ? [vb[2], vb[3]] : viewportSize(owner);
    }
    // CSS absolute units and font-relative ones in px (= user units); `NaN` for anything else.
    var UNIT_PX = { '': 1, px: 1, pt: 4 / 3, pc: 16, 'in': 96, cm: 96 / 2.54, mm: 96 / 25.4, q: 96 / 101.6 };
    // The element's font size; an SVG descendant without a computed one of its own here takes the
    // nearest ancestor's (it inherits).
    function fontSizeOf(el) {
        for (var n = el; n && n.nodeType === 1; n = n.parentNode) {
            var cs = typeof g.getComputedStyle === 'function' ? g.getComputedStyle(n) : null;
            var px = cs ? parseFloat(cs.fontSize) : NaN;
            if (isFinite(px)) return px;
        }
        return 16;
    }
    // A length attribute's value in user units (`whole` for 100%); `NaN` when it is not a length.
    function parseLength(el, v, whole) {
        var m = /^([+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?)\s*([a-z]*|%)$/i.exec(v);
        if (!m) return NaN;
        var n = parseFloat(m[1]), unit = m[2].toLowerCase();
        if (unit === '%') return whole * n / 100;
        if (unit === 'em') return n * fontSizeOf(el);
        if (unit === 'rem') return n * fontSizeOf(el.ownerDocument && el.ownerDocument.documentElement);
        return UNIT_PX.hasOwnProperty(unit) ? n * UNIT_PX[unit] : NaN;
    }
    // A length attribute in user units, or `fallback` when it is absent or not a length.
    function lengthOf(el, name, whole, fallback) {
        var v = (el.getAttribute(name) || '').trim();
        if (v === '') return fallback;
        var n = parseLength(el, v, whole);
        return isFinite(n) ? n : fallback;
    }
    // The size a `<use>`'s symbol or svg target is laid out in, one axis (Chrome for Testing 148):
    // the use's own value; else the target's (`auto` is 100% of the use's viewport); a negative
    // value, or an `auto` or invalid one on the use, is 0, which leaves the viewBox unmapped.
    function instanceSize(use, target, name, whole) {
        var u = (use.getAttribute(name) || '').trim();
        if (u !== '') {
            var n = parseLength(use, u, whole);
            return isFinite(n) && n >= 0 ? n : 0;
        }
        var t = (target.getAttribute(name) || '').trim();
        if (t === '' || t === 'auto') return whole;
        var own = parseLength(target, t, whole);
        return !isFinite(own) ? whole : own < 0 ? 0 : own;
    }
    // Kept per call with the boxes (`MEMO`): getComputedStyle is the dearest step of a
    // measurement, and nested reuse asks of one element as a child, a use and a target.
    var DISPLAY_NONE = null;
    function displayNone(el) {
        if (DISPLAY_NONE) {
            var hit = mapGet(DISPLAY_NONE, el);
            if (hit !== undefined) return hit;
        }
        var none = typeof g.getComputedStyle === 'function' && g.getComputedStyle(el).display === 'none';
        if (DISPLAY_NONE) mapSet(DISPLAY_NONE, el, none);
        return none;
    }
    // Not rendered: the element or an ancestor is `display: none`.
    function unrendered(el) {
        for (var n = el; n && n.nodeType === 1; n = n.parentNode) if (displayNone(n)) return true;
        return false;
    }
    // What getBBox of the measured element itself asks (Chrome for Testing 148): it has no box when
    // it is `display: none` or its outermost `<svg>` is not rendered (no SVG layout at all); a
    // `display: none` group between them leaves the geometry (o_anc_none), unlike the client rect.
    function outerUnrendered(el) {
        if (displayNone(el)) return true;
        var root = null;
        for (var n = el.parentNode; isSvg(n); n = n.parentNode) if (n.localName === 'svg') root = n;
        return !!root && unrendered(root);
    }
    function useBox(use) {
        var target = useTarget(use);
        if (!target || USING.indexOf(target) >= 0 || USING.indexOf(use) >= 0) return null;
        // A use that is not rendered, or whose target is `display: none`, draws nothing (#1835 R1).
        // Only the element being measured looks at its ancestors: a use reached inside a symbol is
        // measured as the copy under the outer use, so the hidden sprite the symbol sits in does
        // not matter, only the use's and its target's own display (#1835 R2).
        if ((use === OUTER ? outerUnrendered(use) : displayNone(use)) || displayNone(target)) return null;
        USING.push(use);
        try {
            var b, kind = target.localName, whole = useViewport(use);
            if (kind === 'symbol' || kind === 'svg') {
                var kids = null;
                USING.push(target);
                try {
                    kids = boxOfChildren(target);
                } finally { USING.pop(); }
                if (!kids) return null;
                var size = [instanceSize(use, target, 'width', whole[0]), instanceSize(use, target, 'height', whole[1])];
                b = mapBox(viewBoxMatrix(target, size), kids);
            } else {
                var own = boxOf(target);
                if (!own) return null;
                var t = transformOf(target);
                b = t ? mapBox(t, own) : own;
            }
            return [b[0] + lengthOf(use, 'x', whole[0], 0), b[1] + lengthOf(use, 'y', whole[1], 0), b[2], b[3]];
        } finally { USING.pop(); }
    }

    function method(proto, name, fn) {
        Object.defineProperty(proto, name, { value: fn, writable: true, configurable: true, enumerable: true });
    }
    function own(self, C) {
        if (!(self instanceof C)) throw new TypeError('Illegal invocation');
        return self;
    }
    method(Graphics.prototype, 'getBBox', function getBBox() {
        return rect(boxOf(own(this, Graphics)) || [0, 0, 0, 0]);
    });
    method(Geometry.prototype, 'getTotalLength', function getTotalLength() {
        var m = measure(own(this, Geometry));
        return m ? m[4] : 0;
    });
    method(Geometry.prototype, 'getPointAtLength', function getPointAtLength(distance) {
        own(this, Geometry);
        if (arguments.length < 1) {
            throw new TypeError("Failed to execute 'getPointAtLength' on 'SVGGeometryElement': 1 argument required, but only 0 present.");
        }
        var at = Number(distance);
        if (!isFinite(at)) {
            throw new TypeError("Failed to execute 'getPointAtLength' on 'SVGGeometryElement': The provided float value is non-finite.");
        }
        var m = measure(this, at);
        return point(m ? [m[5], m[6]] : [0, 0]);
    });

    // ---- SVG2: where an SVG element is on the page, for script.
    //
    // An SVG shape has no layout box of its own here (the `<svg>` is one
    // replaced box), so its geometry for script is built from the same
    // attributes: its box in its own user space (`boxOf`), carried to the
    // page through every transform between it and the outermost `<svg>`
    // (`transform` attributes, each `<svg>`'s viewBox, a nested `<svg>`'s
    // x and y) and that `<svg>`'s own client rect.
    //
    // Not here: `transform` set from CSS, CSS `fill` / `stroke` /
    // `pointer-events` (the attributes are read, inherited through the
    // ancestors), `text`, `use`, clip paths and masks in hit testing.
    var IDENTITY = [1, 0, 0, 1, 0, 0];
    var elementRect = g.Element.prototype.getBoundingClientRect;
    function isSvg(n) { return !!n && n.nodeType === 1 && n.namespaceURI === SVG_NS; }
    function ownerSvg(el) {
        for (var n = el.parentNode; isSvg(n); n = n.parentNode) if (n.localName === 'svg') return n;
        return null;
    }
    function number(el, name, fallback) {
        var v = parseFloat(el.getAttribute(name));
        return isFinite(v) ? v : fallback;
    }
    // The size of the viewport an `<svg>` establishes: the outermost one's
    // box on the page, a nested one's `width` and `height`.
    function viewportSize(svg) {
        var outer = ownerSvg(svg);
        if (!outer) { var r = elementRect.call(svg); return [r.width, r.height]; }
        var parent = viewportSize(outer);
        return [number(svg, 'width', parent[0]), number(svg, 'height', parent[1])];
    }
    // viewBox and preserveAspectRatio as a matrix (SVG 2 §8.2).
    // `size`: the viewport's, when it is not the element's own (a `<use>`'s symbol).
    function viewBoxMatrix(svg, size) {
        var vb = (svg.getAttribute('viewBox') || '').split(/[\s,]+/).filter(function (s) { return s !== ''; }).map(Number);
        if (vb.length !== 4 || !(vb[2] > 0) || !(vb[3] > 0)) return IDENTITY;
        size = size || viewportSize(svg);
        var w = size[0], h = size[1];
        if (!(w > 0) || !(h > 0)) return IDENTITY;
        var par = (svg.getAttribute('preserveAspectRatio') || 'xMidYMid meet').trim().split(/\s+/);
        var sx = w / vb[2], sy = h / vb[3], align = par[0];
        if (align === 'none') return [sx, 0, 0, sy, -vb[0] * sx, -vb[1] * sy];
        var s = par[1] === 'slice' ? Math.max(sx, sy) : Math.min(sx, sy);
        var tx = /xMid/.test(align) ? (w - vb[2] * s) / 2 : /xMax/.test(align) ? w - vb[2] * s : 0;
        var ty = /YMid/.test(align) ? (h - vb[3] * s) / 2 : /YMax/.test(align) ? h - vb[3] * s : 0;
        return [s, 0, 0, s, tx - vb[0] * s, ty - vb[1] * s];
    }
    // What an element does to the coordinates of what is in it.
    function localMatrix(el) {
        if (el.localName === 'svg') {
            var m = viewBoxMatrix(el);
            return ownerSvg(el) ? multiply([1, 0, 0, 1, number(el, 'x', 0), number(el, 'y', 0)], m) : m;
        }
        return transformOf(el) || IDENTITY;
    }
    // SVG 2 §4.6.3 getCTM: from the element's user space to its nearest
    // viewport element's (an outermost `<svg>`: its own viewBox).
    function ctm(el) {
        var chain = [el];
        if (el.localName !== 'svg' || ownerSvg(el)) {
            for (var n = el.parentNode; isSvg(n); n = n.parentNode) {
                chain.push(n);
                if (n.localName === 'svg') break;
            }
        }
        var m = IDENTITY;
        for (var i = chain.length - 1; i >= 0; i--) m = multiply(m, localMatrix(chain[i]));
        return m;
    }
    // getScreenCTM: to client coordinates. Null outside an `<svg>`.
    function screenCtm(el) {
        var chain = [];
        for (var n = el; isSvg(n); n = n.parentNode) chain.push(n);
        var root = chain[chain.length - 1];
        if (!root || root.localName !== 'svg') return null;
        var r = elementRect.call(root);
        var m = [1, 0, 0, 1, r.left + (root.clientLeft || 0), r.top + (root.clientTop || 0)];
        for (var i = chain.length - 1; i >= 0; i--) m = multiply(m, localMatrix(chain[i]));
        return m;
    }
    function invert(m) {
        var det = m[0] * m[3] - m[1] * m[2];
        if (!det || !isFinite(det)) return null;
        return [m[3] / det, -m[1] / det, -m[2] / det, m[0] / det,
                (m[2] * m[5] - m[3] * m[4]) / det, (m[1] * m[4] - m[0] * m[5]) / det];
    }

    // SVGMatrix (SVG 1.1 §7.11; Chrome for Testing 148 still answers one
    // from getCTM, not a DOMMatrix): six numbers and the operations d3 and
    // charting code call on them.
    function SVGMatrix() { illegal(); }
    Object.defineProperty(SVGMatrix.prototype, Symbol.toStringTag, { value: 'SVGMatrix' });
    if (g.SVGMatrix === undefined) Object.defineProperty(g, 'SVGMatrix', { value: SVGMatrix, writable: true, configurable: true });
    var FIELDS = ['a', 'b', 'c', 'd', 'e', 'f'];
    function matrix(m) {
        var o = Object.create(SVGMatrix.prototype);
        FIELDS.forEach(function (k, i) { o[k] = m[i]; });
        return o;
    }
    function values(m) {
        if (m === null || typeof m !== 'object') throw new TypeError("parameter 1 is not of type 'SVGMatrix'.");
        return FIELDS.map(function (k) { return Number(m[k]); });
    }
    function turned(self, by) { return matrix(multiply(values(self), by)); }
    var OPERATIONS = {
        multiply: function (other) { return turned(this, values(other)); },
        inverse: function () {
            var inv = invert(values(this));
            if (!inv) throw new g.DOMException("Failed to execute 'inverse' on 'SVGMatrix': The matrix is not invertible.", 'InvalidStateError');
            return matrix(inv);
        },
        translate: function (x, y) { return turned(this, [1, 0, 0, 1, Number(x), Number(y)]); },
        scale: function (s) { return turned(this, [Number(s), 0, 0, Number(s), 0, 0]); },
        scaleNonUniform: function (sx, sy) { return turned(this, [Number(sx), 0, 0, Number(sy), 0, 0]); },
        rotate: function (deg) { var r = Number(deg) * Math.PI / 180; return turned(this, [Math.cos(r), Math.sin(r), -Math.sin(r), Math.cos(r), 0, 0]); },
        flipX: function () { return turned(this, [-1, 0, 0, 1, 0, 0]); },
        flipY: function () { return turned(this, [1, 0, 0, -1, 0, 0]); },
        skewX: function (deg) { return turned(this, [1, 0, Math.tan(Number(deg) * Math.PI / 180), 1, 0, 0]); },
        skewY: function (deg) { return turned(this, [1, Math.tan(Number(deg) * Math.PI / 180), 0, 1, 0, 0]); }
    };
    Object.keys(OPERATIONS).forEach(function (name) { method(SVGMatrix.prototype, name, OPERATIONS[name]); });
    method(g.SVGPoint.prototype, 'matrixTransform', function matrixTransform(m) {
        var v = values(m), x = Number(this.x), y = Number(this.y);
        return point([v[0] * x + v[2] * y + v[4], v[1] * x + v[3] * y + v[5]]);
    });

    method(Graphics.prototype, 'getCTM', function getCTM() {
        own(this, Graphics);
        return screenCtm(this) ? matrix(ctm(this)) : null;
    });
    method(Graphics.prototype, 'getScreenCTM', function getScreenCTM() {
        var m = screenCtm(own(this, Graphics));
        return m ? matrix(m) : null;
    });
    var SVGSVG = g.SVGSVGElement;
    if (SVGSVG) {
        method(SVGSVG.prototype, 'createSVGPoint', function createSVGPoint() { return point([0, 0]); });
        method(SVGSVG.prototype, 'createSVGMatrix', function createSVGMatrix() { return matrix(IDENTITY); });
        method(SVGSVG.prototype, 'createSVGRect', function createSVGRect() { return rect([0, 0, 0, 0]); });
    }

    // ---- The transform DOM (SVG 1.1 §7.14-7.17, as Chrome for Testing 148 ships it): SVGTransform,
    // SVGTransformList and SVGAnimatedTransformList behind `transform`, `gradientTransform` and
    // `patternTransform`. A transform is a record (type, angle, matrix, rotation centre) that wrappers
    // share: a list item made from a free transform shares its record, so changing either writes the
    // attribute back, as Chrome does; one already in a list (this one or another) is copied, and the
    // original stays where it was. A list reads its attribute again whenever the text changed under it,
    // and writes it back after each change.
    //
    // Records, lists and the per-element table outlive a call, so they inherit from nothing and hold their
    // items under explicit counts; every built-in these paths use, and the element's getAttribute and
    // setAttribute, are taken here, before any page script runs.
    var uncurry = Function.prototype.bind.bind(Function.prototype.call);
    var objCreate = Object.create, defineProp = Object.defineProperty;
    var getAttr = uncurry(g.Element.prototype.getAttribute), setAttr = uncurry(g.Element.prototype.setAttribute);
    var NewWeakMap = WeakMap, mapGet = uncurry(WeakMap.prototype.get), mapSet = uncurry(WeakMap.prototype.set);
    var reExec = uncurry(RegExp.prototype.exec), strCode = uncurry(String.prototype.charCodeAt);
    var strSlice = uncurry(String.prototype.slice);
    var toNumber = Number, finite = isFinite, cos = Math.cos, sin = Math.sin, tan = Math.tan, minOf = Math.min;
    var PI = Math.PI, TypeErr = TypeError, DOMExc = g.DOMException;
    function desc(value, enumerable) {
        var d = objCreate(null);
        d.value = value; d.enumerable = !!enumerable;
        return d;
    }
    var T = { UNKNOWN: 0, MATRIX: 1, TRANSLATE: 2, SCALE: 3, ROTATE: 4, SKEWX: 5, SKEWY: 6 };
    function SVGTransform() { illegal(); }
    Object.defineProperty(SVGTransform.prototype, Symbol.toStringTag, { value: 'SVGTransform' });
    if (g.SVGTransform === undefined) Object.defineProperty(g, 'SVGTransform', { value: SVGTransform, writable: true, configurable: true });
    Object.keys(T).forEach(function (k) {
        var d = { value: T[k], enumerable: true };
        Object.defineProperty(SVGTransform, 'SVG_TRANSFORM_' + k, d);
        Object.defineProperty(SVGTransform.prototype, 'SVG_TRANSFORM_' + k, d);
    });
    var T_MATRIX = T.MATRIX, T_TRANSLATE = T.TRANSLATE, T_SCALE = T.SCALE, T_ROTATE = T.ROTATE, T_SKEWX = T.SKEWX, T_SKEWY = T.SKEWY;
    var TRANSFORM_PROTO = SVGTransform.prototype, MATRIX_PROTO = SVGMatrix.prototype;
    var RECORD = new NewWeakMap();
    function six(a, b, c, d, e, f) {
        var m = objCreate(null);
        m[0] = a; m[1] = b; m[2] = c; m[3] = d; m[4] = e; m[5] = f;
        return m;
    }
    function times(m, n) {
        return six(m[0] * n[0] + m[2] * n[1], m[1] * n[0] + m[3] * n[1],
                   m[0] * n[2] + m[2] * n[3], m[1] * n[2] + m[3] * n[3],
                   m[0] * n[4] + m[2] * n[5] + m[4], m[1] * n[4] + m[3] * n[5] + m[5]);
    }
    function copySix(m) { return six(m[0], m[1], m[2], m[3], m[4], m[5]); }
    function record(type, angle, m, cx, cy) {
        var r = objCreate(null);
        r.type = type; r.angle = angle; r.m = m; r.cx = cx || 0; r.cy = cy || 0; r.list = null; r.wrapper = null;
        return r;
    }
    function copyRecord(r) { return record(r.type, r.angle, copySix(r.m), r.cx, r.cy); }
    function freshWrapper(rec) {
        var w = objCreate(TRANSFORM_PROTO);
        mapSet(RECORD, w, rec);
        return w;
    }
    function wrapperOf(rec) {
        if (!rec.wrapper) rec.wrapper = freshWrapper(rec);
        return rec.wrapper;
    }
    function recordOf(t, where) {
        var rec = t !== null && typeof t === 'object' ? mapGet(RECORD, t) : undefined;
        if (!rec) throw new TypeErr("Failed to execute '" + where + "' on 'SVGTransformList': parameter 1 is not of type 'SVGTransform'.");
        return rec;
    }
    function transformRecord(t) {
        var rec = t !== null && typeof t === 'object' ? mapGet(RECORD, t) : undefined;
        if (!rec) throw new TypeErr('Illegal invocation');
        return rec;
    }
    // A matrix argument's six numbers, read as the page's object answers them.
    function sixOf(mx) {
        if (mx === null || typeof mx !== 'object') throw new TypeErr("parameter 1 is not of type 'SVGMatrix'.");
        return six(toNumber(mx.a), toNumber(mx.b), toNumber(mx.c), toNumber(mx.d), toNumber(mx.e), toNumber(mx.f));
    }
    // A new SVGMatrix for page script holding `m`.
    function matrixValue(m) {
        var o = objCreate(MATRIX_PROTO);
        defineProp(o, 'a', field(m[0])); defineProp(o, 'b', field(m[1])); defineProp(o, 'c', field(m[2]));
        defineProp(o, 'd', field(m[3])); defineProp(o, 'e', field(m[4])); defineProp(o, 'f', field(m[5]));
        return o;
    }
    function field(v) {
        var d = objCreate(null);
        d.value = v; d.writable = true; d.enumerable = true; d.configurable = true;
        return d;
    }
    function rad(deg) { return deg * PI / 180; }
    function rotation(a, cx, cy) {
        var r = rad(a), m = six(cos(r), sin(r), -sin(r), cos(r), 0, 0);
        return cx || cy ? times(times(six(1, 0, 0, 1, cx, cy), m), six(1, 0, 0, 1, -cx, -cy)) : m;
    }
    function changed(rec) { if (rec.list) writeList(rec.list); }
    Object.defineProperty(SVGTransform.prototype, 'type', { get: function () { return transformRecord(this).type; }, enumerable: true, configurable: true });
    Object.defineProperty(SVGTransform.prototype, 'angle', { get: function () { return transformRecord(this).angle; }, enumerable: true, configurable: true });
    Object.defineProperty(SVGTransform.prototype, 'matrix', { get: function () { return matrixValue(transformRecord(this).m); }, enumerable: true, configurable: true });
    var SETTERS = {
        setMatrix: function (mx) { var r = transformRecord(this), m = sixOf(mx); r.type = T_MATRIX; r.angle = 0; r.m = m; r.cx = r.cy = 0; changed(r); },
        setTranslate: function (tx, ty) {
            var r = transformRecord(this), m = six(1, 0, 0, 1, toNumber(tx), toNumber(ty));
            r.type = T_TRANSLATE; r.angle = 0; r.m = m; r.cx = r.cy = 0; changed(r);
        },
        setScale: function (sx, sy) {
            var r = transformRecord(this), m = six(toNumber(sx), 0, 0, toNumber(sy), 0, 0);
            r.type = T_SCALE; r.angle = 0; r.m = m; r.cx = r.cy = 0; changed(r);
        },
        setRotate: function (a, cx, cy) {
            var r = transformRecord(this); a = toNumber(a); cx = toNumber(cx) || 0; cy = toNumber(cy) || 0;
            r.type = T_ROTATE; r.angle = a; r.m = rotation(a, cx, cy); r.cx = cx; r.cy = cy; changed(r);
        },
        setSkewX: function (a) { var r = transformRecord(this); a = toNumber(a); r.type = T_SKEWX; r.angle = a; r.m = six(1, 0, tan(rad(a)), 1, 0, 0); r.cx = r.cy = 0; changed(r); },
        setSkewY: function (a) { var r = transformRecord(this); a = toNumber(a); r.type = T_SKEWY; r.angle = a; r.m = six(1, tan(rad(a)), 0, 1, 0, 0); r.cx = r.cy = 0; changed(r); }
    };
    Object.keys(SETTERS).forEach(function (name) { method(SVGTransform.prototype, name, SETTERS[name]); });

    // One transform as the attribute writes it, the way Chrome serialises it (space-separated numbers).
    function serialize(rec) {
        var m = rec.m;
        switch (rec.type) {
            case T_TRANSLATE: return 'translate(' + m[4] + ' ' + m[5] + ')';
            case T_SCALE: return 'scale(' + m[0] + ' ' + m[3] + ')';
            case T_ROTATE: return rec.cx || rec.cy ? 'rotate(' + rec.angle + ' ' + rec.cx + ' ' + rec.cy + ')' : 'rotate(' + rec.angle + ')';
            case T_SKEWX: return 'skewX(' + rec.angle + ')';
            case T_SKEWY: return 'skewY(' + rec.angle + ')';
            default: return 'matrix(' + m[0] + ' ' + m[1] + ' ' + m[2] + ' ' + m[3] + ' ' + m[4] + ' ' + m[5] + ')';
        }
    }
    // A list of records: entries 0..n-1.
    function newItems() { var l = objCreate(null); l.n = 0; return l; }
    function itemsAdd(l, r) { l[l.n] = r; l.n = l.n + 1; }
    function itemsInsert(l, i, r) {
        for (var k = l.n; k > i; k--) l[k] = l[k - 1];
        l[i] = r; l.n = l.n + 1;
    }
    function itemsRemove(l, i) {
        var r = l[i];
        for (var k = i; k < l.n - 1; k++) l[k] = l[k + 1];
        l.n = l.n - 1; delete l[l.n];
        return r;
    }
    // The arguments of one function in the attribute, split at whitespace and commas, as numbers.
    function numbersIn(s) {
        var out = newItems(), start = -1, i, c;
        for (i = 0; i <= s.length; i++) {
            c = i < s.length ? strCode(s, i) : 32;
            var sep = c === 32 || c === 9 || c === 10 || c === 12 || c === 13 || c === 44;
            if (sep) {
                if (start >= 0) { itemsAdd(out, toNumber(strSlice(s, start, i))); start = -1; }
            } else if (start < 0) {
                start = i;
            }
        }
        return out;
    }
    // An attribute's text as records; an unreadable list is empty.
    function parseList(text) {
        var out = newItems(), re = /(matrix|translate|scale|rotate|skewX|skewY)\s*\(([^)]*)\)/g, hit;
        if (!text) return out;
        while ((hit = reExec(re, text))) {
            var a = numbersIn(hit[2]), n = a.n, rec = null;
            for (var k = 0; k < n; k++) if (!finite(a[k])) return newItems();
            switch (hit[1]) {
                case 'matrix': if (n === 6) rec = record(T_MATRIX, 0, six(a[0], a[1], a[2], a[3], a[4], a[5])); break;
                case 'translate': if (n === 1 || n === 2) rec = record(T_TRANSLATE, 0, six(1, 0, 0, 1, a[0], n > 1 ? a[1] : 0)); break;
                case 'scale': if (n === 1 || n === 2) rec = record(T_SCALE, 0, six(a[0], 0, 0, n > 1 ? a[1] : a[0], 0, 0)); break;
                case 'rotate':
                    if (n === 1 || n === 3) rec = record(T_ROTATE, a[0], rotation(a[0], n > 1 ? a[1] : 0, n > 1 ? a[2] : 0), n > 1 ? a[1] : 0, n > 1 ? a[2] : 0);
                    break;
                case 'skewX': if (n === 1) rec = record(T_SKEWX, a[0], six(1, 0, tan(rad(a[0])), 1, 0, 0)); break;
                case 'skewY': if (n === 1) rec = record(T_SKEWY, a[0], six(1, tan(rad(a[0])), 0, 1, 0, 0)); break;
            }
            if (!rec) return newItems();
            itemsAdd(out, rec);
        }
        return out;
    }

    function SVGTransformList() { illegal(); }
    Object.defineProperty(SVGTransformList.prototype, Symbol.toStringTag, { value: 'SVGTransformList' });
    if (g.SVGTransformList === undefined) Object.defineProperty(g, 'SVGTransformList', { value: SVGTransformList, writable: true, configurable: true });
    function SVGAnimatedTransformList() { illegal(); }
    Object.defineProperty(SVGAnimatedTransformList.prototype, Symbol.toStringTag, { value: 'SVGAnimatedTransformList' });
    if (g.SVGAnimatedTransformList === undefined) {
        Object.defineProperty(g, 'SVGAnimatedTransformList', { value: SVGAnimatedTransformList, writable: true, configurable: true });
    }
    var LIST_PROTO = SVGTransformList.prototype, ANIMATED_PROTO = SVGAnimatedTransformList.prototype;
    // An element's list for one attribute: its records, and the attribute text they were read from.
    function newList(el, attr) {
        var st = objCreate(null);
        st.el = el; st.attr = attr; st.items = newItems(); st.text = null;
        return st;
    }
    function detachAll(items, except) {
        for (var i = 0; i < items.n; i++) if (items[i] !== except) items[i].list = null;
    }
    function syncList(st) {
        var text = getAttr(st.el, st.attr);
        if (text === st.text) return;
        detachAll(st.items, null);
        st.items = parseList(text);
        for (var i = 0; i < st.items.n; i++) st.items[i].list = st;
        st.text = text;
    }
    function writeList(st) {
        var text = '', items = st.items;
        for (var i = 0; i < items.n; i++) text += (i ? ' ' : '') + serialize(items[i]);
        setAttr(st.el, st.attr, text);
        st.text = getAttr(st.el, st.attr);
    }
    // The record a list takes for `t`: its own when free, a copy when it is in a list (this one or another).
    function adopt(st, t, where) {
        var rec = recordOf(t, where);
        if (rec.list) rec = copyRecord(rec);
        rec.list = st;
        return rec;
    }
    var LIST_STATE = new NewWeakMap(), READ_ONLY = new NewWeakMap();
    function stateOf(list, where) {
        var st = list !== null && typeof list === 'object' ? mapGet(LIST_STATE, list) : undefined;
        if (!st) throw new TypeErr('Illegal invocation');
        if (where && mapGet(READ_ONLY, list)) {
            throw new DOMExc("Failed to execute '" + where + "' on 'SVGTransformList': The object is read-only.", 'NoModificationAllowedError');
        }
        syncList(st);
        return st;
    }
    function indexError(where, i, n) {
        return new DOMExc("Failed to execute '" + where + "' on 'SVGTransformList': The index provided (" + i +
            ") is greater than the maximum bound (" + n + ").", 'IndexSizeError');
    }
    ['numberOfItems', 'length'].forEach(function (name) {
        Object.defineProperty(SVGTransformList.prototype, name, {
            get: function () { return stateOf(this).items.n; }, enumerable: true, configurable: true
        });
    });
    var LIST_METHODS = {
        clear: function () {
            var st = stateOf(this, 'clear');
            detachAll(st.items, null); st.items = newItems(); writeList(st);
        },
        initialize: function (t) {
            var st = stateOf(this, 'initialize'), rec = adopt(st, t, 'initialize'), items = newItems();
            detachAll(st.items, rec);
            itemsAdd(items, rec); st.items = items; writeList(st);
            return freshWrapper(rec);
        },
        getItem: function (i) {
            var st = stateOf(this); i = toNumber(i) >>> 0;
            if (i >= st.items.n) throw indexError('getItem', i, st.items.n);
            return wrapperOf(st.items[i]);
        },
        insertItemBefore: function (t, i) {
            var st = stateOf(this, 'insertItemBefore'), rec = adopt(st, t, 'insertItemBefore');
            i = minOf(toNumber(i) >>> 0, st.items.n);
            itemsInsert(st.items, i, rec); writeList(st);
            return wrapperOf(rec);
        },
        replaceItem: function (t, i) {
            var st = stateOf(this, 'replaceItem'); i = toNumber(i) >>> 0;
            if (i >= st.items.n) throw indexError('replaceItem', i, st.items.n);
            var rec = adopt(st, t, 'replaceItem');
            st.items[i].list = null; st.items[i] = rec; writeList(st);
            return wrapperOf(rec);
        },
        removeItem: function (i) {
            var st = stateOf(this, 'removeItem'); i = toNumber(i) >>> 0;
            if (i >= st.items.n) throw indexError('removeItem', i, st.items.n);
            var rec = itemsRemove(st.items, i);
            rec.list = null; writeList(st);
            return wrapperOf(rec);
        },
        appendItem: function (t) {
            var st = stateOf(this, 'appendItem'), rec = adopt(st, t, 'appendItem');
            itemsAdd(st.items, rec); writeList(st);
            return wrapperOf(rec);
        },
        createSVGTransformFromMatrix: function (mx) { return freshWrapper(record(T_MATRIX, 0, sixOf(mx))); },
        // One matrix for the whole list. As Chrome does, the attribute text is left as it was.
        consolidate: function () {
            var st = stateOf(this, 'consolidate'), items = st.items;
            if (!items.n) return null;
            var m = six(1, 0, 0, 1, 0, 0);
            for (var i = 0; i < items.n; i++) m = times(m, items[i].m);
            detachAll(items, null);
            var rec = record(T_MATRIX, 0, m), one = newItems();
            rec.list = st; itemsAdd(one, rec); st.items = one;
            return wrapperOf(rec);
        }
    };
    Object.keys(LIST_METHODS).forEach(function (name) { method(SVGTransformList.prototype, name, LIST_METHODS[name]); });

    // `el.transform` / `gradientTransform` / `patternTransform`: one SVGAnimatedTransformList per element
    // and attribute, its baseVal the live list and its animVal a read-only view of the same items.
    var ANIMATED = new NewWeakMap();
    function animatedFor(el, attr) {
        var byAttr = mapGet(ANIMATED, el);
        if (!byAttr) { byAttr = objCreate(null); mapSet(ANIMATED, el, byAttr); }
        if (byAttr[attr]) return byAttr[attr];
        var st = newList(el, attr);
        var base = objCreate(LIST_PROTO), anim = objCreate(LIST_PROTO);
        mapSet(LIST_STATE, base, st); mapSet(LIST_STATE, anim, st); mapSet(READ_ONLY, anim, true);
        var a = objCreate(ANIMATED_PROTO);
        defineProp(a, 'baseVal', desc(base, true));
        defineProp(a, 'animVal', desc(anim, true));
        byAttr[attr] = a;
        return a;
    }
    function animatedAttribute(proto, name) {
        if (!proto) return;
        Object.defineProperty(proto, name, {
            get: function () { return animatedFor(this, name); }, enumerable: true, configurable: true
        });
    }
    animatedAttribute(Graphics.prototype, 'transform');
    animatedAttribute(g.SVGGradientElement && g.SVGGradientElement.prototype, 'gradientTransform');
    animatedAttribute(g.SVGPatternElement && g.SVGPatternElement.prototype, 'patternTransform');
    if (SVGSVG) {
        method(SVGSVG.prototype, 'createSVGTransform', function createSVGTransform() {
            return freshWrapper(record(T_MATRIX, 0, six(1, 0, 0, 1, 0, 0)));
        });
        method(SVGSVG.prototype, 'createSVGTransformFromMatrix', function createSVGTransformFromMatrix(mx) {
            return freshWrapper(record(T_MATRIX, 0, sixOf(mx)));
        });
    }
    ['ownerSVGElement', 'viewportElement'].forEach(function (name) {
        Object.defineProperty(g.SVGElement.prototype, name, {
            get: function () { return ownerSvg(this); }, enumerable: true, configurable: true
        });
    });

    // getBoundingClientRect of an element inside an `<svg>`: its box,
    // through getScreenCTM. The outermost `<svg>` keeps its layout box.
    function clientBox(el) {
        if (!(el instanceof Graphics) || (el.localName === 'svg' && !ownerSvg(el))) return null;
        // No box when it is not rendered (CSSOM View: 0,0 0x0; Chrome for Testing 148).
        if (unrendered(el)) {
            return typeof g.DOMRect === 'function' ? new g.DOMRect(0, 0, 0, 0)
                : { x: 0, y: 0, width: 0, height: 0, left: 0, top: 0, right: 0, bottom: 0 };
        }
        var m = screenCtm(el);
        if (!m) return null;
        var b = boxOf(el) || [0, 0, 0, 0];
        var x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
        [[b[0], b[1]], [b[0] + b[2], b[1]], [b[0], b[1] + b[3]], [b[0] + b[2], b[1] + b[3]]].forEach(function (c) {
            var x = m[0] * c[0] + m[2] * c[1] + m[4], y = m[1] * c[0] + m[3] * c[1] + m[5];
            x0 = Math.min(x0, x); y0 = Math.min(y0, y); x1 = Math.max(x1, x); y1 = Math.max(y1, y);
        });
        return typeof g.DOMRect === 'function' ? new g.DOMRect(x0, y0, x1 - x0, y1 - y0)
            : { x: x0, y: y0, width: x1 - x0, height: y1 - y0, left: x0, top: y0, right: x1, bottom: y1 };
    }
    method(g.SVGElement.prototype, 'getBoundingClientRect', function getBoundingClientRect() {
        return clientBox(this) || elementRect.call(this);
    });
    var elementRects = g.Element.prototype.getClientRects;
    method(g.SVGElement.prototype, 'getClientRects', function getClientRects() {
        var box = clientBox(this);
        return box ? [box] : elementRects.call(this);
    });
})(globalThis);
