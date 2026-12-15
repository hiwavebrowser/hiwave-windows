// HiWave jsbench --work-counters: what a workload reads of time and chance is fixed, so the same
// workload runs the same work on every run (P4 work counters). Math.random is JetStream's own
// deterministic generator (JetStreamDriver.js, `deterministicRandom`); every clock reads a fixed
// start plus one millisecond per read; `new Date()` without arguments is that clock. jsbench also
// sets TZ=UTC, so local time is the same on every host.
(function () {
    var seed = 49734321;
    Math.random = function () {
        // Robert Jenkins' 32 bit integer hash function (JetStreamDriver.js).
        seed = ((seed + 0x7ed55d16) + (seed << 12)) & 0xffffffff;
        seed = ((seed ^ 0xc761c23c) ^ (seed >>> 19)) & 0xffffffff;
        seed = ((seed + 0x165667b1) + (seed << 5)) & 0xffffffff;
        seed = ((seed + 0xd3a2646c) ^ (seed << 9)) & 0xffffffff;
        seed = ((seed + 0xfd7046c5) + (seed << 3)) & 0xffffffff;
        seed = ((seed ^ 0xb55a4f09) ^ (seed >>> 16)) & 0xffffffff;
        return (seed & 0xfffffff) / 0x10000000;
    };
    var clock = 1700000000000;
    function now() { clock += 1; return clock; }
    var RealDate = Date;
    function FixedDate() {
        if (!new.target) return new RealDate(now()).toString();
        // For new.target, as the real Date: `class D extends Date` makes Ds.
        return Reflect.construct(RealDate, arguments.length === 0 ? [now()] : arguments, new.target);
    }
    FixedDate.prototype = RealDate.prototype;
    FixedDate.now = now;
    FixedDate.UTC = RealDate.UTC;
    FixedDate.parse = RealDate.parse;
    globalThis.Date = FixedDate;
    globalThis.performance = { now: function () { return now() - 1700000000000; } };
})();
