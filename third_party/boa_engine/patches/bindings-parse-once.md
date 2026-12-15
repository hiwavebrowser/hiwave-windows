# Patch: an embedder's own script is parsed once per context, analysed and compiled per realm (`bindings-parse-once`)

**What.** HiWave installs the same binding scripts (`WRAPPERS_JS`, `web_*.js`, ~0.5 MB) in every
realm of a page tree: the page, each frame, each spare. Each install was a `Script::parse`, so every
realm parsed all of them again. `Script::parse_shared(text, path, context)` (`script.rs`) parses
`text` once per `Context` with the new `Parser::parse_script_unanalyzed` (`boa_parser`,
`parser/mod.rs`: `parse_script_with_source` without its scope analysis) and keeps that tree in
`Context::shared_scripts`, keyed by the full source text. Every call, the first included, clones the
kept tree and runs `analyze_script_scope` (the analysis `parse_script_with_source` runs, now a free
function beside it) against the current realm's scope, then the optimizer, and builds the `Script`
as `parse` does. It returns whether it parsed.

**What is shared, and what is not.** The kept tree is the parser's output before the scope analysis:
syntax and interned identifiers, no `Scope`, no realm, no object. The analysis writes scopes into
the clone, never the kept tree, and compilation and execution are per realm as before: each realm
gets its own code block, functions, prototypes and globals. The identifiers are the context's
interner's, which is why the cache is per `Context` (a new navigation's runtime starts empty).
Pin: `crates/rustkit-bindings/src/binding_parse_once_tests.rs`
`realms_sharing_parsed_bindings_share_no_binding_object` (one realm replaces and adds to
`Element.prototype`; the other's is untouched and every binding object is distinct; it passes
without the patch too: a guard, not a red test).

**Scope.** Only embedder sources: rustkit-js uses it for `call_with_host` (the bindings' host
functions) and `evaluate_script` with no path (the bindings' own scripts), never for a page's
scripts, which are not repeated and must not be kept. `HIWAVE_BINDINGS_PARSE_ONCE=0` (rustkit-js)
parses every time, as before: the rollback switch and the A/B arm. The context keeps every
distinct embedder text for its life (~1 MB of trees for the binding set).

**Only install scripts are kept** (R1 HOLD, 12-05). Host turns write their arguments into their
source (`runTimers(horizon)`, `fireMouse(x, y)`, `net.deliver(payload)`), so keying every
`call_with_host` and unnamed `evaluate` source kept one tree per turn for the page's life. Only
rustkit-js's `install_with_host` / `install_script`, which take `&'static str`, reach
`parse_shared`; every other source is parsed and dropped. `Context::shared_script_count` counts
the kept texts. The key is the text alone (see `Script::parse_shared`).

**Cost.** The Linux gate box, release, one binary, the switch as the arm:
- a realm build after the first in a runtime (`realm_build_cost`, ignored test, median of 30, 3
  interleaved rounds): 122.0 / 121.7 / 122.3 ms -> 56.3 / 57.1 / 56.0 ms.
- a spare (`frames_sync_blank_tests::spare_build_cost`, `HIWAVE_NESTED_CONTEXTS=1`, median of 40, 2
  rounds): 130.2 / 133.0 ms -> 63.5 / 63.2 ms.
- the first realm of a runtime (a top-level page) still parses everything: unchanged by design.

Pins: `binding_parse_once_tests.rs` `a_later_realm_in_a_runtime_parses_no_binding_source_again`
(the `JsRuntime::embedder_parses` counter: a later realm parses 0; 44 before) and
`host_turns_and_page_evaluations_keep_no_parse` (500 host turns and evaluations keep 0 more; 500
before the fix), run by
rustkit-bindings' lib tests. rustkit-js, rustkit-bindings and the rustkit-engine headless lib suite
unchanged (Linux: the same 65 known failures as develop cf0f9cbe, none new).
