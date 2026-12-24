    // style: a CSSStyleDeclaration over the style attribute, one per
    // element. Reads parse the attribute; writes reserialize it, so the
    // cascade sees them through the attribute (and the write marks Style).
    var CSSStyleDeclaration = iface('CSSStyleDeclaration');
    var OWNER = Symbol('rustkit.styleOwner');
    // The attribute is a declaration list (CH2.E27): only a top-level `;`
    // ends a declaration, not one inside a string, a ()/[]/{} block, an
    // unquoted url( token (one token to its first unescaped `)`, with no
    // string, comment or block inside: `url(a/*b)`, `url(it's)`) or a
    // comment; `\;` is text. Comments drop out. At the end a custom property
    // keeps its text as written; any other declaration gets its open url,
    // string and blocks closed. rustkit_cssparser::split_declaration_list is
    // the Rust copy of this rule; both run declaration_list_cases.json.
    function splitDecls(text) {
        var out = [], cur = '', closers = [], quote = null, openUrl = false, i = 0, c, j;
        var pairs = objCreate(null);
        pairs['('] = ')'; pairs['['] = ']'; pairs['{'] = '}';
        while (i < text.length) {
            c = text.charAt(i++);
            if (c === '\\') { cur += c + text.charAt(i++); continue; }
            if (quote) { if (c === quote) quote = null; cur += c; continue; }
            if (c === '/' && text.charAt(i) === '*') {
                var end = text.indexOf('*/', i + 1);
                i = end < 0 ? text.length : end + 2;
                cur += ' ';
                continue;
            }
            if (c === '(' && /(^|[^\w\-\\\u0080-￿])url$/i.test(cur)) {
                cur += c;
                for (j = i; j < text.length && /\s/.test(text.charAt(j)); j++) {}
                if (text.charAt(j) === '"' || text.charAt(j) === "'") { closers.push(')'); continue; }
                openUrl = true;
                while (i < text.length) {
                    c = text.charAt(i++);
                    cur += c;
                    if (c === '\\') cur += text.charAt(i++);
                    else if (c === ')') { openUrl = false; break; }
                }
                continue;
            }
            if (c === '"' || c === "'") quote = c;
            else if (pairs[c]) closers.push(pairs[c]);
            else if (closers.length && c === closers[closers.length - 1]) closers.pop();
            else if (c === ';' && !closers.length) { out.push(cur); cur = ''; continue; }
            cur += c;
        }
        if (!/^\s*--/.test(cur)) {
            if (openUrl) cur += ')';
            if (quote) cur += quote;
            while (closers.length) cur += closers.pop();
        }
        out.push(cur);
        return out;
    }
    // A value holding a bad url (CSS Syntax 3 §4.3.6: an unquoted url with a
    // quote, `(`, inner whitespace, a control character or a broken escape in
    // it) is invalid for every property, so the declaration is not in the
    // block (CH2.E29: Chromium's `el.style.length` leaves it out and the
    // earlier value stands). The same rule as `rustkit_css::mask::parse_css_url`.
    //
    // The value is read as the CSS tokenizer reads it (SEC-STYLE-URL): a
    // function name is an identifier with its escapes decoded (`\75rl(` is
    // `url(`), strings and comments are skipped, an identifier after `#` or
    // `@`, or one that starts with a digit, is not a function name, and
    // whitespace is CSS whitespace. Pinned against Chrome 148 in
    // style_value_url_tests.rs. Every built-in it uses is taken now, so page
    // script cannot change the answer.
    //
    // Only a `url(` or an escape can make a value bad, so a value with
    // neither (almost every value a page writes) is answered by one search.
    var urlLower = uncurry(String.prototype.toLowerCase), urlIndexOf = uncurry(String.prototype.indexOf);
    var urlCode = uncurry(String.prototype.charCodeAt);
    // A property name or priority as the declaration methods compare it, with the same taken built-ins.
    var cssTrim = uncurry(String.prototype.trim), toDOMString = String;
    function propertyName(name) {
        name = cssTrim(toDOMString(name));
        return urlCode(name, 0) === 45 && urlCode(name, 1) === 45 ? name : urlLower(name);
    }
    function cssNewline(c) { return c === 10 || c === 13 || c === 12; }
    function cssSpace(c) { return c === 32 || c === 9 || cssNewline(c); }
    // A value without its leading and trailing CSS whitespace (space, tab, newlines; not NBSP or the other
    // characters JavaScript's trim takes, which CSS reads as name characters).
    var cssSlice = uncurry(String.prototype.slice);
    function cssTrimValue(v) {
        var a = 0, b = v.length;
        while (a < b && cssSpace(urlCode(v, a))) a++;
        while (b > a && cssSpace(urlCode(v, b - 1))) b--;
        return a === 0 && b === v.length ? v : cssSlice(v, a, b);
    }
    function hexValue(c) {
        if (c >= 48 && c <= 57) return c - 48;
        if (c >= 65 && c <= 70) return c - 55;
        if (c >= 97 && c <= 102) return c - 87;
        return -1;
    }
    function identCode(c) {
        return (c >= 97 && c <= 122) || (c >= 65 && c <= 90) || (c >= 48 && c <= 57) || c === 95 || c === 45 || c >= 128;
    }
    // A backslash at `i` starts an escape unless a newline follows it.
    function validEscape(value, i) {
        return urlCode(value, i) === 92 && !(i + 1 < value.length && cssNewline(urlCode(value, i + 1)));
    }
    // The index just past the escape whose backslash is at `i` (§4.3.7: up to six hex digits and one
    // whitespace, or one other character).
    function escapeEnd(value, i) {
        var n = value.length, j = i + 1, k;
        if (j >= n) return j;
        if (hexValue(urlCode(value, j)) < 0) return j + 1;
        for (k = 0; k < 6 && j < n && hexValue(urlCode(value, j)) >= 0; k++) j++;
        if (j + 1 < n && urlCode(value, j) === 13 && urlCode(value, j + 1) === 10) return j + 2;
        if (j < n && cssSpace(urlCode(value, j))) return j + 1;
        return j;
    }
    // Characters the engine's url reader (`rustkit_css::mask::parse_css_url`: Rust's `char::is_whitespace` and
    // `is_control`) refuses in an unquoted url although CSS does not (NUL reads as U+FFFD, NBSP is a url
    // character): refused here too while the engine does, so a value kept here is one the engine reads alike.
    function engineRefusesInUrl(c) {
        return c === 0 || (c >= 0x7f && c <= 0x9f) || c === 0xa0 || c === 0x1680 || (c >= 0x2000 && c <= 0x200a) ||
            c === 0x2028 || c === 0x2029 || c === 0x202f || c === 0x205f || c === 0x3000;
    }
    function hasBadUrl(value) {
        if (urlIndexOf(urlLower(value), 'url(') < 0 && urlIndexOf(value, '\\') < 0) return false;
        var n = value.length, i = 0, c, q, h, k, cp, prev = -1;
        while (i < n) {
            c = urlCode(value, i);
            if (c === 34 || c === 39) {
                // A string: to its closing quote; a backslash takes the next character.
                for (i++; i < n; i++) {
                    q = urlCode(value, i);
                    if (q === 92) { i++; continue; }
                    if (q === c || cssNewline(q)) break;
                }
                prev = c; i++;
                continue;
            }
            if (c === 47 && i + 1 < n && urlCode(value, i + 1) === 42) {
                k = urlIndexOf(value, '*/', i + 2);
                i = k < 0 ? n : k + 2;
                prev = 32;
                continue;
            }
            if (!identCode(c) && !validEscape(value, i)) { prev = c; i++; continue; }
            // An identifier run, decoded: its length and its first three code points (plain variables, not an
            // array page script could reach through Array.prototype).
            var count = 0, c0 = -1, c1 = -1, c2 = -1;
            while (i < n) {
                c = urlCode(value, i);
                if (identCode(c)) { cp = c; i++; }
                else if (validEscape(value, i)) {
                    i++;
                    if (i >= n) { cp = 0xfffd; }
                    else if (hexValue(urlCode(value, i)) >= 0) {
                        cp = 0;
                        for (k = 0; k < 6 && i < n && (h = hexValue(urlCode(value, i))) >= 0; k++, i++) cp = cp * 16 + h;
                        if (i < n && urlCode(value, i) === 13 && i + 1 < n && urlCode(value, i + 1) === 10) i += 2;
                        else if (i < n && cssSpace(urlCode(value, i))) i++;
                        if (cp === 0 || (cp >= 0xd800 && cp <= 0xdfff) || cp > 0x10ffff) cp = 0xfffd;
                    } else { cp = urlCode(value, i); i++; }
                } else break;
                if (count === 0) c0 = cp; else if (count === 1) c1 = cp; else if (count === 2) c2 = cp;
                count++;
            }
            var isUrl = count === 3 && prev !== 35 && prev !== 64 &&
                (c0 === 117 || c0 === 85) && (c1 === 114 || c1 === 82) && (c2 === 108 || c2 === 76) &&
                i < n && urlCode(value, i) === 40;
            prev = 97;
            if (!isUrl) continue;
            // The url's contents (§4.3.6), after `(` and any whitespace.
            for (i++; i < n && cssSpace(urlCode(value, i)); i++) {}
            // A quoted url is a function with a string: the string rule above reads it.
            if (i < n && (urlCode(value, i) === 34 || urlCode(value, i) === 39)) continue;
            for (; i < n; i++) {
                c = urlCode(value, i);
                if (c === 41) break;
                if (cssSpace(c)) {
                    for (k = i; k < n && cssSpace(urlCode(value, k)); k++) {}
                    // Whitespace is allowed only before the closing `)` (or the end).
                    if (k < n && urlCode(value, k) !== 41) return true;
                    i = k - 1;
                    continue;
                }
                if (c === 34 || c === 39 || c === 40 || c <= 8 || c === 11 || (c >= 14 && c <= 31) || c === 127) return true;
                if (engineRefusesInUrl(c)) return true;
                if (c === 92) {
                    if (!validEscape(value, i)) return true;
                    i = escapeEnd(value, i) - 1;
                }
            }
            i++;
            prev = 41;
        }
        return false;
    }
    // How many times an inline style attribute's text has been parsed (`__rk.inlineStyleParses`): the
    // measure behind MotionMark's Multiply, which reads and writes thousands of inline properties a frame.
    var inlineStyleParses = 0;
    __rk.inlineStyleParses = function () { return inlineStyleParses; };
    // Each element's declarations as last parsed, with the attribute text they were parsed from: a read
    // of unchanged text needs no parse. Keyed by the text itself, so a script's setAttribute (or anything
    // else that changes the attribute) is read afresh. Readers see the kept declarations' fields; writers
    // work on copies, and a write keeps its own copy.
    //
    // This state outlives a call, so it is made only of what page script cannot reach or change: lists and
    // declarations inherit from nothing, are filled by assignment with an explicit count, and hold only
    // strings and booleans; the built-ins on these paths are taken now. A parse (the older code below, which
    // reads built-ins as it goes) is kept only while those built-ins are still the ones this script
    // started with, and only when it produced plain strings: each field of its output is read once, and
    // the value checked is the value kept. A parse that page script disturbed in a way that check does not
    // see (an index accessor on Array.prototype, say) still yields plain strings, kept until the text
    // changes.
    var parsedStyles = new WeakMap(), mapDelete = uncurry(WeakMap.prototype.delete);
    var ownKey = uncurry(Object.prototype.hasOwnProperty), strCode = uncurry(String.prototype.charCodeAt);
    var strLower = uncurry(String.prototype.toLowerCase), fromCode = String.fromCharCode;
    var ownDescriptor = Object.getOwnPropertyDescriptor;
    var PARSER_BUILTINS = [
        [Array.prototype, 'filter'], [Array.prototype, 'forEach'], [Array.prototype, 'push'], [Array.prototype, 'pop'],
        [String.prototype, 'charAt'], [String.prototype, 'substr'], [String.prototype, 'slice'],
        [String.prototype, 'indexOf'], [String.prototype, 'trim'], [String.prototype, 'toLowerCase'],
        [String.prototype, 'replace'], [RegExp.prototype, 'test'], [RegExp.prototype, 'exec']
    ];
    var PARSER_ORIGINALS = [];
    for (var pb = 0; pb < PARSER_BUILTINS.length; pb++) {
        PARSER_ORIGINALS[pb] = ownDescriptor(PARSER_BUILTINS[pb][0], PARSER_BUILTINS[pb][1]).value;
    }
    // Whether the parser's built-ins are as they were: an own data property holding the original. A
    // descriptor read runs no page code.
    function parserPristine() {
        for (var i = 0; i < PARSER_BUILTINS.length; i++) {
            var d = ownDescriptor(PARSER_BUILTINS[i][0], PARSER_BUILTINS[i][1]);
            if (!d || !ownKey(d, 'value') || d.value !== PARSER_ORIGINALS[i]) return false;
        }
        return true;
    }
    function newList() {
        var l = objCreate(null);
        l.n = 0;
        return l;
    }
    function newDecl(name, value, important) {
        var d = objCreate(null);
        d.name = name; d.value = value; d.important = important;
        return d;
    }
    function listAdd(l, d) {
        l[l.n] = d;
        l.n = l.n + 1;
    }
    // The parser's output as a private list. `clean` is false when an entry was not plain strings and a
    // boolean (the parse is then not kept).
    function fromParse(out) {
        var l = newList(), n = out.length, clean = typeof n === 'number';
        for (var i = 0; clean && i < n; i++) {
            // Each field is read once: what is checked is what is kept.
            var x = out[i], name, value, important;
            if (x !== null && typeof x === 'object') { name = x.name; value = x.value; important = x.important; }
            if (typeof name === 'string' && typeof value === 'string' && typeof important === 'boolean') {
                listAdd(l, newDecl(name, value, important));
            } else {
                clean = false;
            }
        }
        l.clean = clean;
        return l;
    }
    function copyList(src) {
        var l = newList();
        for (var i = 0; i < src.n; i++) listAdd(l, newDecl(src[i].name, src[i].value, src[i].important));
        return l;
    }
    function exactOf(l) {
        for (var i = 0; i < l.n; i++) {
            if (!nameRoundTrips(l[i].name) || !roundTrips(l[i].value)) return false;
        }
        return true;
    }
    function keep(el, text, list, exact) {
        var e = objCreate(null);
        e.text = text; e.list = list; e.exact = exact;
        mapSet(parsedStyles, el, e);
    }
    // The kept declarations, for reading only.
    function keptDecls(st) {
        var el = st[OWNER], raw = el.getAttribute('style'), text = raw == null ? '' : raw;
        // An attribute read that answers something other than a string (page script's own getAttribute) is
        // parsed as its text and nothing is kept.
        var keepable = typeof text === 'string';
        if (!keepable) text = '' + text;
        var kept = mapGet(parsedStyles, el);
        if (keepable && kept && kept.text === text) return kept.list;
        var list = fromParse(parseDecls(text));
        if (keepable && list.clean && parserPristine()) keep(el, text, list, exactOf(list));
        else mapDelete(parsedStyles, el);
        return list;
    }
    // A copy, for a caller that changes it.
    function decls(st) {
        return copyList(keptDecls(st));
    }
    function declNamed(st, name) {
        var list = keptDecls(st);
        for (var i = 0; i < list.n; i++) if (list[i].name === name) return list[i];
        return null;
    }
    function parseDecls(text) {
        var out = [];
        inlineStyleParses++;
        splitDecls(text).forEach(function (d) {
            var i = d.indexOf(':');
            if (i < 0) return;
            var name = propertyName(d.slice(0, i)), value = cssTrimValue(d.slice(i + 1));
            var important = /!\s*important$/i.test(value);
            if (important) value = value.replace(/\s*!\s*important$/i, '');
            if (!name || !value) return;
            if (hasBadUrl(value)) return;
            out = out.filter(function (x) { return x.name !== name; });
            out.push({ name: name, value: value, important: important });
        });
        return out;
    }
    // A declaration whose serialization reads back as itself: a plain property name (an identifier or a
    // custom property), and a value with no quote, escape, `;`, `!`, brace, comment or control character
    // whose parentheses and brackets nest and close in order (`rotate(9deg)`, `hsla(…)`). Anything else
    // is parsed again on the next read, which is always right. Character codes, not patterns.
    function isLowerAlpha(c) { return c >= 97 && c <= 122; }
    function isDigit(c) { return c >= 48 && c <= 57; }
    function nameRoundTrips(name) {
        var n = name.length, i = 0;
        if (n === 0) return false;
        if (n >= 2 && strCode(name, 0) === 45 && strCode(name, 1) === 45) {
            if (n === 2) return false;
            for (i = 2; i < n; i++) {
                var k = strCode(name, i);
                if (!isLowerAlpha(k) && !(k >= 65 && k <= 90) && !isDigit(k) && k !== 45 && k !== 95) return false;
            }
            return true;
        }
        if (strCode(name, 0) === 45) i = 1;
        if (i >= n || !isLowerAlpha(strCode(name, i))) return false;
        for (i = i + 1; i < n; i++) {
            var c = strCode(name, i);
            if (!isLowerAlpha(c) && !isDigit(c) && c !== 45) return false;
        }
        return true;
    }
    function roundTrips(value) {
        // The open brackets, entries 0..depth-1.
        var open = objCreate(null), depth = 0, prev = -1;
        for (var i = 0; i < value.length; i++) {
            var c = strCode(value, i);
            // " ' \ ; ! { } and control characters
            if (c === 34 || c === 39 || c === 92 || c === 59 || c === 33 || c === 123 || c === 125 || c < 32 || c === 127) return false;
            // `/*` and `*/`
            if ((prev === 47 && c === 42) || (prev === 42 && c === 47)) return false;
            if (c === 40) open[depth++] = 41;
            else if (c === 91) open[depth++] = 93;
            else if (c === 41 || c === 93) { if (depth === 0 || open[--depth] !== c) return false; }
            prev = c;
        }
        return depth === 0;
    }
    function serializeDecls(ds) {
        var text = '';
        for (var i = 0; i < ds.n; i++) {
            var d = ds[i];
            text += (i ? ' ' : '') + d.name + ': ' + d.value + (d.important ? ' !important' : '') + ';';
        }
        return text;
    }
    // `ds` is a private list the caller made and drops: it is written, and kept under the text written when
    // every declaration in it reads back as itself, so the next read of that text needs no parse. If the
    // write itself changes the attribute again (a custom element's attributeChangedCallback), the text no
    // longer matches and the next read parses.
    function storeDecls(st, ds) {
        var el = st[OWNER], text = serializeDecls(ds), exact = exactOf(ds);
        el.setAttribute('style', text);
        if (exact) keep(el, text, ds, true);
        else mapDelete(parsedStyles, el);
    }
    // `backgroundColor` -> `background-color`, each name converted once (a null-prototype table: no
    // inherited key answers, and page script cannot reach it). The conversion reads character codes.
    var cssNames = objCreate(null), cssNameCount = 0;
    function cssName(prop) {
        if (ownKey(cssNames, prop)) return cssNames[prop];
        var name = cssNameOf(prop);
        if (cssNameCount < 4096) { cssNames[prop] = name; cssNameCount++; }
        return name;
    }
    function cssNameOf(prop) {
        if (prop === 'cssFloat') return 'float';
        if (strCode(prop, 0) === 45 && strCode(prop, 1) === 45) return prop;
        var out = '', dash = false, i;
        for (i = 0; i < prop.length; i++) if (strCode(prop, i) === 45) { dash = true; break; }
        if (dash) return strLower(prop);
        for (i = 0; i < prop.length; i++) {
            var c = strCode(prop, i);
            out += c >= 65 && c <= 90 ? '-' + fromCode(c + 32) : fromCode(c);
        }
        // `webkitX` -> `-webkit-x` (and moz, ms).
        var prefixes = ['webkit-', 'moz-', 'ms-'];
        for (i = 0; i < prefixes.length; i++) {
            var pre = prefixes[i], match = out.length > pre.length;
            for (var j = 0; match && j < pre.length; j++) if (strCode(out, j) !== strCode(pre, j)) match = false;
            if (match) return '-' + out;
        }
        return out;
    }
    // NATIVE-SETPROPERTY: inline style reads and writes are one host call each (`inline_style.rs`, the
    // same results as the JavaScript copy here, which interprets ~6,800 opcodes per write). Only what
    // runs page code stays here: the arguments' string conversions, and a MutationObserver's or a
    // custom element's hook around a write that changed the attribute, made as `putPlain` makes them.
    // `__rk.styleNative(false)` puts the JavaScript copy back, for the cross-check tests.
    var styleNative = true, styleString = String;
    __rk.styleNative = function (on) { styleNative = on === true; };
    function styleRead(st, op, arg) {
        var s = slotOf(st[OWNER]), r = N.styleRead(s.gen, s.id, op, arg);
        return r === -1 ? (op === 'length' ? 0 : '') : r;
    }
    function styleWrite(el, op, name, value, priority) {
        var s = slotOf(el);
        var m = (domVersion++, HOOKS.mutation) && HOOKS.mutation.data(el, 'setAttr', 'style');
        var ar = HOOKS.attrs && HOOKS.watched.style === true && HOOKS.attrs(el, 'setAttr', 'style', true);
        var r = N.styleWrite(gen, s.gen === gen ? s.id : -1, op, name, value, priority);
        if (r === -1) throw new DOMException("Failed to execute 'setAttribute'.", 'NotFoundError');
        // `set` answers whether it wrote; `remove` the value the property had, written when it had one.
        if (r === true || (op === 'remove' && r !== '')) {
            if (m) m();
            if (ar) ar();
        }
        return r;
    }
    var styleMethods = {
        getPropertyValue: function (name) {
            if (styleNative) return styleRead(this, 'value', styleString(name));
            var d = declNamed(this, propertyName(name));
            return d ? d.value : '';
        },
        getPropertyPriority: function (name) {
            if (styleNative) return styleRead(this, 'priority', styleString(name));
            var d = declNamed(this, propertyName(name));
            return d && d.important ? 'important' : '';
        },
        setProperty: function (name, value, priority) {
            if (styleNative) {
                styleWrite(this[OWNER], 'set', styleString(name), value == null ? '' : styleString(value), styleString(priority || ''));
                return;
            }
            name = propertyName(name);
            value = value == null ? '' : cssTrimValue(toDOMString(value));
            // Plain strings from here on: what is serialised is what is kept and checked.
            if (typeof name !== 'string') name = '' + name;
            if (typeof value !== 'string') value = '' + value;
            if (value === '') { this.removeProperty(name); return; }
            // An invalid value changes nothing (the attribute is not rewritten).
            if (hasBadUrl(value)) return;
            var important = urlLower(toDOMString(priority || '')) === 'important';
            // The same declaration again changes nothing: the attribute is
            // not rewritten (Blink's set-property returns "did not change"),
            // so a geometry read after it lays nothing out (LAT7).
            var same = declNamed(this, name);
            if (same && same.value === value && same.important === important) return;
            var ds = decls(this), d = null;
            for (var i = 0; i < ds.n; i++) if (ds[i].name === name) { d = ds[i]; break; }
            if (d) { d.value = value; d.important = important; }
            else listAdd(ds, newDecl(name, value, important));
            storeDecls(this, ds);
        },
        removeProperty: function (name) {
            if (styleNative) return styleWrite(this[OWNER], 'remove', styleString(name), '', '');
            name = propertyName(name);
            if (typeof name !== 'string') name = '' + name;
            var ds = decls(this), old = this.getPropertyValue(name), kept = newList();
            for (var i = 0; i < ds.n; i++) if (ds[i].name !== name) listAdd(kept, ds[i]);
            if (kept.n !== ds.n) storeDecls(this, kept);
            return old;
        },
        item: function (i) {
            if (styleNative) return styleRead(this, 'item', i >>> 0);
            var ds = keptDecls(this); i = i >>> 0; return i < ds.n ? ds[i].name : '';
        }
    };
    Object.keys(styleMethods).forEach(function (k) { CSSStyleDeclaration.prototype[k] = styleMethods[k]; });
    getter(CSSStyleDeclaration.prototype, 'length', function () {
        return styleNative ? styleRead(this, 'length', 0) : keptDecls(this).n;
    });
    accessor(CSSStyleDeclaration.prototype, 'cssText', function () {
        if (styleNative) return styleRead(this, 'text', '');
        return this[OWNER].getAttribute('style') ? serializeDecls(keptDecls(this)) : '';
    }, function (v) { this[OWNER].setAttribute('style', v == null ? '' : String(v)); });
    // Property names (el.style.backgroundColor) go through a Proxy, so any
    // CSS property reads and writes without a per-property table.
    var styles = new WeakMap();
    function styleFor(el) {
        var st = styles.get(el);
        if (st) return st;
        var target = Object.create(CSSStyleDeclaration.prototype);
        Object.defineProperty(target, OWNER, { value: el });
        st = new Proxy(target, {
            get: function (t, p) {
                if (typeof p !== 'string' || p in t) return Reflect.get(t, p, st);
                if (/^\d+$/.test(p)) return t.item(Number(p)) || undefined;
                return t.getPropertyValue(cssName(p));
            },
            set: function (t, p, v) {
                if (typeof p !== 'string' || p in t) return Reflect.set(t, p, v, st);
                // `setProperty(name, v)` with no priority, without the method call (NATIVE-SETPROPERTY).
                if (styleNative) styleWrite(t[OWNER], 'set', cssName(p), v == null ? '' : styleString(v), '');
                else t.setProperty(cssName(p), v);
                return true;
            }
        });
        styles.set(el, st);
        return st;
    }
    accessor(Element.prototype, 'style', function () { slotOf(this); return styleFor(this); },
        function (v) { this.style.cssText = v; });

