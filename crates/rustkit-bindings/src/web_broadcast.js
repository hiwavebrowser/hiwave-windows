// BroadcastChannel (HTML §9.6), the page side; the hub is broadcast_host.rs.
//
// A channel's key is [storage partition, origin, name]. The hub makes it
// from what the engine set on this realm (its origin, and for a frame the
// top-level document's), never from `location` or `top`, which page script
// can redefine here: this side passes only the name. The partition is the
// top-level document's origin (a same-origin frame shares it; a frame of a
// different top-level page does not, as in Chrome's storage partitioning).
// An opaque origin matches nothing outside its own realm. The `origin` on a
// delivered event is the sender's, from the engine too.
//
// postMessage structured-clones the message here (structured_clone.js: a
// DataCloneError is thrown to the caller, nothing is sent) and hands the
// string to the hub, which queues it for every OTHER open channel with the
// key, in channel creation order, in this realm and every other. Each realm's
// inbox is drained by `__rk.broadcastPump` at the top of its tree's timer
// turn, so a message is a task: it runs after the posting script, its
// microtasks and a setTimeout(0) queued before it (Chrome 148 orders it the
// same). A channel closed before its message is delivered gets nothing.
//
// Stated limits: a message waits for the receiving view's next live turn
// (a background tab whose loop does not turn receives it when it does). A
// MessagePort cannot be sent (DataCloneError, as structured_clone.js does).
(function (g) {
    var EventTarget = g.EventTarget, MessageEvent = g.MessageEvent;
    var sc = g.__rk_sc;
    if (typeof EventTarget !== 'function' || typeof MessageEvent !== 'function' || !sc) return;
    if (typeof g.__rustkit_bc_open !== 'function') return;
    var open = g.__rustkit_bc_open, post = g.__rustkit_bc_post, close = g.__rustkit_bc_close, poll = g.__rustkit_bc_poll;
    // Captured once; page script does not get the bridge.
    ['open', 'post', 'close', 'poll'].forEach(function (n) { delete g['__rustkit_bc_' + n]; });
    // The built-ins used here, held from install: page script that replaces them later does not reach
    // the channel records.
    var uncurry = Function.prototype.bind.bind(Function.prototype.call);
    var jsonParse = JSON.parse, isArray = Array.isArray, toString = String;
    var construct = Reflect.construct, objCreate = Object.create;
    var dispatch = uncurry(EventTarget.prototype.dispatchEvent), listen = uncurry(EventTarget.prototype.addEventListener);
    var later = g.setTimeout, wakeSoon = __rk.wakeSoon, reportError = __rk.reportError, DOMExc = g.DOMException;

    // Channel state by object, and live channels by hub id (for delivery).
    var STATES = new WeakMap(), getState = uncurry(WeakMap.prototype.get), setState = uncurry(WeakMap.prototype.set);
    var LIVE = objCreate(null);
    function state(self, method) {
        var s = getState(STATES, self);
        if (!s) throw new TypeError("Failed to execute '" + method + "' on 'BroadcastChannel': Illegal invocation");
        return s;
    }

    function BroadcastChannel(name) {
        if (new.target === undefined) {
            throw new TypeError("Failed to construct 'BroadcastChannel': Please use the 'new' operator, this DOM object constructor cannot be called as a function.");
        }
        if (arguments.length < 1) {
            throw new TypeError("Failed to construct 'BroadcastChannel': 1 argument required, but only 0 present.");
        }
        var self = construct(EventTarget, [], new.target);
        var n = toString(name);
        var id = open(n);
        var s = { id: id, name: n, closed: false, onmessage: null, onmessageerror: null, reg: {} };
        setState(STATES, self, s);
        LIVE[id] = self;
        return self;
    }
    Object.setPrototypeOf(BroadcastChannel.prototype, EventTarget.prototype);
    Object.setPrototypeOf(BroadcastChannel, EventTarget);
    Object.defineProperty(BroadcastChannel.prototype, Symbol.toStringTag, { value: 'BroadcastChannel', configurable: true });

    function method(name, fn) {
        Object.defineProperty(BroadcastChannel.prototype, name, { value: fn, writable: true, configurable: true, enumerable: true });
    }
    Object.defineProperty(BroadcastChannel.prototype, 'name', {
        configurable: true, enumerable: true,
        get: function () { return state(this, 'name').name; }
    });
    method('postMessage', function postMessage(message) {
        var s = state(this, 'postMessage');
        if (arguments.length < 1) {
            throw new TypeError("Failed to execute 'postMessage' on 'BroadcastChannel': 1 argument required, but only 0 present.");
        }
        if (s.closed) {
            throw new DOMExc("Failed to execute 'postMessage' on 'BroadcastChannel': Channel is closed", 'InvalidStateError');
        }
        var data = sc.serialize(message, [], 'BroadcastChannel');
        post(s.id, data);
        // A channel of this realm may be a receiver: its tree gets a turn.
        wakeSoon();
    });
    method('close', function close_() {
        var s = state(this, 'close');
        if (s.closed) return;
        s.closed = true;
        delete LIVE[s.id];
        close(s.id);
    });
    function handler(type) {
        Object.defineProperty(BroadcastChannel.prototype, 'on' + type, {
            configurable: true, enumerable: true,
            get: function () { return state(this, 'on' + type)['on' + type]; },
            set: function (fn) {
                var s = state(this, 'on' + type), self = this;
                s['on' + type] = typeof fn === 'function' || (fn !== null && typeof fn === 'object') ? fn : null;
                if (!s.reg[type]) {
                    s.reg[type] = true;
                    listen(self, type, function (ev) {
                        var h = s['on' + type];
                        if (typeof h === 'function') return h.call(self, ev);
                    });
                }
            }
        });
    }
    handler('message');
    handler('messageerror');

    function fire(target, ev) {
        try { dispatch(target, ev); } catch (e) { try { reportError(e); } catch (_) {} }
    }

    function deliver(item) {
        var target = LIVE[item[0]];
        if (!target) return;
        var s = getState(STATES, target);
        // Closed after the message was queued: nothing (HTML §9.6, "closed flag").
        if (!s || s.closed) return;
        var data;
        try { data = sc.deserialize(item[1]); } catch (_) {
            fire(target, new MessageEvent('messageerror', { origin: item[2] }));
            return;
        }
        fire(target, new MessageEvent('message', { data: data, origin: item[2] }));
    }

    // Take what the hub queued for this realm's channels and queue one task each, behind the
    // tasks already queued (a setTimeout(0) set before the post runs first, as in Chrome 148).
    // Returns how many it took.
    __rk.broadcastPump = function () {
        var raw = poll();
        if (raw === '[]') return 0;
        var items = null;
        try { items = jsonParse(raw); } catch (_) {}
        if (!isArray(items)) return 0;
        for (var i = 0; i < items.length; i++) {
            later(deliver, 0, items[i]);
        }
        return items.length;
    };

    Object.defineProperty(g, 'BroadcastChannel', { value: BroadcastChannel, writable: true, configurable: true, enumerable: false });
})(globalThis);
