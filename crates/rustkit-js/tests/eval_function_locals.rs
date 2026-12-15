//! JETSTREAM-ZLIB: a function written in eval code keeps its own locals out of an environment.
//!
//! JetStream's octane-zlib loads an emscripten (asm.js) zlib through an indirect `eval` of its
//! source. Boa's scope analysis carried the eval code's flag into every function in it, so each of
//! their locals lived in a declarative environment and every read and write was a run-time name
//! lookup (`GetName`, `SetNameByLocator`): an iteration took ~52 s in `jsbench` (V8 `--jitless`:
//! ~6 s), and the page's JetStream arm hit its 600 s job-queue cap inside octane-zlib. The same
//! code from `new Function` keeps its locals in registers.
//!
//! The count pin compares the `GetName` opcodes one function runs when it comes from `new Function`
//! and from an indirect `eval` (the interpreter's counters, `RUSTKIT_VM_STATS=1`, read once per
//! process, so this file holds one test). The semantics (a function in eval code still sees the
//! caller's locals, eval-declared vars, its own and its inner functions' direct evals, `with`,
//! `arguments`, strict-mode eval) are pinned against Chrome for Testing 148.0.7778.216
//! (`tools/parity_oracle/eval_function_locals_cases.json`, `js_cases_log.mjs --write`).
//! Run by `cargo test -p rustkit-js` (gate stage 1).

use rustkit_js::{vm_stats_opcode_count, JsRuntime, JsValue};

const SRC: &str = "function mk(){ var acc = 0; var h = new Int32Array(1024); \
    function run(n){ for (var i = 0; i < n; i++) { var j = i & 1023; acc = (acc + h[j] + i) | 0; h[j] = acc; } return acc; } \
    return run; }";

fn run(rt: &mut JsRuntime, js: &str) -> String {
    match rt.evaluate_script(js) {
        Ok(JsValue::String(s)) => s,
        other => format!("{other:?}"),
    }
}

/// `GetName` opcodes that `script` ran.
fn get_names(rt: &mut JsRuntime, script: &str) -> u64 {
    let before = vm_stats_opcode_count("GetName").expect("counters on");
    run(rt, script);
    vm_stats_opcode_count("GetName").expect("counters on") - before
}

#[test]
fn a_function_in_eval_code_reads_its_locals_like_any_other_function() {
    // Read once, when the first counter is bumped; nothing has run in this process yet.
    unsafe_set_env();
    let mut rt = JsRuntime::new().unwrap();
    let mut wrong = Vec::new();
    run(
        &mut rt,
        &format!(
            "globalThis.__plain = (new Function({src:?} + '; return mk();'))(); \
             globalThis.__evald = (0, eval)('(function(){{' + {src:?} + '; return mk(); }})()'); ''",
            src = SRC
        ),
    );
    let plain = get_names(&mut rt, "String(__plain(10000))");
    let evald = get_names(&mut rt, "String(__evald(10000))");
    // 10000 turns of the loop: `i`, `j` and `n` are the function's own; `acc` and `h` are the
    // enclosing function's (read through its environment either way).
    if evald > plain + 10 {
        wrong.push(format!(
            "a function from eval ran {evald} GetName for 10000 turns, the same function from new Function {plain}"
        ));
    }

    // The semantics, against Chrome.
    let data: serde_json::Value =
        serde_json::from_str(include_str!("../../../tools/parity_oracle/eval_function_locals_cases.json")).expect("cases");
    for c in data["cases"].as_array().expect("cases") {
        let chrome = c["chrome"].as_str().expect("run js_cases_log.mjs --write");
        let got = run(&mut rt, c["js"].as_str().unwrap());
        if got != chrome {
            wrong.push(format!("{}:\n  rustkit {got}\n  chrome  {chrome}", c["name"]));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[allow(unused_unsafe)]
fn unsafe_set_env() {
    unsafe { std::env::set_var("RUSTKIT_VM_STATS", "1") };
}
