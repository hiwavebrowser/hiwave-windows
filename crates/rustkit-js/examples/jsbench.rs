//! JIT-plan measurement harness: runs a JetStream-style workload (script files that end by
//! defining `class Benchmark { runIteration() }`) in a fresh `JsRuntime` and prints one JSON line
//! with each iteration's wall time in ms. The timer wraps one `runIteration()` call only (no load,
//! no parse). `RUSTKIT_VM_STATS=1` adds the interpreter's opcode counters to stderr.
//!
//! `--work-counters` (P4, the counter gate's fixed JS input): what the workload reads of time and
//! chance is fixed (`jsbench_fixed.js`: JetStream's seeded `Math.random`, a clock that advances one
//! millisecond per read, `new Date()` on that clock; local time is UTC), the interpreter and collector count their work
//! (`RUSTKIT_WORK_COUNTERS=1`), and the line gains `work_counters` for the `--iterations` calls and
//! `load_work_counters` for loading the files, and `gc_final_live_bytes` (one collection after the
//! iterations, the benchmark still alive: the live heap it keeps): the same on every run. The iteration count is fixed;
//! nothing loops on the wall clock.
//!
//! cargo run --release -p rustkit-js --example jsbench -- --iterations 10 [--work-counters] [--data input.js] a.js b.js ...

use rustkit_js::{bytecode_ops, gc_work, vm_stats_ic_misses, vm_stats_opcodes, work_units, GcWork, JsRuntime};
use std::time::Instant;

fn main() {
    if std::env::args().any(|a| a == "--work-counters") {
        // Read once per process, by the first script run: set before the script thread exists.
        // SAFETY: no other thread is running yet.
        unsafe { std::env::set_var("RUSTKIT_WORK_COUNTERS", "1") };
        // Local time is UTC on every host, so `Date()` and the local-time methods read the same
        // everywhere: Boa's default host hook takes the offset from the host's time zone (TZ
        // honoured; checked with TZ=Asia/Kolkata: -330 without this, 0 with it).
        // SAFETY: as above.
        unsafe { std::env::set_var("TZ", "UTC") };
    }
    // Rule 14 (harnesses make the product's setup calls): run on a script thread as every real
    // host does (spawn_script_thread: its stack, and half of it as Boa's native-stack budget). On
    // the main thread the runtime kept Boa's 1 MiB default, and earley-boyer's deep recursion
    // threw "Maximum call stack size exceeded (native)" here though a page runs it.
    rustkit_js::spawn_script_thread("jsbench", run).expect("script thread").join().expect("jsbench panicked");
}

fn run() {
    let mut iterations = 10usize;
    let mut counting = false;
    let mut files = Vec::new();
    // `--data path`: the file's text is what the workload's `read(path)` returns (a JetStream
    // shell workload reads its inputs that way); it is loaded before the timer starts.
    let mut data = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--iterations" {
            iterations = args.next().and_then(|n| n.parse().ok()).expect("--iterations N");
        } else if a == "--data" {
            data.push(args.next().expect("--data path"));
        } else if a == "--work-counters" {
            counting = true;
        } else {
            files.push(a);
        }
    }
    let mut rt = JsRuntime::new().expect("runtime");
    let mut table = serde_json::Map::new();
    for d in &data {
        let text = std::fs::read_to_string(d).unwrap_or_else(|e| panic!("{d}: {e}"));
        table.insert(d.clone(), serde_json::Value::String(text));
    }
    let prelude = format!(
        "globalThis.isInBrowser = false; globalThis.__data = {}; \
         globalThis.read = function (p) {{ if (!(p in __data)) throw new Error('read: ' + p + ' not given with --data'); return __data[p]; }};",
        serde_json::Value::Object(table)
    );
    rt.evaluate_script(&prelude).expect("prelude");
    // Page globals a bare runtime lacks and these workloads use: Annex B's `String.prototype.substr`
    // and friends, and `escape`/`unescape`, from the bindings' own scripts (the code pages run); and `performance.now` at Date.now resolution
    // (splay reads it only for its latency figure, outside what the timer here measures).
    rt.evaluate_script(include_str!("../../rustkit-bindings/src/web_legacy.js")).expect("web_legacy.js");
    rt.evaluate_script(include_str!("../../rustkit-bindings/src/web_encoding.js")).expect("web_encoding.js");
    rt.evaluate_script("if (typeof performance === 'undefined') globalThis.performance = { now: function () { return Date.now(); } };")
        .expect("performance");
    if counting {
        rt.evaluate_script(include_str!("jsbench_fixed.js")).expect("jsbench_fixed.js");
        assert!(bytecode_ops().is_some(), "--work-counters: the interpreter is not counting");
    }
    let load_work = Work::read();
    let load = Instant::now();
    for f in &files {
        let src = std::fs::read_to_string(f).unwrap_or_else(|e| panic!("{f}: {e}"));
        if let Err(e) = rt.evaluate_script(&src) {
            panic!("{f}: {e:?}");
        }
    }
    let load_ms = load.elapsed().as_secs_f64() * 1e3;
    rt.evaluate_script("globalThis.__bench = new Benchmark();").expect("new Benchmark()");
    let load_work = Work::read().since(&load_work);
    let run_work = Work::read();
    let mut times = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let t = Instant::now();
        if let Err(e) = rt.evaluate_script("__bench.runIteration(); undefined") {
            panic!("runIteration: {e:?}");
        }
        times.push(t.elapsed().as_secs_f64() * 1e3);
    }
    let run_work = Work::read().since(&run_work);
    // One collection after the iterations, the benchmark still alive: the live heap it keeps.
    let final_live = if counting { rustkit_js::gc_final_live_bytes() } else { None };
    let list: Vec<String> = times.iter().map(|t| format!("{t:.2}")).collect();
    let counters = if counting {
        format!(
            ",\"iterations\":{iterations},\"gc_final_live_bytes\":{},\"work_counters\":{},\"load_work_counters\":{}",
            // `null` if no collection ran (the counters are on, so one does).
            final_live.map_or("null".to_string(), |b| b.to_string()),
            run_work.json(),
            load_work.json()
        )
    } else {
        String::new()
    };
    println!("{{\"engine\":\"rustkit\",\"load_ms\":{load_ms:.1},\"iteration_ms\":[{}]{counters}}}", list.join(","));
    if std::env::var_os("RUSTKIT_VM_STATS").is_some() {
        eprintln!("{}", rustkit_js::vm_stats_report());
    }
}

