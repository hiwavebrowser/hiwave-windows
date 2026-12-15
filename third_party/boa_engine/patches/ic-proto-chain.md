# Patch: a read found two or more prototype levels up is cached behind a chain guard (`ic-proto-chain`)

**What.** Upstream caches a property read only when its slot is on the receiver or its immediate
prototype: `set_not_cacheable_if_already_prototype` marks a slot found further up NOT_CACHEABLE, so
`o.m` for a method two classes up walked [[Get]] on every read (jit_plan.md per-op table: ~49x V8
Ignition on 2026-11-15, 41x on develop a6500714). Four changes:

- `object/internal_methods/mod.rs`: the lookup context counts the prototype links `ordinary_get`
  and `ordinary_try_get` follow (`proto_steps`). Every other writer of NOT_CACHEABLE on the [[Get]]
  path goes through `set_not_cacheable`, which also marks the lookup `blocked`; `deep_steps()` is
  the link count when the depth was the only reason. The slot still carries NOT_CACHEABLE, so every
  other consumer behaves as before.
- `builtins/proxy/mod.rs`, `builtins/array/mod.rs`: their NOT_CACHEABLE writes use
  `set_not_cacheable`.
- `vm/inline_cache/chain_guard.rs`: `ChainGuard::capture_n(receiver, steps)` guards the receiver
  and every object up to the holder (at most `CHAIN_GUARD_MAX`, plain objects only), nothing above
  it; `holder_n` checks those links and returns the holder. A shape names its prototype, so while
  every link holds the walk reaches the same objects, those below the holder still lack the name,
  and the holder still has the slot. Weak links with the `gc-epoch` re-check, as in
  `ic-add-transition`. The capture runs after the [[Get]] that found the slot, so after any getter
  it ran (a memoising getter defines the name on `this`; another may re-link the chain): it checks
  what it records against the lookup, as `ic-holder` does for one level. Every object below the
  holder must lack the name, and the holder must resolve it to the same slot. A guard with a
  collected link is dropped and the site may record afresh.
- `vm/inline_cache/mod.rs`, `vm/opcode/get/property.rs`: a `GetPropertyByName` site records one
  `DeepEntry` (guard + slot), at most 4 times (`DEEP_RECORD_MAX`), and on a later miss of the
  ordinary caches reads the holder's slot (calling a getter with the receiver as `this`).

**Cost.** Against develop a6500714, `jsbench` (release, `run_tiers.py`, steady = median of
iterations 2..6), three interleaved rounds, median of the rounds (Linux x86-64, legion5), with the
capture check: `proto_method_read` 322.6 -> 117.8 ms per 2M turns (x2.74); delta-blue x1.11,
Babylon x1.07, hash-map x1.04, UniPoker x1.02 (ranges apart); OfflineAssembler x0.99 (ranges apart,
small); geomean of 16 workloads x1.014.

Pins: `crates/rustkit-js/tests/` `ic_proto_chain_hits.rs` (misses <= 3 of 1000; alone in its file,
the counter is per process), `ic_proto_chain.rs` (2 cases, values from Chrome for Testing
148.0.7778.216: a shadow added below the holder, replaced/deleted methods, setPrototypeOf, a getter
two levels up, a Proxy and a dictionary-mode object on the chain, a memoising getter and a
chain-re-linking getter two levels up), `ic_proto_chain_retention.rs`.
