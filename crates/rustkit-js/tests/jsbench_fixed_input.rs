//! P4 work counters part 2: the counter gate's fixed JS input. `jsbench --work-counters` runs the
//! JIT plan's JetStream workloads with what they read of time and chance fixed
//! (`examples/jsbench_fixed.js`: JetStream's seeded `Math.random`, a clock that advances one
//! millisecond per read, `new Date()` on that clock), so two runs do the same work and count the
//! same. The probe reads every source the workloads use (`Math.random`, `Date.now`, `new Date()`,
//! `Date()`, `performance.now`) and spins on the clock as a wall-clock loop would: with the real
//! clock its result and its op count vary from run to run. The flag is read once per process, so
//! this is the only test in its binary and sets it first.
//!
//! Runs in: `cargo test -p rustkit-js --test jsbench_fixed_input` (the rustkit-js suite, gate
//! stage 1).

use rustkit_js::{bytecode_ops, JsRuntime, JsValue};

const PROBE: &str = "(function () {\
    var t0 = Date.now(), p0 = performance.now(), heads = 0, spin = 0;\
    for (var i = 0; i < 200; i++) { if (Math.random() < 0.5) heads++; }\
    while (Date.now() - t0 < 5) spin++;\
    var d = new Date();\
    return [heads, spin, d.getTime(), Date(), performance.now() - p0, d instanceof Date,\
            new Date(0).getTime(), new Date(2020, 0, 2).getDate(), typeof Date.UTC].join(' ');\
})()";

/// A fresh runtime set up as jsbench sets one up, then the probe: its result and its op count.
fn probe() -> (String, u64) {
    let mut rt = JsRuntime::new().unwrap();
    rt.evaluate_script(
        "if (typeof performance === 'undefined') globalThis.performance = { now: function () { return Date.now(); } };",
    )
    .unwrap();
    rt.evaluate_script(include_str!("../examples/jsbench_fixed.js"))
        .unwrap();
    let before = bytecode_ops().expect("counting is on");
    let got = match rt.evaluate_script(PROBE).unwrap() {
        JsValue::String(s) => s,
        other => format!("{other:?}"),
    };
    (got, bytecode_ops().unwrap().wrapping_sub(before))
}

#[test]
fn the_fixed_input_reads_the_same_time_and_chance_and_counts_the_same_ops() {
    assert_eq!(
        std::env::var_os("RUSTKIT_WORK_COUNTERS"),
        None,
        "run this test without the flag in the environment"
    );
    // SAFETY: the only test in this binary; nothing else reads the environment concurrently.
    unsafe { std::env::set_var("RUSTKIT_WORK_COUNTERS", "1") };
    let (a, ops_a) = probe();
    // Past the real clock's millisecond, so a probe on the real clock would read another time.
    std::thread::sleep(std::time::Duration::from_millis(20));
    let (b, ops_b) = probe();
    assert_eq!(a, b, "two runs read different time or chance");
    assert_eq!(ops_a, ops_b, "two runs counted {ops_a} then {ops_b} ops");
    let fields: Vec<&str> = a.split(' ').collect();
    // The clock advances one millisecond per read (`performance.now` reads it too), so the spin
    // ends after a fixed number of turns; dates still work.
    assert_eq!(fields[1], "3", "{a}");
    assert_eq!(
        &fields[fields.len() - 4..],
        ["true", "0", "2", "function"],
        "{a}"
    );
    // The fixed `Date` constructs for its `new.target`: a subclass of `Date` (as a workload may
    // declare) makes instances of the subclass, with or without arguments, as the real one does.
    // (Here, not in a test of its own: the flag above is read once per process.)
    let mut rt = JsRuntime::new().unwrap();
    rt.evaluate_script(include_str!("../examples/jsbench_fixed.js"))
        .unwrap();
    let sub = match rt
        .evaluate_script(
            "class D extends Date { year() { return this.getUTCFullYear(); } }\
             [new D(0) instanceof D, new D() instanceof D, typeof new D(0).year, new D(0).getUTCFullYear(), new D(0) instanceof Date].join()",
        )
        .unwrap()
    {
        JsValue::String(s) => s,
        other => format!("{other:?}"),
    };
    assert_eq!(sub, "true,true,function,1970,true");
}

