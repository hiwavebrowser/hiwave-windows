// Media Source Extensions (MEDIA-AVF Milestone 2, docs/design/MEDIA_AVF.md §4.2):
// MediaSource, SourceBuffer, SourceBufferList and navigator.mediaCapabilities.
//
// Types are answered by the engine (`__rk.mediaCall` op `mseType`, web_media.rs): yes
// only to what RustKit demuxes and decodes. A MediaSource opens when the engine attaches
// it (`__rk.mseOpen`). Its SourceBuffers' coded frames live in rustkit_media::mse
// (`mse*` ops), freed with the MediaSource's native handle. Every event the MSE spec
// queues runs from its own setTimeout(0) task, in Chrome 148's order
// (docs/diagnostics/2026-12-07/media_mse_cft148.json).
(function (g) {
    'use strict';
    var call = __rk.mediaCall;
    var makeHandle = g.__rustkit_mse_handle;
    delete g.__rustkit_mse_handle;
    var timeRanges = __rk.timeRanges;
    var binary = __rk.binaryDecode;
    var post = g.setTimeout;
    function task(f) { post(f, 0); }
    var ET = g.EventTarget;
    var KEY = {};
    var STATE = new WeakMap();
    function dom(msg, name) { return new g.DOMException(msg, name); }
    function hide(o, name, v) { Object.defineProperty(o, name, { value: v, writable: true, configurable: true }); }
    function needArgs(n, want, iface, method) {
        if (n < want) {
            throw new TypeError("Failed to execute '" + method + "' on '" + iface + "': " + want +
                " argument" + (want > 1 ? 's' : '') + " required, but only " + n + " present.");
        }
    }
    function state(o, iface) {
        var s = STATE.get(o);
        if (!s) throw new TypeError('Illegal invocation');
        return s;
    }
    function supported(type) { return call(0, 0, 'mseType', String(type)) === true; }
    // on<type> handler attributes: each runs from a listener added at construction.
    function handlers(proto, types) {
        types.forEach(function (t) {
            Object.defineProperty(proto, 'on' + t, {
                get: function () { return state(this).on[t] || null; },
                set: function (h) { state(this).on[t] = typeof h === 'function' ? h : null; },
                enumerable: true, configurable: true
            });
        });
    }
    function wire(obj, st, types) {
        st.on = {};
        types.forEach(function (t) {
            obj.addEventListener(t, function (e) { var h = st.on[t]; if (h) h.call(obj, e); });
        });
    }
    function fire(target, type) { target.dispatchEvent(new g.Event(type)); }
    function fireLater(target, type) { task(function () { fire(target, type); }); }
    function tag(C, name) {
        Object.defineProperty(C.prototype, Symbol.toStringTag, { value: name });
        hide(g, name, C);
    }

    // ---- SourceBufferList (MSE §2.4)
    var LIST_EVENTS = ['addsourcebuffer', 'removesourcebuffer'];
    class SourceBufferList extends ET {
        constructor(key) {
            if (key !== KEY) throw new TypeError('Illegal constructor');
            super();
            var st = { items: [] };
            STATE.set(this, st);
            wire(this, st, LIST_EVENTS);
        }
        get length() { return state(this).items.length; }
    }
    handlers(SourceBufferList.prototype, LIST_EVENTS);
    tag(SourceBufferList, 'SourceBufferList');

    // ---- SourceBuffer (MSE §2.3); made only by addSourceBuffer.
    var SB_EVENTS = ['updatestart', 'update', 'updateend', 'error', 'abort'];
    function sbError(method, msg, name) {
        var text = "Failed to execute '" + method + "' on 'SourceBuffer': " + msg;
        return name ? dom(text, name) : new TypeError(text);
    }
    function sbSetError(attr, msg, name) {
        var text = "Failed to set the '" + attr + "' property on 'SourceBuffer': " + msg;
        return name ? dom(text, name) : new TypeError(text);
    }
    var GONE = 'This SourceBuffer has been removed from the parent media source.';
    var BUSY = 'This SourceBuffer is still processing an \'appendBuffer\' or \'remove\' operation.';
    // MSE §3.5.4 prepare append and the setters' shared steps: an ended MediaSource
    // opens again.
    function reopen(ms) {
        var m = STATE.get(ms);
        if (m.readyState === 'ended') {
            m.readyState = 'open';
            fireLater(ms, 'sourceopen');
        }
    }
    function settable(sb, attr) {
        var st = state(sb);
        if (st.removed) throw sbSetError(attr, GONE, 'InvalidStateError');
        if (st.updating) throw sbSetError(attr, BUSY, 'InvalidStateError');
        return st;
    }
    // The end of an append or remove: update then updateend.
    function done(sb, st) {
        st.updating = false;
        st.removing = false;
        fire(sb, 'update');
        fire(sb, 'updateend');
    }
    class SourceBuffer extends ET {
        constructor(key, ms, index) {
            if (key !== KEY) throw new TypeError('Illegal constructor');
            super();
            var st = {
                ms: ms, index: index, removed: false, updating: false, removing: false, run: 0, active: false,
                mode: 'segments', offset: 0, windowStart: 0, windowEnd: Infinity
            };
            STATE.set(this, st);
            wire(this, st, SB_EVENTS);
        }
        get updating() { return state(this).updating; }
        get mode() { return state(this).mode; }
        set mode(v) {
            var st = settable(this, 'mode');
            v = String(v);
            if (v !== 'segments' && v !== 'sequence') return;
            reopen(st.ms);
            st.mode = v;
            call(0, 0, 'mseMode', STATE.get(st.ms).id, st.index, v === 'sequence');
        }
        get timestampOffset() { return state(this).offset; }
        set timestampOffset(v) {
            var st = state(this);
            v = Number(v);
            if (!isFinite(v)) throw sbSetError('timestampOffset', 'The provided double value is non-finite.');
            settable(this, 'timestampOffset');
            reopen(st.ms);
            st.offset = v;
            call(0, 0, 'mseOffset', STATE.get(st.ms).id, st.index, v);
        }
        get appendWindowStart() { return state(this).windowStart; }
        set appendWindowStart(v) {
            var st = state(this);
            v = Number(v);
            if (!isFinite(v)) throw sbSetError('appendWindowStart', 'The provided double value is non-finite.');
            settable(this, 'appendWindowStart');
            if (v < 0 || v >= st.windowEnd) {
                throw sbSetError('appendWindowStart', 'The value provided (' + v + ') is outside the range [0, ' + st.windowEnd + ').');
            }
            st.windowStart = v;
        }
        get appendWindowEnd() { return state(this).windowEnd; }
        set appendWindowEnd(v) {
            var st = state(this);
            v = Number(v);
            settable(this, 'appendWindowEnd');
            if (v !== v) throw sbSetError('appendWindowEnd', 'The value provided is NaN.');
            if (v <= st.windowStart) {
                throw sbSetError('appendWindowEnd', 'The value provided (' + v + ') is less than or equal to the minimum value (' + st.windowStart + ').');
            }
            st.windowEnd = v;
        }
        get buffered() {
            var st = state(this);
            if (st.removed) throw dom("Failed to read the 'buffered' property from 'SourceBuffer': " + GONE, 'InvalidStateError');
            var m = STATE.get(st.ms);
            var list = JSON.parse(call(0, 0, 'mseBuffered', m.id, st.index, m.readyState === 'ended') || '[]');
            return timeRanges(list.map(function (r) { return [r[0], r[1] === null ? Infinity : r[1]]; }));
        }
        appendBuffer(data) {
            var sb = this, st = state(this);
            needArgs(arguments.length, 1, 'SourceBuffer', 'appendBuffer');
            if (!(data instanceof ArrayBuffer) && !ArrayBuffer.isView(data)) {
                throw sbError('appendBuffer', "The provided value is not of type '(ArrayBuffer or ArrayBufferView)'.");
            }
            // MSE §3.5.4 prepare append.
            if (st.removed) throw sbError('appendBuffer', GONE, 'InvalidStateError');
            if (st.updating) throw sbError('appendBuffer', BUSY, 'InvalidStateError');
            var m = STATE.get(st.ms);
            if (m.errored) throw sbError('appendBuffer', 'The HTMLMediaElement.error attribute is not null.', 'InvalidStateError');
            reopen(st.ms);
            // MSE §3.5.13 coded frame eviction, at the attached element's playback
            // position (0 until the attach supplies one).
            var size = data.byteLength;
            if (!call(0, 0, 'mseEvict', m.id, st.index, m.now || 0, size)) {
                throw sbError('appendBuffer', 'The SourceBuffer is full, and cannot free space to append additional buffers.', 'QuotaExceededError');
            }
            var bytes = binary(data);
            st.updating = true;
            var run = ++st.run;
            task(function () {
                fire(sb, 'updatestart');
                task(function () {
                    if (st.run !== run || st.removed) return;
                    var out = call(0, 0, 'mseAppend', m.id, st.index, st.windowStart, st.windowEnd, bytes);
                    if (out === null || out === undefined) {
                        // MSE §3.5.3 append error, then end of stream with "decode".
                        st.updating = false;
                        fire(sb, 'error');
                        fire(sb, 'updateend');
                        m.errored = true;
                        endStream(st.ms);
                        return;
                    }
                    var got = JSON.parse(out);
                    st.offset = got.offset;
                    if (got.init) {
                        // MSE §3.5.7 initialization segment received. The attached element
                        // reads it (and the video size) through __rk.mseStatus.
                        m.init = true;
                        if (got.video) m.video = got.video;
                        if (m.duration !== m.duration) m.duration = got.duration === null ? Infinity : got.duration;
                        if (!st.active) {
                            st.active = true;
                            var active = state(m.active);
                            active.items.push(sb);
                            active.items.sort(function (x, y) { return state(x).index - state(y).index; });
                            fireLater(m.active, 'addsourcebuffer');
                        }
                    }
                    done(sb, st);
                });
            });
        }
        abort() {
            var st = state(this);
            if (st.removed) throw sbError('abort', GONE, 'InvalidStateError');
            if (STATE.get(st.ms).readyState !== 'open') {
                throw sbError('abort', "The parent media source's readyState is not 'open'.", 'InvalidStateError');
            }
            if (st.removing) throw sbError('abort', 'The SourceBuffer is processing a \'remove\' operation.', 'InvalidStateError');
            if (st.updating) {
                st.run++;
                st.updating = false;
                fireLater(this, 'abort');
                fireLater(this, 'updateend');
            }
            call(0, 0, 'mseReset', STATE.get(st.ms).id, st.index);
            st.windowStart = 0;
            st.windowEnd = Infinity;
        }
        remove(start, end) {
            var sb = this, st = state(this);
            needArgs(arguments.length, 2, 'SourceBuffer', 'remove');
            start = Number(start);
            end = Number(end);
            if (!isFinite(start)) throw sbError('remove', 'The provided double value is non-finite.');
            if (st.removed) throw sbError('remove', GONE, 'InvalidStateError');
            if (st.updating) throw sbError('remove', BUSY, 'InvalidStateError');
            var m = STATE.get(st.ms);
            if (m.duration !== m.duration) throw sbError('remove', 'The MediaSource duration is NaN.');
            if (start < 0 || start > m.duration) {
                throw sbError('remove', 'The start provided (' + start + ') is outside the range (0, ' + m.duration + ').');
            }
            if (!(end > start)) {
                throw sbError('remove', 'The end value provided (' + end + ') must be greater than the start value provided (' + start + ').');
            }
            reopen(st.ms);
            st.updating = true;
            st.removing = true;
            var run = ++st.run;
            task(function () {
                fire(sb, 'updatestart');
                task(function () {
                    if (st.run !== run || st.removed) return;
                    call(0, 0, 'mseRemove', m.id, st.index, start, end);
                    done(sb, st);
                });
            });
        }
        // MSE §3.2 changeType: the next initialization segment may be of `type`. Every
        // supported type is taken (Chrome 148 takes audio on a video buffer too); the
        // parser starts over and the mode stays (fMP4 carries its own timestamps).
        changeType(type) {
            var st = state(this);
            needArgs(arguments.length, 1, 'SourceBuffer', 'changeType');
            type = String(type);
            if (type === '') throw sbError('changeType', 'The type provided is empty.');
            if (st.removed) throw sbError('changeType', GONE, 'InvalidStateError');
            if (st.updating) throw sbError('changeType', BUSY, 'InvalidStateError');
            if (!supported(type)) {
                throw sbError('changeType', "The type provided ('" + type + "') is not supported for SourceBuffer.", 'NotSupportedError');
            }
            reopen(st.ms);
            call(0, 0, 'mseReset', STATE.get(st.ms).id, st.index);
        }
    }
    handlers(SourceBuffer.prototype, SB_EVENTS);
    tag(SourceBuffer, 'SourceBuffer');

    // ---- MediaSource (MSE §2.2)
    var MS_EVENTS = ['sourceopen', 'sourceended', 'sourceclose'];
    function notOpen(method) {
        return dom("Failed to execute '" + method + "' on 'MediaSource': The MediaSource's readyState is not 'open'.", 'InvalidStateError');
    }
    // MSE §2.2 end of stream: ended, and with no error the duration runs to the highest
    // buffered end.
    function endStream(ms, highest) {
        var m = STATE.get(ms);
        if (highest) {
            // Ended, the MediaSource's last range runs to the highest end of any track.
            var list = JSON.parse(call(0, 0, 'mseBuffered', m.id, -1, true) || '[]');
            if (list.length) m.duration = list[list.length - 1][1];
        }
        m.readyState = 'ended';
        fireLater(ms, 'sourceended');
    }
    class MediaSource extends ET {
        constructor() {
            super();
            var id = call(0, 0, 'mseNew');
            var st = {
                readyState: 'closed', duration: NaN, buffers: new SourceBufferList(KEY), active: new SourceBufferList(KEY),
                id: id, handle: makeHandle(id), errored: false
            };
            STATE.set(this, st);
            wire(this, st, MS_EVENTS);
        }
        get readyState() { return state(this).readyState; }
        get sourceBuffers() { return state(this).buffers; }
        get activeSourceBuffers() { return state(this).active; }
        get duration() { return state(this).duration; }
        set duration(v) {
            var st = state(this);
            v = Number(v);
            if (v !== v || v < 0) {
                throw new TypeError("Failed to set the 'duration' property on 'MediaSource': The value provided (" + v + ") is negative or NaN.");
            }
            if (st.readyState !== 'open') {
                throw dom("Failed to set the 'duration' property on 'MediaSource': The MediaSource's readyState is not 'open'.", 'InvalidStateError');
            }
            if (state(st.buffers).items.some(function (sb) { return state(sb).updating; })) {
                throw dom("Failed to set the 'duration' property on 'MediaSource': The 'updating' attribute is true on one or more of this MediaSource's SourceBuffers.", 'InvalidStateError');
            }
            // MSE §2.4.6 duration change: not below a buffered frame's start.
            if (v < call(0, 0, 'mseHighestPts', st.id)) {
                throw dom("Failed to set the 'duration' property on 'MediaSource': Setting duration below highest presentation timestamp of any buffered coded frames is disallowed. Instead, first do asynchronous remove(newDuration, oldDuration) on all sourceBuffers, where newDuration < oldDuration.", 'InvalidStateError');
            }
            st.duration = v;
        }
        addSourceBuffer(type) {
            var st = state(this);
            needArgs(arguments.length, 1, 'MediaSource', 'addSourceBuffer');
            type = String(type);
            if (type === '') throw new TypeError("Failed to execute 'addSourceBuffer' on 'MediaSource': The type provided is empty.");
            if (!supported(type)) {
                throw dom("Failed to execute 'addSourceBuffer' on 'MediaSource': The type provided ('" + type + "') is unsupported.", 'NotSupportedError');
            }
            if (st.readyState !== 'open') throw notOpen('addSourceBuffer');
            var sb = new SourceBuffer(KEY, this, call(0, 0, 'mseAdd', st.id));
            state(st.buffers).items.push(sb);
            fireLater(st.buffers, 'addsourcebuffer');
            return sb;
        }
        removeSourceBuffer(sb) {
            var st = state(this);
            needArgs(arguments.length, 1, 'MediaSource', 'removeSourceBuffer');
            if (!(sb instanceof SourceBuffer)) {
                throw new TypeError("Failed to execute 'removeSourceBuffer' on 'MediaSource': parameter 1 is not of type 'SourceBuffer'.");
            }
            var items = state(st.buffers).items, at = items.indexOf(sb);
            if (at < 0) {
                throw dom("Failed to execute 'removeSourceBuffer' on 'MediaSource': The SourceBuffer provided is not contained in this MediaSource.", 'NotFoundError');
            }
            var b = state(sb);
            if (b.updating) {
                b.run++;
                b.updating = false;
                b.removing = false;
                fireLater(sb, 'abort');
                fireLater(sb, 'updateend');
            }
            var active = state(st.active).items, ai = active.indexOf(sb);
            if (ai >= 0) {
                active.splice(ai, 1);
                fireLater(st.active, 'removesourcebuffer');
            }
            items.splice(at, 1);
            fireLater(st.buffers, 'removesourcebuffer');
            b.removed = true;
            call(0, 0, 'mseDrop', st.id, b.index);
        }
        endOfStream(error) {
            var st = state(this);
            if (st.readyState !== 'open') throw notOpen('endOfStream');
            if (state(st.buffers).items.some(function (sb) { return state(sb).updating; })) {
                throw dom("Failed to execute 'endOfStream' on 'MediaSource': The 'updating' attribute is true on one or more of this MediaSource's SourceBuffers.", 'InvalidStateError');
            }
            if (error !== undefined && error !== 'network' && error !== 'decode') {
                throw new TypeError("Failed to execute 'endOfStream' on 'MediaSource': The provided value '" + error + "' is not a valid enum value of type EndOfStreamError.");
            }
            if (error === 'decode') st.errored = true;
            endStream(this, error === undefined);
        }
        setLiveSeekableRange(start, end) {
            needArgs(arguments.length, 2, 'MediaSource', 'setLiveSeekableRange');
            if (state(this).readyState !== 'open') throw notOpen('setLiveSeekableRange');
        }
        clearLiveSeekableRange() {
            if (state(this).readyState !== 'open') throw notOpen('clearLiveSeekableRange');
        }
        static isTypeSupported(type) {
            needArgs(arguments.length, 1, 'MediaSource', 'isTypeSupported');
            return supported(type);
        }
        // No MediaSource in workers: pages keep the main-thread path.
        static get canConstructInDedicatedWorker() { return false; }
    }
    handlers(MediaSource.prototype, MS_EVENTS);
    tag(MediaSource, 'MediaSource');
    // The engine's attach (HTML media element load with a MediaSource object URL):
    // readyState open, then sourceopen.
    __rk.mseOpen = function (ms) {
        var st = STATE.get(ms);
        if (!st || st.readyState !== 'closed') return false;
        st.readyState = 'open';
        fireLater(ms, 'sourceopen');
        return true;
    };

    // ---- The element attach (MSE §2.4.1 attaching to a media element). An object URL
    // made for a MediaSource names it until revoked (the URL holds it, as in Chrome);
    // the engine's load of a blob: URL asks here first. Attached MediaSources are held by
    // id while their element keeps them.
    var URLS = new Map(), ATTACHED = new Map();
    var makeObjectURL = URL.createObjectURL, revokeURL = URL.revokeObjectURL;
    URL.createObjectURL = function createObjectURL(object) {
        var url = makeObjectURL.apply(this, arguments);
        if (object !== null && typeof object === 'object' && STATE.has(object) && object instanceof MediaSource) {
            URLS.set(String(url), object);
        }
        return url;
    };
    URL.revokeObjectURL = function revokeObjectURL(url) {
        URLS.delete(String(url).split('#')[0]);
        return revokeURL.apply(this, arguments);
    };
    // -1: no MediaSource's URL (the load fetches it as any URL); -2: that MediaSource is
    // not closed (attached elsewhere): the load fails; else its id, opened.
    __rk.mseAttach = function (url) {
        var ms = URLS.get(String(url).split('#')[0]);
        if (!ms) return -1;
        var m = STATE.get(ms);
        if (m.readyState !== 'closed') return -2;
        ATTACHED.set(m.id, ms);
        __rk.mseOpen(ms);
        return m.id;
    };
    // MSE §2.4.2 detaching from a media element, run inside the element's load (between
    // its `abort` and `emptied`, as Chrome 148 orders them): closed, duration NaN, every
    // SourceBuffer removed, then sourceclose.
    __rk.mseDetach = function (id) {
        var ms = ATTACHED.get(id);
        if (!ms) return;
        ATTACHED.delete(id);
        var m = STATE.get(ms);
        m.readyState = 'closed';
        m.duration = NaN;
        m.init = false;
        m.video = null;
        var active = state(m.active).items;
        while (active.length) {
            active.pop();
            fire(m.active, 'removesourcebuffer');
        }
        var items = state(m.buffers).items;
        while (items.length) {
            var sb = items.pop(), b = state(sb);
            if (b.updating) {
                b.run++;
                b.updating = false;
                b.removing = false;
            }
            b.removed = true;
            call(0, 0, 'mseDrop', m.id, b.index);
            fire(m.buffers, 'removesourcebuffer');
        }
        fire(ms, 'sourceclose');
    };
    // The attached MediaSource's buffered ranges, for its element's `buffered` getter
    // (dom.rs); null once it is detached.
    __rk.mseRanges = function (id) {
        var ms = ATTACHED.get(id);
        if (!ms) return null;
        var m = STATE.get(ms);
        return m.init ? JSON.parse(call(0, 0, 'mseBuffered', m.id, -1, m.readyState === 'ended') || '[]') : [];
    };
    // The attached element took a decode error: appends throw from here on.
    __rk.mseErrored = function (id) {
        var ms = ATTACHED.get(id);
        if (ms) STATE.get(ms).errored = true;
    };
    // What the attached element reads, as JSON: the MediaSource's readyState and duration
    // ("Infinity" or null for NaN), whether an init segment came, the video size, and the
    // buffered ranges (MSE §2.4.4 HTMLMediaElement.buffered). `now`: the element's
    // playback position, where coded frame eviction keeps data.
    __rk.mseStatus = function (id, now) {
        var ms = ATTACHED.get(id);
        if (!ms) return null;
        var m = STATE.get(ms);
        if (typeof now === 'number' && now === now) m.now = now;
        var ended = m.readyState === 'ended';
        var list = m.init ? JSON.parse(call(0, 0, 'mseBuffered', m.id, -1, ended) || '[]') : [];
        var d = m.duration;
        return JSON.stringify({
            state: m.readyState, duration: d === Infinity ? 'Infinity' : (d === d ? d : null),
            init: !!m.init, video: m.video || null, buffered: list
        });
    };

    // ---- navigator.mediaCapabilities (Media Capabilities §3), decodingInfo answered
    // from the same table: media-source from isTypeSupported, file from canPlayType.
    function MediaCapabilities(key) {
        if (key !== KEY) throw new TypeError('Illegal constructor');
    }
    MediaCapabilities.prototype.decodingInfo = function decodingInfo(config) {
        try {
            needArgs(arguments.length, 1, 'MediaCapabilities', 'decodingInfo');
            if (!config || typeof config !== 'object') {
                throw new TypeError("Failed to execute 'decodingInfo' on 'MediaCapabilities': The provided value is not of type 'MediaDecodingConfiguration'.");
            }
            var type = config.type;
            if (type !== 'file' && type !== 'media-source' && type !== 'webrtc') {
                throw new TypeError("Failed to execute 'decodingInfo' on 'MediaCapabilities': The provided value '" + type + "' is not a valid enum value of type MediaDecodingType.");
            }
            if (!config.video && !config.audio) {
                throw new TypeError("Failed to execute 'decodingInfo' on 'MediaCapabilities': The configuration dictionary has neither |video| nor |audio| specified.");
            }
            var ok = true;
            [config.video, config.audio].forEach(function (c) {
                if (!c) return;
                if (typeof c.contentType !== 'string' || c.contentType === '') {
                    throw new TypeError("Failed to execute 'decodingInfo' on 'MediaCapabilities': The contentType is not a valid MIME type.");
                }
                var yes = type === 'media-source' ? supported(c.contentType)
                    : type === 'file' ? call(0, 0, 'canPlayType', c.contentType) !== '' : false;
                ok = ok && yes;
            });
            var configuration = {};
            Object.keys(config).forEach(function (k) { configuration[k] = config[k]; });
            return Promise.resolve({ supported: ok, smooth: ok, powerEfficient: ok, configuration: configuration });
        } catch (e) {
            return Promise.reject(e);
        }
    };
    Object.defineProperty(MediaCapabilities.prototype, Symbol.toStringTag, { value: 'MediaCapabilities' });
    hide(g, 'MediaCapabilities', MediaCapabilities);
    var capabilities = new MediaCapabilities(KEY);
    var nav = g.navigator;
    if (nav) {
        var host = Object.getPrototypeOf(nav) && Object.getPrototypeOf(nav) !== Object.prototype ? Object.getPrototypeOf(nav) : nav;
        Object.defineProperty(host, 'mediaCapabilities', { get: function () { return capabilities; }, enumerable: true, configurable: true });
    }
})(globalThis);
