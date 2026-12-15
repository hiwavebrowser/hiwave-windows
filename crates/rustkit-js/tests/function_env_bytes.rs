//! JS-FUNC-ENV-ALLOC: a call of a function that needs an environment (a closure captures one of its
//! bindings) allocates the environment's bytes on the collector's heap, and those bytes are what
//! triggers a collection. The environment of such a call carries no per-call lists (64 bytes) for eval-added
//! slots (they exist only when a direct eval grew the scope), so the call's bytes stay under the
//! bound below. Counted as the work counters count (`RUSTKIT_WORK_COUNTERS=1`, read once per process:
//! the only test in this binary).
//!
//! Runs in: `cargo test -p rustkit-js --test function_env_bytes` (the rustkit-js suite, gate stage 1).

use rustkit_js::{function_env_eval_lists_made, gc_work, GcWork, JsRuntime};

fn work_for(rt: &mut JsRuntime, n: u32) -> GcWork {
    let before = gc_work().expect("counting is on");
    rt.evaluate_script(&format!(
        "(function () {{ function f(a) {{ return function () {{ return a; }}; }} var t = 0; for (var i = 0; i < {n}; i++) {{ t += f(i)(); }} return t; }})()"
    ))
    .unwrap();
    gc_work().expect("counting is on").since(&before)
}

#[test]
fn a_call_that_needs_an_environment_allocates_no_eval_lists() {
    assert_eq!(std::env::var_os("RUSTKIT_WORK_COUNTERS"), None, "run this test without the flag in the environment");
    // SAFETY: the only test in this binary; nothing else reads the environment concurrently.
    unsafe { std::env::set_var("RUSTKIT_WORK_COUNTERS", "1") };
    let mut rt = JsRuntime::new().unwrap();
    work_for(&mut rt, 1_000);
    let small = work_for(&mut rt, 1_000);
    let large = work_for(&mut rt, 3_000);
    let calls = 2_000u64;
    let per_call_bytes = (large.allocated_bytes - small.allocated_bytes) / calls;
    let per_call_allocs = (large.allocations - small.allocations) / calls;
    // The laziness itself: 3,000 calls of an environment-bearing function with no eval made no list;
    // a function whose direct eval declares a `var` makes one (the counter is alive).
    assert_eq!(function_env_eval_lists_made(), 0, "calls with no eval made eval-added lists");
    rt.evaluate_script("(function () { var a = 1; (function () { return a; })(); eval('var z = 2'); return z; })()").unwrap();
    assert!(function_env_eval_lists_made() >= 1, "a direct eval that declares a var made no list");
    eprintln!("per call: {per_call_allocs} allocations, {per_call_bytes} bytes");
    assert!(per_call_bytes <= BOUND, "a call of f(i)() took {per_call_bytes} bytes ({per_call_allocs} allocations)");
}

/// Measured on develop dea790448: 472 bytes (4 allocations); with the patch 424.
const BOUND: u64 = 440;
