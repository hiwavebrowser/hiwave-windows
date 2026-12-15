# Patch: a property add is cached behind a prototype-chain guard (`chain-guard`, `ic-add-transition`)

**What.** Upstream marks every property add NOT_CACHEABLE (`ordinary_set` finds no own property,
walks the prototype chain, then defines on the receiver), so `this.x = v` in a constructor ran the
whole [[Set]] path every time: 1000 of 1000 adds missed in `ic_add_transition_stats`. Three changes:

- `object/shape/unique_shape.rs` (`chain-guard`): a unique (dictionary-mode) shape counts its
  in-place changes in a u64 `version`, bumped by `insert_property_transition` and
  `override_internal`, the two paths that change a unique shape without a new address. Every other
  change makes a new shape. `Shape::unique_version()` is `None` for a shared shape (its address
  names its layout). `Object.prototype` and the other intrinsic prototypes are unique-shaped, and
  every chain ends there.
- `vm/inline_cache/chain_guard.rs` (`chain-guard`): `ChainGuard` records, for each object from a
  starting prototype to the end of the chain, its shape's address and unique version, and `holds`
  checks them. It is taken only over plain objects (ordinary [[GetOwnProperty]] and [[Set]]; a
  Proxy is not), at most 8, optionally with a name absent from all of them. Shapes are held weakly
  with the `gc-epoch` re-check of `ic-holder-weak`, so a guard keeps no realm alive. Shared with
  IC-PROTO-CHAIN.
- `vm/inline_cache/mod.rs`, `vm/opcode/set/property.rs` (`ic-add-transition`): a
  `SetPropertyByName` site records an add the ordinary [[Set]] just made (`AddEntry`: old shape,
  new shape, slot index, and a guard from the prototype with the name absent) and replays it while
  the receiver is the object, has ordinary [[Set]] and [[DefineOwnProperty]], is extensible, has
  the old shape and storage length, and the guard holds. Only shared-to-shared adds of a writable,
  enumerable, configurable data property with an unchanged prototype are recorded; the add that
  turns a shape unique is not (it would hand the next object the first one's unique shape). A site
  records at most 4 adds; after that it is polymorphic for adds and skips the add path on misses.

**Cost.** Against develop a05525a2, `jsbench` (release, `run_tiers.py`, steady state = median of
iterations 2..8), both pinned to one core, five alternated rounds, median of the rounds (Linux
x86-64): earley-boyer −14.7%, Babylon −10.6%, hash-map −4.9%, splay −2.4%, delta-blue −2.2%,
richards −0.8%, raytrace +0.4% (ranges overlap). Without the record cap and miss skip, raytrace was
+6.3%: a site seeing a new shape on every miss re-captured a guard each time.

Pins: `crates/rustkit-js/tests/` `ic_add_transition.rs` (11 cases from Chrome for Testing
148.0.7778.216: setters and read-only properties appearing on shared, dictionary-mode and built-in
prototypes after a site is warm, a Proxy and a swapped prototype in the chain, non-extensible and
frozen receivers, sloppy and strict), `ic_add_transition_stats.rs` (misses < 20 of 1000),
`chain_guard_version.rs`, `ic_add_transition_retention.rs`, `ic_add_transition_dictionary.rs`.
