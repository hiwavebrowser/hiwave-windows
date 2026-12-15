# Patch: a read of how many parses a context has begun (`parse-count`)

**Why.** BINDINGS-PARSE-ONCE keeps the bindings' own scripts parsed once per context, and its tests
counted the parses the embedder made through `install_script` and `install_with_host`. A script
added to a realm build through any other call (`evaluate_script` on a constant bound apart from its
`include_str!`, a call split over two lines, `evaluate_script_named`, a file under `src/dom/`)
parsed again in every realm and no counter saw it (#1657, R2's note: the source scan that backs the
counter is a tripwire, not a proof).

**What.** `Context::parses_begun()` (`context/mod.rs`) returns the context's parser identifier, which
every parse takes when it begins (`Script::parse`, `Script::parse_shared` when it is not already
kept, `Module::parse`, direct and indirect `eval`, the `Function` constructors). Read-only; the
counter is the one the parser already kept.

**Tests.** `crates/rustkit-bindings/src/binding_parse_once_tests.rs`
`a_second_realm_build_parses_only_what_it_has_to` counts every parse of a realm build.
