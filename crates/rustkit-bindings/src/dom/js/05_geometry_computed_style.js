    // What web_animations.js drives the engine's animated-style layer
    // with, kept on the host object. write: the element's entries,
    // `[[property, value, composite], ...]`, or null for none. css: the
    // engine's CSS animations and transitions as of the last layout.
    // control: pause/play/cancel/finish one of them.
    __rk.animatedStyle = {
        write: function (el, entries) {
            var s = slotOf(el);
            N.animate(s.gen, s.id, entries ? JSON.stringify(entries) : null);
        },
        css: function () { return JSON.parse(N.cssAnimations()); },
        control: function (el, kind, id, op) { var s = slotOf(el); N.cssControl(s.gen, s.id, kind, id, op); },
        byId: function (id) { return wrap(id); }
    };
    function scrollOffset(axis) {
        var v = axis === 'x' ? (g.scrollX || g.pageXOffset) : (g.scrollY || g.pageYOffset);
        return finite(typeof v === 'number' ? v : 0);
    }
    // DOMRect is installed after this layer (web_interfaces.js), so it is
    // looked up when a rect is made. Edges are finite: a NaN here is what
    // `Number.parseInt(getComputedStyle(e).borderRadius) / 2` used to hand
    // to elementFromPoint.
    function rect(x, y, w, h) {
        x = finite(x); y = finite(y); w = finite(w); h = finite(h);
        return typeof g.DOMRect === 'function'
            ? new g.DOMRect(x, y, w, h)
            : { x: x, y: y, width: w, height: h, top: y, left: x, right: x + w, bottom: y + h };
    }
    Element.prototype.getBoundingClientRect = function () {
        var b = geom(this);
        if (!b) return rect(0, 0, 0, 0);
        return rect(b.x - scrollOffset('x'), b.y - scrollOffset('y'), b.rw, b.rh);
    };
    Element.prototype.getClientRects = function () {
        var b = geom(this);
        var out = b ? [rect(b.x - scrollOffset('x'), b.y - scrollOffset('y'), b.rw, b.rh)] : [];
        return out;
    };
    function round(v) { return Math.round(v); }
    getter(HTMLElement.prototype, 'offsetWidth', function () { return round(finite(info(this, 'offsetWidth'))); });
    getter(HTMLElement.prototype, 'offsetHeight', function () { return round(finite(info(this, 'offsetHeight'))); });
    // offsetParent: the nearest positioned ancestor with a box, else body
    // (CSSOM View). A static element also stops at the nearest `td`, `th`
    // or `table` with a box: by element name, whatever its display, as
    // Chromium does. null when the element has no box, is fixed, or is the
    // body itself.
    var TABLE_PARENTS = { TD: 1, TH: 1, TABLE: 1 };
    function offsetParentOf(el) {
        var b = geom(el, 'offset');
        if (!b || b.pos === 2) return null;
        var body = document.body;
        if (el === body || el === document.documentElement) return null;
        var isStatic = b.pos === 0;
        for (var p = el.parentElement; p; p = p.parentElement) {
            if (p === body) return body;
            var pb = geom(p, 'offset');
            if (!pb) continue;
            if (pb.pos !== 0) return p;
            if (isStatic && p.namespaceURI === 'http://www.w3.org/1999/xhtml' && TABLE_PARENTS[p.tagName]) return p;
        }
        return body;
    }
    getter(HTMLElement.prototype, 'offsetParent', function () { return offsetParentOf(this); });
    // Offsets are from the offsetParent's padding edge; from the document
    // origin when that is the body.
    function offsetFrom(el, axis) {
        var b = geom(el, 'offset');
        if (!b) return 0;
        var parent = offsetParentOf(el);
        var base = 0;
        if (parent && parent !== document.body) {
            var pb = geom(parent, 'offset');
            if (pb) base = axis === 'x' ? pb.lx + pb.bl : pb.ly + pb.bt;
        }
        return round((axis === 'x' ? b.lx : b.ly) - base);
    }
    getter(HTMLElement.prototype, 'offsetLeft', function () { return offsetFrom(this, 'x'); });
    getter(HTMLElement.prototype, 'offsetTop', function () { return offsetFrom(this, 'y'); });
    // getComputedStyle. The engine publishes each styled element's computed
    // style (`set_computed_styles`), with or without a box; a read answers
    // from the last layout, with the element's own inline declarations laid
    // over it so that `el.style.display = 'none'` is seen at once. An
    // element with no published style after a layout was not styled (a
    // descendant of display:none, or <head>, <script>, <style>, ...): its
    // display reads 'none'. Before any layout everything reads as the empty
    // string. Custom properties come as `custom` rows on the nearest
    // element (self or ancestor) whose set is its own; `customVars` walks up.
    var COMPUTED_NAMES = {};
    // What a property reads when the engine published no row for it: Chromium's
    // serialized initial value (`computed_read.rs` publishes only what differs).
    var COMPUTED_INITIAL = {
        '-webkit-box-orient': 'horizontal', '-webkit-clip-path': 'none', '-webkit-filter': 'none',
        '-webkit-line-clamp': 'none', '-webkit-mask': 'none', '-webkit-mask-clip': 'border-box',
        '-webkit-mask-image': 'none', '-webkit-mask-origin': 'border-box',
        '-webkit-mask-position': '0% 0%', '-webkit-mask-repeat': 'repeat',
        '-webkit-mask-size': 'auto', '-webkit-text-fill-color': 'rgb(0, 0, 0)',
        'align-content': 'normal', 'align-items': 'normal', 'align-self': 'auto',
        'animation': 'none 0s ease 0s 1 normal none running', 'animation-delay': '0s',
        'animation-direction': 'normal', 'animation-duration': '0s', 'animation-fill-mode': 'none',
        'animation-iteration-count': '1', 'animation-name': 'none',
        'animation-play-state': 'running', 'animation-timing-function': 'ease',
        'aspect-ratio': 'auto', 'backdrop-filter': 'none',
        'background': 'rgba(0, 0, 0, 0) none repeat scroll 0% 0% / auto padding-box border-box',
        'background-clip': 'border-box', 'background-image': 'none',
        'background-origin': 'padding-box', 'background-position': '0% 0%',
        'background-position-x': '0%', 'background-position-y': '0%',
        'background-repeat': 'repeat', 'background-size': 'auto',
        'border': '0px none rgb(0, 0, 0)', 'border-block': '0px none rgb(0, 0, 0)',
        'border-block-end': '0px none rgb(0, 0, 0)', 'border-block-start': '0px none rgb(0, 0, 0)',
        'border-bottom': '0px none rgb(0, 0, 0)', 'border-bottom-color': 'rgb(0, 0, 0)',
        'border-bottom-style': 'none', 'border-collapse': 'separate',
        'border-color': 'rgb(0, 0, 0)', 'border-end-end-radius': '0px',
        'border-end-start-radius': '0px', 'border-inline': '0px none rgb(0, 0, 0)',
        'border-inline-end': '0px none rgb(0, 0, 0)',
        'border-inline-start': '0px none rgb(0, 0, 0)', 'border-left': '0px none rgb(0, 0, 0)',
        'border-left-color': 'rgb(0, 0, 0)', 'border-left-style': 'none',
        'border-right': '0px none rgb(0, 0, 0)', 'border-right-color': 'rgb(0, 0, 0)',
        'border-right-style': 'none', 'border-spacing': '0px', 'border-start-end-radius': '0px',
        'border-start-start-radius': '0px', 'border-style': 'none',
        'border-top': '0px none rgb(0, 0, 0)', 'border-top-color': 'rgb(0, 0, 0)',
        'border-top-style': 'none', 'border-width': '0px', 'box-shadow': 'none', 'clear': 'none',
        'clip-path': 'none', 'column-count': 'auto', 'column-gap': 'normal', 'container': 'none',
        'container-name': 'none', 'container-type': 'normal', 'cursor': 'auto', 'filter': 'none', 'flex': '0 1 auto',
        'flex-basis': 'auto', 'flex-flow': 'row nowrap', 'flex-grow': '0', 'flex-shrink': '1',
        'flex-wrap': 'nowrap', 'font': '16px Times', 'gap': 'normal', 'grid-area': 'auto',
        'grid-auto-columns': 'auto', 'grid-auto-flow': 'row', 'grid-auto-rows': 'auto',
        'grid-column': 'auto', 'grid-column-end': 'auto', 'grid-column-start': 'auto',
        'grid-row': 'auto', 'grid-row-end': 'auto', 'grid-row-start': 'auto',
        'grid-template': 'none', 'grid-template-areas': 'none', 'grid-template-columns': 'none',
        'grid-template-rows': 'none', 'inset': 'auto', 'inset-block': 'auto',
        'inset-block-end': 'auto', 'inset-block-start': 'auto', 'inset-inline': 'auto',
        'inset-inline-end': 'auto', 'inset-inline-start': 'auto', 'justify-content': 'normal',
        'justify-items': 'normal', 'justify-self': 'auto', 'line-break': 'auto', 'margin': '0px',
        'margin-block': '0px', 'margin-block-end': '0px', 'margin-block-start': '0px',
        'margin-inline': '0px', 'margin-inline-end': '0px', 'margin-inline-start': '0px',
        'mask': 'none', 'mask-clip': 'border-box', 'mask-image': 'none',
        'mask-origin': 'border-box', 'mask-position': '0% 0%', 'mask-repeat': 'repeat',
        'mask-size': 'auto', 'max-height': 'none', 'max-width': 'none', 'min-height': '0px',
        'min-width': '0px', 'object-fit': 'fill', 'object-position': '50% 50%', 'order': '0',
        'overflow': 'visible', 'overflow-wrap': 'normal', 'padding': '0px', 'padding-block': '0px',
        'padding-block-end': '0px', 'padding-block-start': '0px', 'padding-inline': '0px',
        'padding-inline-end': '0px', 'padding-inline-start': '0px', 'place-content': 'normal',
        'place-items': 'normal', 'place-self': 'auto', 'rotate': 'none', 'row-gap': 'normal',
        'scale': 'none', 'text-decoration': 'none', 'text-decoration-color': 'rgb(0, 0, 0)',
        'text-decoration-line': 'none', 'text-decoration-style': 'solid', 'text-overflow': 'clip',
        'transform': 'none', 'transition': 'all', 'transition-delay': '0s',
        'transition-duration': '0s', 'transition-property': 'all',
        'transition-timing-function': 'ease', 'translate': 'none', 'vertical-align': 'baseline',
        'word-break': 'normal', 'word-spacing': '0px', 'word-wrap': 'normal'
    };
    // `hasOwn` here is the install-time helper declared above, with the event records.
    // Names a read answers but an enumeration leaves out, as Chromium does:
    // shorthands (still readable by name).
    var COMPUTED_SHORTHANDS = {};
    ('animation background border border-block border-block-end border-block-start border-bottom ' +
     'border-color border-inline border-inline-end border-inline-start border-left border-radius ' +
     'border-right border-style border-top border-width container flex flex-flow font gap grid-area ' +
     'grid-column grid-row grid-template inset inset-block inset-inline margin margin-block ' +
     'margin-inline mask -webkit-mask outline overflow padding padding-block padding-inline place-content ' +
     'place-items place-self text-decoration transition').split(' ').forEach(function (n) {
        COMPUTED_SHORTHANDS[n] = true;
    });
    // `-webkit-` names Chromium answers as the unprefixed property.
    var WEBKIT_ALIASES = {};
    ('transform transform-origin transition transition-property transition-duration ' +
     'transition-delay transition-timing-function animation animation-name animation-duration ' +
     'animation-delay animation-timing-function animation-iteration-count animation-direction ' +
     'animation-fill-mode animation-play-state box-shadow box-sizing flex flex-grow flex-shrink ' +
     'flex-basis flex-direction flex-wrap flex-flow order justify-content align-items align-self ' +
     'align-content border-radius border-top-left-radius border-top-right-radius ' +
     'border-bottom-right-radius border-bottom-left-radius opacity').split(' ').forEach(function (n) {
        WEBKIT_ALIASES['-webkit-' + n] = n;
    });
    // `m.__fill` says whether the initial values stand behind the rows:
    // looked up on read, never copied (`true`, or `'pseudo'`, which leaves
    // out what a box that was never laid out cannot answer).
    function initialOf(m, n) {
        var fill = m.__fill;
        if (!fill || !hasOwn(COMPUTED_INITIAL, n)) return undefined;
        if (fill === 'pseudo' && /^(margin|padding|inset|transform-origin)/.test(n)) return undefined;
        return COMPUTED_INITIAL[n];
    }
    function computedValue(m, n) {
        if (hasOwn(m, n)) return m[n];
        var v = initialOf(m, n);
        if (v === undefined && hasOwn(WEBKIT_ALIASES, n)) return computedValue(m, WEBKIT_ALIASES[n]);
        return v;
    }
    function markFill(m, how) {
        Object.defineProperty(m, '__fill', { value: how, enumerable: false });
    }
    // Inline text the engine is known to drop or to keep only in part: the
    // published row (or the initial value) would be a confident wrong answer,
    // where the text is what the page wrote. Listed in #866.
    function lossyInline(name, v) {
        var t = v.toLowerCase().trim();
        var listed = function () {
            var depth = 0;
            for (var i = 0; i < t.length; i++) {
                var c = t.charAt(i);
                if (c === '(') depth++;
                else if (c === ')') depth--;
                else if (c === ',' && depth === 0) return true;
            }
            return false;
        };
        if (/^(transition|animation)/.test(name) && name !== 'transition-property') return listed();
        if (name === 'box-shadow') return listed();
        if (name === 'transform') {
            return /(3d|rotate[xyz]|translatez|scalez|perspective)\s*\(/.test(t) || /[0-9.](vw|vh|vmin|vmax)\b/.test(t);
        }
        if (name === 'text-decoration') {
            return t.split(/\s+/).some(function (w) { return !/^(none|underline|overline|line-through)$/.test(w); });
        }
        if (name === 'border-color' || name === 'overflow') return /\s/.test(t.replace(/\([^)]*\)/g, ''));
        if (name === 'vertical-align') return /[0-9]/.test(t);
        if (name === 'aspect-ratio') return t.indexOf('/') < 0 && t.indexOf('.') >= 0;
        return name === 'flex-flow' || name === 'background-position-x' || name === 'background-position-y';
    }
    var LOSSY_LONGHANDS = {
        'transition': ['transition-property', 'transition-duration', 'transition-delay', 'transition-timing-function'],
        'animation': ['animation-name', 'animation-duration', 'animation-delay', 'animation-timing-function',
            'animation-iteration-count', 'animation-direction', 'animation-fill-mode', 'animation-play-state'],
        'border-color': ['border-top-color', 'border-right-color', 'border-bottom-color', 'border-left-color'],
        'text-decoration': ['text-decoration-line', 'text-decoration-style', 'text-decoration-color']
    };
    var REPLACED = { IMG: 1, VIDEO: 1, CANVAS: 1, IFRAME: 1, INPUT: 1, SELECT: 1, TEXTAREA: 1,
        BUTTON: 1, OBJECT: 1, EMBED: 1, SVG: 1 };
    // Where layout does not apply, `width`/`height` are the declared values
    // (Chromium's resolved value is the used one only for a laid-out box).
    function declaredBox(el, m, name) {
        if (name !== 'width' && name !== 'height') return false;
        if (m.display === 'none') return true;
        return m.display === 'inline' && !hasOwn(REPLACED, String(el.tagName || '').toUpperCase());
    }
    // Memoized: a page reads the same few dozen names over and over.
    var KEBAB = Object.create(null);
    function kebab(p) {
        var k = KEBAB[p];
        if (k === undefined) {
            k = KEBAB[p] = p.replace(/[A-Z]/g, function (c) { return '-' + c.toLowerCase(); });
        }
        return k;
    }
    function customVars(el) {
        for (var e = el; e; e = e.parentElement) {
            var raw = info(e, 'cstyle');
            if (!raw || raw.indexOf('\ncustom\t') < 0) continue;
            var vars = {};
            raw.split('\n').forEach(function (line) {
                if (line.indexOf('custom\t') !== 0) return;
                var rest = line.slice(7), j = rest.indexOf('\t');
                if (j > 0) vars[rest.slice(0, j)] = rest.slice(j + 1);
            });
            return vars;
        }
        return null;
    }
    // REBUILD-AUDIT-READS: the properties whose resolved value is the used value, which
    // only a layout knows (CSSOM §9 "resolved value": `height`, `margin-*`, `padding-*`,
    // `width` are the used value for an element that is rendered; `bottom`, `left`, `right`,
    // `top` the used value for a positioned element; Blink's `IsLayoutDependent` adds the
    // logical sizes and insets, `transform` (a matrix with percentages resolved against the
    // box), `transform-origin`, `perspective-origin` and the grid templates (the used track
    // sizes)). `line-height` is the resolved computed value (`normal`, or px from the font
    // size): no layout. RustKit adds the border widths and styles and the corner radii (and
    // every shorthand and logical name over them): Blink reads them off the computed style,
    // but `computed_style_lines` takes the widths from the laid-out box (a `none` style is
    // told from its zero width) and resolves radii against the border box, so a box that was
    // never laid out reads 0. A read of one of these lays the page out first (forced layout),
    // as before; every other property reads a style-only build (`cstyle`). Names arrive
    // kebab-cased, flow-relative sizes already mapped to `width`/`height`.
    var LAYOUT_DEPENDENT = { 'width': 1, 'height': 1, 'top': 1, 'right': 1, 'bottom': 1, 'left': 1,
        'transform': 1, 'transform-origin': 1, 'perspective-origin': 1,
        'grid-template-columns': 1, 'grid-template-rows': 1, 'grid-template': 1, 'grid': 1 };
    function layoutDependent(n) {
        if (hasOwn(WEBKIT_ALIASES, n)) n = WEBKIT_ALIASES[n];
        if (hasOwn(LAYOUT_DEPENDENT, n) || /^(margin|padding|inset)(-|$)/.test(n)) return true;
        return /^border(-|$)/.test(n) && !/(-color|^border-(collapse|spacing|image.*))$/.test(n);
    }
    // `mode` 'layout' reads the last layout, laid out again after a write (`computed`);
    // 'style' reads a style-only build (`cstyle`, REBUILD-AUDIT-READS).
    function computedMap(el, pseudo, mode) {
        var style = mode === 'style';
        var raw = info(el, style ? 'cstyle' : 'computed');
        var m = {}, own = null, prefix = pseudo ? pseudo + ' ' : null;
        if (raw) {
            raw.split('\n').forEach(function (line) {
                var i = line.indexOf('\t');
                if (i <= 0) return;
                var name = line.slice(0, i);
                if (name === 'custom') return;
                // The element's rows, then its pseudo-elements' (`::before name`).
                if (name.charAt(0) !== ':') m[name] = line.slice(i + 1);
                else if (prefix && name.indexOf(prefix) === 0) {
                    var key = name.slice(prefix.length), val = line.slice(i + 1);
                    own = own || {};
                    if (key === 'custom') {
                        // The pseudo's own custom properties (`--c\tvalue`):
                        // only a pseudo that declares some publishes them.
                        var j = val.indexOf('\t');
                        if (j > 0) {
                            if (!own.__vars) Object.defineProperty(own, '__vars', { value: {}, enumerable: false });
                            own.__vars[val.slice(0, j)] = val.slice(j + 1);
                        }
                    } else own[key] = val;
                }
            });
            markFill(m, true);
        } else if (info(el, style ? 'haslayout' : 'laidout')) {
            m.display = 'none';
            m.visibility = 'visible';
        }
        // Unset radii are 0px, the way Chrome serialises the computed
        // initial value. An empty string makes Number.parseInt return NaN.
        if (raw || info(el, style ? 'haslayout' : 'laidout')) {
            ['border-radius', 'border-top-left-radius', 'border-top-right-radius',
             'border-bottom-right-radius', 'border-bottom-left-radius'].forEach(function (n) {
                if (!Object.prototype.hasOwnProperty.call(m, n)) m[n] = '0px';
            });
        }
        // A layout that has seen the attribute already answers for what it
        // publishes: `transform: rotate(10deg)` reads a matrix, `width: 50%`
        // pixels. The text stands in where the engine published no row (the
        // initial values stand behind the rows, they are not rows), where the
        // row is empty, where the engine is known to drop part of the value,
        // where layout does not apply, and when the write has not been laid
        // out (the forced-layout budget). `display: none` has no transform.
        // A declaration `el.style` leaves out (a bad url, CH2.E29) is not
        // here at all, so the cascaded value shows. No row cannot be read as
        // "initial" in general: the engine stores `justify-content:
        // flex-start` and `align-items: stretch` as its defaults
        // and publishes no row for them, where Chromium reads the value.
        var inline = el.style;
        if (inline) {
            var stale = !!info(el, style ? 'stale:style' : 'stale');
            var slot = inline.length ? slotOf(el) : null;
            // A flow-relative size and its physical property are one property (LOGICAL-SIZE):
            // the later of the two declarations is the one that counts, under the physical name.
            // Only when the inline style holds a flow-relative size does this change anything.
            var lastOf = null;
            for (var i = 0; i < inline.length; i++) {
                if (hasOwn(LOGICAL_SIZES, inline.item(i))) { lastOf = {}; break; }
            }
            if (lastOf) {
                for (var i = 0; i < inline.length; i++) {
                    var nm = inline.item(i);
                    if (hasOwn(LOGICAL_SIZES, nm)) lastOf[LOGICAL_SIZES[nm]] = i;
                    else if (hasOwn(PHYSICAL_SIZES, nm)) lastOf[nm] = i;
                }
            }
            for (var i = 0; i < inline.length; i++) {
                var name = inline.item(i);
                // Computed custom properties come from the published set,
                // including the empty set for invalid or cyclic values.
                // Inline text can contain var() or lose to !important.
                if (raw && !stale && name.indexOf('--') === 0) continue;
                var v = inline.getPropertyValue(name);
                if (lastOf) {
                    // An earlier declaration of the same size is overridden; a flow-relative one
                    // stands in for its physical property from here on.
                    var physical = hasOwn(LOGICAL_SIZES, name) ? LOGICAL_SIZES[name] : name;
                    if (hasOwn(lastOf, physical)) {
                        if (lastOf[physical] !== i) continue;
                        name = physical;
                    }
                }
                if (!v) continue;
                // An animated property (Web Animations' layer, a CSS
                // animation or transition) reads the engine's row: the
                // animation is above the inline text in the cascade.
                if (slot && N.animated(slot.gen, slot.id, name)) continue;
                if (name === 'opacity') {
                    // #861: a plain value is seen at once, as a number in 0..1.
                    // What needs the cascade (`calc()`, `var()`, `inherit`) or
                    // is invalid reads the last layout's row.
                    if (/^[+-]?(\d*\.)?\d+(e[+-]?\d+)?%?$/i.test(v)) {
                        var n = parseFloat(v) / (v.charAt(v.length - 1) === '%' ? 100 : 1);
                        m[name] = String(Math.min(1, Math.max(0, n)));
                    }
                    continue;
                }
                if (name === 'transform' && m.display === 'none' && !stale) continue;
                var lossy = !stale && lossyInline(name, v);
                if (stale || lossy || !hasOwn(m, name) || m[name] === '' || declaredBox(el, m, name)) {
                    m[name] = v;
                }
                // The longhands of a shorthand the engine dropped part of are
                // unknown too: they read '' (as before #866), not a guess.
                if (lossy && hasOwn(LOSSY_LONGHANDS, name)) {
                    LOSSY_LONGHANDS[name].forEach(function (n) { if (!inline.getPropertyValue(n)) m[n] = ''; });
                }
            }
        }
        return pseudo ? pseudoMap(m, own, pseudo) : m;
    }
    // What a pseudo-element reads: its own cascaded rows, or, with no rule
    // that set `content`, the initial values and what it inherits.
    var INHERITED = ['color', 'font-family', 'font-size', 'font-style', 'font-weight', 'letter-spacing',
        'line-height', 'text-align', 'text-transform', 'visibility', 'white-space'];
    function pseudoMap(m, own, pseudo) {
        var isBox = pseudo === '::before' || pseudo === '::after';
        if (own) {
            if (own.content === 'normal') own.content = 'none';
            markFill(own, 'pseudo');
            return own;
        }
        if (!m.display) return {};
        var out = { display: 'inline', position: 'static', width: 'auto', height: 'auto',
            content: isBox ? 'none' : 'normal' };
        INHERITED.forEach(function (n) { if (m[n]) out[n] = m[n]; });
        return out;
    }
    // The canonical name of getComputedStyle's second argument, '' for the
    // element itself, or null for one that names no pseudo-element.
    function pseudoArgument(p) {
        if (p === undefined || p === null) return '';
        p = String(p).toLowerCase();
        if (p === '') return '';
        var named = /^(?:::?)?(before|after|first-line|first-letter)$/.exec(p);
        if (named) return '::' + named[1];
        return /^::(marker|selection|backdrop|placeholder)$/.test(p) ? p : null;
    }
    // css-logical-1 §4.1 in horizontal-tb: the flow-relative sizes are the physical ones.
    var LOGICAL_SIZES = {
        'inline-size': 'width', 'block-size': 'height',
        'min-inline-size': 'min-width', 'min-block-size': 'min-height',
        'max-inline-size': 'max-width', 'max-block-size': 'max-height'
    };
    var PHYSICAL_SIZES = { 'width': 1, 'height': 1, 'min-width': 1, 'min-height': 1, 'max-width': 1, 'max-height': 1 };
    function makeComputed(el, pseudo) {
        // REBUILD-AUDIT-READS: nothing is resolved at the call. The first read of a property
        // takes the map of its kind (`layoutDependent`): a layout's, or a style-only build's.
        // Each map is kept once taken, as the one map was before, so a value read stays what
        // it read; the map not yet taken reads the DOM as it is at its first read.
        var maps = { layout: null, style: null };
        function mapOf(mode) {
            return maps[mode] || (maps[mode] = pseudo === null ? {} : computedMap(el, pseudo, mode));
        }
        function mapFor(n) { return mapOf(layoutDependent(n) ? 'layout' : 'style'); }
        // Listed on demand: a read of one property should not pay for the
        // list. Longhands with a value, `-webkit-` names last, as Chromium.
        // Built once per object. Only a published value can be empty; a name
        // from the initial table never is, so it is not looked at.
        var sorted = null;
        function names() {
            if (sorted) return sorted;
            var seen = Object.create(null), list = [];
            var add = function (n) {
                if (seen[n] || hasOwn(COMPUTED_SHORTHANDS, n)) return;
                seen[n] = true;
                list.push(n);
            };
            // The list is the whole declaration: the layout's map.
            var m = mapOf('layout');
            for (var n in m) {
                if (hasOwn(m, n) && m[n] !== '') add(n);
                else if (hasOwn(m, n)) seen[n] = true;
            }
            if (m.__fill) {
                for (var k in COMPUTED_INITIAL) {
                    if (!(k in seen) && initialOf(m, k) !== undefined) add(k);
                }
                var vars = publishedVars();
                if (vars) Object.keys(vars).forEach(add);
            }
            var webkit = [], plain = [];
            list.forEach(function (x) { (x.charCodeAt(0) === 45 ? webkit : plain).push(x); });
            sorted = plain.sort().concat(webkit.sort());
            return sorted;
        }
        var cache = Object.create(null);
        function read(n, vars) {
            var v = cache[n];
            if (v !== undefined) return v;
            // A flow-relative size reads its physical property (horizontal-tb; LOGICAL-SIZE).
            var name = hasOwn(LOGICAL_SIZES, n) ? LOGICAL_SIZES[n] : n;
            v = computedValue(mapFor(name), name);
            if (v === undefined) return customValue(n, vars);
            return (cache[n] = v);
        }
        var decl = Object.create(CSSStyleDeclaration.prototype);
        function ro() { throw new DOMException('These styles are computed, and therefore read-only.', 'NoModificationAllowedError'); }
        // A retained getComputedStyle object can outlive the current
        // publication. Only share the set within one serialization.
        function publishedVars() {
            return mapOf('style').__vars || customVars(el);
        }
        function customValue(n, vars) {
            if (pseudo === null || n.indexOf('--') !== 0) return '';
            if (vars === undefined) vars = publishedVars();
            return vars && Object.prototype.hasOwnProperty.call(vars, n) ? vars[n] : '';
        }
        var own = {
            // A custom property name is case-sensitive (Primer's
            // `--fgColor-*`): only a standard property is kebab-cased.
            getPropertyValue: function (n) { n = String(n); if (n.indexOf('--') !== 0) n = kebab(n); return read(n); },
            getPropertyPriority: function () { return ''; },
            item: function (i) { return names()[i >>> 0] || ''; },
            setProperty: ro, removeProperty: ro,
            parentRule: null
        };
        Object.keys(own).forEach(function (k) {
            Object.defineProperty(decl, k, { value: own[k], writable: false, configurable: true, enumerable: false });
        });
        Object.defineProperty(decl, 'cssText', { configurable: true, enumerable: false,
            get: function () {
                var list = names(), vars = publishedVars();
                return list.map(function (n) { return n + ': ' + read(n, vars) + ';'; }).join(' ');
            } });
        Object.defineProperty(decl, 'length', { configurable: true, enumerable: false,
            get: function () { return names().length; } });
        return new Proxy(decl, {
            get: function (t, p, r) {
                if (typeof p !== 'string') return Reflect.get(t, p, r);
                var c0 = p.charCodeAt(0);
                if (c0 >= 48 && c0 <= 57 && /^(0|[1-9][0-9]*)$/.test(p)) return names()[+p];
                if (p in t) return Reflect.get(t, p, r);
                var n = p.indexOf('--') === 0 ? p : kebab(p).replace(/^webkit-/, '-webkit-');
                return p === 'cssFloat' ? (mapOf('style')['float'] || '') : read(n);
            },
            set: function (t, p) { if (typeof p === 'string' && !(p in t)) ro(); return false; }
        });
    }
    g.getComputedStyle = function getComputedStyle(el, pseudo) {
        if (!el || el.nodeType !== 1) {
            throw new TypeError("Failed to execute 'getComputedStyle' on 'Window': parameter 1 is not of type 'Element'.");
        }
        return makeComputed(el, pseudoArgument(pseudo));
    };

    // The root element's client size is the viewport's, and its scroll size
    // is the document's (the body's bottom/right edge, at least the viewport).
    function isRoot(el) { return el === document.documentElement; }
    function viewport(axis) {
        var v = axis === 'x' ? g.innerWidth : g.innerHeight;
        return typeof v === 'number' ? v : 0;
    }
    function documentExtent(axis) {
        var body = document.body, b = body ? geom(body) : null;
        var edge = b ? (axis === 'x' ? b.x + b.w + b.sw - b.cw : b.y + b.h + b.sh - b.ch) : 0;
        return Math.max(viewport(axis), edge);
    }
    getter(Element.prototype, 'clientWidth', function () {
        if (isRoot(this)) return round(viewport('x'));
        var b = geom(this, 'client'); return b ? round(b.cw) : 0;
    });
    getter(Element.prototype, 'clientHeight', function () {
        if (isRoot(this)) return round(viewport('y'));
        var b = geom(this, 'client'); return b ? round(b.ch) : 0;
    });
    getter(Element.prototype, 'clientLeft', function () { var b = geom(this, 'client'); return b ? round(b.bl) : 0; });
    getter(Element.prototype, 'clientTop', function () { var b = geom(this, 'client'); return b ? round(b.bt) : 0; });
    getter(Element.prototype, 'scrollWidth', function () {
        if (isRoot(this)) return round(documentExtent('x'));
        var b = geom(this, 'scroll_size'); return b ? round(Math.max(b.sw, b.cw)) : 0;
    });
    getter(Element.prototype, 'scrollHeight', function () {
        if (isRoot(this)) return round(documentExtent('y'));
        var b = geom(this, 'scroll_size'); return b ? round(Math.max(b.sh, b.ch)) : 0;
    });

