# Patch: a shape's prototype transitions do not keep the prototype (`proto-transition-weak`)

**What (an upstream bug; boa main has the same code as of 2026-11-30).** A shape caches its
prototype transitions in `ForwardTransition` (`src/object/shape/shared_shape/forward_transition.rs`).
Upstream keyed that cache with `TransitionMap<JsPrototype>`, which holds the prototype itself
strongly and only the target shape weakly. The root shape lives as long as the `Context`, and
`Realm::create` changes the prototype of every intrinsic's objects off it. So each realm's
prototypes were keys in the root shape's table, and through them the whole realm was reachable for
the life of the `Context`. No realm the `Context` made was ever collected, even with nothing else
holding it. Every same-origin iframe gets a realm (`JsRuntime::create_realm`), so a removed frame
was never freed: Speedometer kept all 20 workload frames, about 1.2 GB an iteration
(docs/diagnostics/2026-11-30/mem_speedo/). Upstream's periodic prune (`retain(is_upgradable)`
every 256 inserts) could not help, because the key keeps the shape's prototype alive, and with it
the shape.

**Change.** The prototype-transition table is keyed by the prototype's address (`prototype_key`,
0 for `null`), not by the prototype itself. An address holds nothing. The weak shape makes it
safe: a live shape holds its prototype, so its address cannot have been reused, and
`change_prototype_transition` checks that the shape's prototype is the object asked for before
reusing it. A collected shape's entry is a miss, and upstream's prune (every 256 inserts) now
removes it, because nothing keeps the shape alive any more. Property transitions are unchanged.
Marked `HIWAVE PATCH (proto-transition-weak)`. Two tests are added beside upstream's: a
transition is reused while its prototype lives, and a transition does not keep its prototype
alive.

A first version keyed the table with an ephemeron table (`boa_gc::WeakMap`). It cost +3.4%
`Object.create`, +2.1% class instances and +11% for a new prototype each time
(`jsbench`, Windows). Keyed by address, it measured, with develop as the baseline:

| micro | change |
|---|---|
| `Object.create` | +0.7% |
| `setPrototypeOf` | +1.7% |
| class instances | +1.6% (the runs overlap) |
| a new prototype each time | -0.4% |

Pins:
- `crates/rustkit-js/tests/realm_release.rs`: a dropped realm, empty or after its script ran, is
  collected (10 of 10 were reachable before).
- `crates/rustkit-bindings/src/child_realm_release_tests.rs` and
  `crates/rustkit-engine/src/frame_release_tests.rs`: the frame-level cases. Those need the
  bindings half of REALM-LEAK-FIX too.