/// The interpreter's and the collector's counts on this thread (zero with the counters off).
#[derive(Clone, Default)]
struct Work {
    ops: u64,
    calls: u64,
    opcodes: std::collections::BTreeMap<&'static str, u64>,
    ic_by_site: std::collections::BTreeMap<&'static str, u64>,
    gc: GcWork,
}

impl Work {
    fn read() -> Self {
        let opcodes = vm_stats_opcodes()
            .map(|list| list.into_iter().collect())
            .unwrap_or_default();
        let ic_by_site = vm_stats_ic_misses()
            .map(|list| list.into_iter().collect())
            .unwrap_or_default();
        Self {
            ops: bytecode_ops().unwrap_or(0),
            calls: work_units(),
            opcodes,
            ic_by_site,
            gc: gc_work().unwrap_or_default(),
        }
    }

    fn since(&self, before: &Self) -> Self {
        let mut opcodes = std::collections::BTreeMap::new();
        for (&name, &count) in &self.opcodes {
            let prev = before.opcodes.get(name).copied().unwrap_or(0);
            let delta = count.wrapping_sub(prev);
            if delta > 0 {
                opcodes.insert(name, delta);
            }
        }
        let mut ic_by_site = std::collections::BTreeMap::new();
        for (&site, &count) in &self.ic_by_site {
            let prev = before.ic_by_site.get(site).copied().unwrap_or(0);
            let delta = count.wrapping_sub(prev);
            if delta > 0 {
                ic_by_site.insert(site, delta);
            }
        }
        Self {
            ops: self.ops.wrapping_sub(before.ops),
            calls: self.calls.wrapping_sub(before.calls),
            opcodes,
            ic_by_site,
            gc: self.gc.since(&before.gc),
        }
    }

    /// The names parity-capture's `work_counters` uses for the same counts, plus per-opcode and IC counts.
    fn json(&self) -> String {
        let ic_misses: u64 = self.ic_by_site.values().sum();
        let ic_site_ops: u64 = self
            .ic_by_site
            .keys()
            .map(|site| self.opcodes.get(site).copied().unwrap_or(0))
            .sum();
        let ic_hits = ic_site_ops.saturating_sub(ic_misses);
        let opcodes_json = map_to_json(&self.opcodes);
        let ic_site_json = map_to_json(&self.ic_by_site);
        format!(
            "{{\"bytecode_ops\":{},\"calls\":{},\"opcodes\":{opcodes_json},\"ic_hits\":{ic_hits},\"ic_misses\":{ic_misses},\"ic_by_site\":{ic_site_json},\"gc_allocations\":{},\"gc_allocated_bytes\":{},\"gc_collections\":{},\"gc_survivor_bytes\":{},\"gc_peak_survivor_bytes\":{}}}",
            self.ops,
            self.calls,
            self.gc.allocations,
            self.gc.allocated_bytes,
            self.gc.collections,
            self.gc.survivor_bytes,
            self.gc.peak_survivor_bytes
        )
    }
}

fn map_to_json(map: &std::collections::BTreeMap<&'static str, u64>) -> String {
    let mut out = String::from("{");
    for (i, (k, v)) in map.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push('"');
        out.push_str(k);
        out.push_str("\":");
        out.push_str(&v.to_string());
    }
    out.push('}');
    out
}
