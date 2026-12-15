// navigator's identity: userAgent, appVersion, vendor, product, productSub and
// userAgentData, all from one profile (docs/NETWORK_IDENTITY.md,
// rustkit_common::identity), so the page reads exactly what the HTTP layer
// sends in User-Agent and Sec-CH-UA. Run before web_platform.js, whose
// fallbacks then leave these names alone, and again with the host's
// configured user agent (`DomBindings::set_user_agent`). The placeholder in the
// last line becomes the identity JSON (a string literal) before it runs; it
// leaves no global behind.
(function (g, json) {
    function freezeBrands(list) {
        return Object.freeze(list.map(function (b) {
            return Object.freeze({ brand: b.brand, version: b.version });
        }));
    }
    function makeUAData(d) {
        var brands = freezeBrands(d.brands);
        var low = { brands: brands, mobile: d.mobile, platform: d.platform };
        // NavigatorUAData (UA-CH §6.1). High-entropy values come from the same
        // profile; `platformVersion` is not reported (the spec lets a user
        // agent leave a hint out).
        var high = {
            architecture: d.architecture, bitness: d.bitness, model: d.model, wow64: d.wow64,
            uaFullVersion: d.uaFullVersion, formFactors: Object.freeze(d.formFactors.slice()),
            fullVersionList: freezeBrands(d.fullVersionList)
        };
        var proto = {
            getHighEntropyValues: function (hints) {
                var out = { brands: brands, mobile: d.mobile, platform: d.platform };
                var list = hints == null ? [] : Array.prototype.slice.call(hints);
                for (var i = 0; i < list.length; i++) {
                    var k = String(list[i]);
                    if (Object.prototype.hasOwnProperty.call(high, k)) out[k] = high[k];
                }
                return Promise.resolve(out);
            },
            toJSON: function () { return { brands: brands, mobile: d.mobile, platform: d.platform }; }
        };
        Object.defineProperty(proto, Symbol.toStringTag, { value: 'NavigatorUAData', configurable: true });
        var data = Object.create(proto);
        Object.keys(low).forEach(function (k) {
            Object.defineProperty(data, k, { value: low[k], enumerable: true, configurable: true });
        });
        return data;
    }
    (function apply() {
        var id = JSON.parse(json), nav = g.navigator;
        if (!nav) return;
        function set(name, value) {
            Object.defineProperty(nav, name, { value: value, writable: true, configurable: true, enumerable: true });
        }
        set('userAgent', id.userAgent);
        set('appVersion', id.appVersion);
        set('vendor', id.vendor);
        set('product', id.product);
        set('productSub', id.productSub);
        var data = id.uaData ? makeUAData(id.uaData) : undefined;
        // [SecureContext] in Chromium: absent outside a secure context.
        Object.defineProperty(nav, 'userAgentData', {
            get: function () { return data && g.isSecureContext ? data : undefined; },
            configurable: true, enumerable: true
        });
    })();
})(globalThis, __RK_IDENTITY__);
