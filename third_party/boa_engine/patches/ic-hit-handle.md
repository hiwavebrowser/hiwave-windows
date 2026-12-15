# Patch: a cache hit reads the receiver from its register, no handle clone (`ic-hit-handle`)

**What.** `GetPropertyByName` cloned the receiver's register (an object reference-count increment
and decrement) before it looked at its inline cache, on every read; a prototype-slot hit also cloned
the prototype handle (`Shape::prototype` returns it owned). JIT plan S0 item 3.
`vm/opcode/get/property.rs`: `data_hit` takes `get_by_name`'s cache hits, with the same checks in the
same order (the monomorphic entry, the entry list, then the deep prototype entry), for a data
property, with the receiver borrowed from its register; only the value is cloned. A monomorphic
prototype slot reads its holder through `Shape::shared_prototype_ref` (a borrowed prototype of a
shared shape; unique shapes never cache prototype slots). Getters (they need an owned receiver
across the call), misses and non-ordinary [[Get]] take the full path, unchanged.

**Cost.** Against develop f1d0c316, `jsbench` (release), Linux x86-64 (legion5):
- micro, 5 interleaved rounds, ns per turn above the empty loop: `prop_read_hit` 14.4 -> 10.0 (V8
  Ignition 2.3), `proto_method_read` 40.2 -> 34.0, `method_call_this` 141.1 -> 127.9; `empty_loop`,
  `call_empty`, `prop_write_hit`, `array_index` within 1%.
- JetStream workloads (`run_tiers.py`, steady = median of iterations 2..6), 3 interleaved rounds,
  median of rounds: richards x1.10, delta-blue x1.06, hash-map x1.03, raytrace x1.03, ai-astar x1.03,
  Basic x1.03, splay x1.02 (ranges apart); Air x0.98 and stanford-crypto-sha256 x0.97 (ranges
  overlap); geomean of 16 x1.020.

Pin: `crates/rustkit-js/tests/ic_hit_handle.rs` (one read site per kind of hit, 4000 hits, <= 4
handle clones on the vm-stats `get_by_name_handle_clones` counter; 4000 before; alone in its file,
the counter is per process). Semantics are the existing cache tests (`ic_holder*`, `ic_exotic_get`,
`ic_proto_chain*`, `ic_mono_*`), unchanged and green.
