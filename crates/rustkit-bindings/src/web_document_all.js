// document.all: an HTMLAllCollection with the [[IsHTMLDDA]] slot (Annex B.3.6): typeof "undefined", falsy,
// == null, !== undefined. Pinned against Chrome for Testing 148.0.7778.216
// (docs/diagnostics/2026-12-16/document-all-cft148.json).
// Why: Polymer Resin's `d || d === document.all` guard took the sanitising branch for every undefined value when
// document.all was undefined, which blanked YouTube's /results.
// Not covered: document.all[0], document.all.name and document.all(0) (the object has no exotic [[Get]] or [[Call]]).
(function (g) {
    'use strict';
    var make = g.__rk_html_dda;
    try { delete g.__rk_html_dda; } catch (e) { /* kept: the page may not see it, but nothing breaks */ }
    if (typeof make !== 'function' || !g.Document || !g.Document.prototype) { return; }
    var NAMED = { a: 1, applet: 1, button: 1, embed: 1, form: 1, frame: 1, frameset: 1, iframe: 1, img: 1,
                  input: 1, map: 1, meta: 1, object: 1, select: 1, textarea: 1 };
    var owners = new WeakMap();
    function docOf(self) {
        var d = owners.get(self);
        if (!d) { throw new TypeError('Illegal invocation'); }
        return d;
    }
    function list(self) { return docOf(self).getElementsByTagName('*'); }
    function namedItem(self, name) {
        var all = list(self);
        name = String(name);
        for (var i = 0; i < all.length; i++) {
            var el = all[i];
            if (el.getAttribute('id') === name) { return el; }
            if (NAMED[el.localName] && el.getAttribute('name') === name) { return el; }
        }
        return null;
    }
    function HTMLAllCollection() {
        throw new TypeError("Failed to construct 'HTMLAllCollection': Illegal constructor");
    }
    var proto = HTMLAllCollection.prototype;
    var define = function (name, desc) { Object.defineProperty(proto, name, desc); };
    define('length', { get: function length() { return list(this).length; }, enumerable: true, configurable: true });
    define('item', { value: function item(index) {
        var n = Number(index);
        if (index === undefined || n !== n || String(n) !== String(index)) {
            return arguments.length === 0 ? null : namedItem(this, index);
        }
        return list(this)[n] || null;
    }, writable: true, enumerable: true, configurable: true });
    define('namedItem', { value: function namedItem_(name) { return namedItem(this, name); },
                          writable: true, enumerable: true, configurable: true });
    Object.defineProperty(proto.namedItem, 'name', { value: 'namedItem', configurable: true });
    define(Symbol.iterator, { value: function values() { return Array.prototype[Symbol.iterator].call(list(this)); },
                              writable: true, configurable: true });
    define(Symbol.toStringTag, { value: 'HTMLAllCollection', configurable: true });
    Object.defineProperty(g, 'HTMLAllCollection', { value: HTMLAllCollection, writable: true, configurable: true });
    var perDocument = new WeakMap();
    Object.defineProperty(g.Document.prototype, 'all', {
        get: function all_() {
            if (!(this instanceof g.Document)) {
                throw new TypeError("Failed to execute 'all' on 'Document': Illegal invocation");
            }
            var all = perDocument.get(this);
            if (all === undefined) { // not `!all`: the collection itself is falsy
                all = make();
                Object.setPrototypeOf(all, proto);
                owners.set(all, this);
                perDocument.set(this, all);
            }
            return all;
        }, enumerable: true, configurable: true
    });
})(globalThis);
