# Patch: a module namespace's binding cache is traced (`namespace-trace`)

**What.** `ModuleNamespace` (`src/module/namespace.rs`) caches each export's resolved binding,
and each `ResolvedBinding` holds a `Module`. Upstream 0.22 marked that map
`#[unsafe_ignore_trace]`, on the grounds that its modules are reachable through the namespace's
own `module` field anyway ("the logic is correct either way"). It is not, under boa_gc: a
collection finds roots by subtracting the handles it traces inside the heap from each box's
count, so an untraced handle inside the heap counts as a **root**. A module's own exports
resolve to the module itself, so the module rooted itself through its namespace, and its realm
(global, intrinsics, and the document a host keeps on it) with it, for the life of the thread.
The map is now a `ResolvedBindings` wrapper whose `Trace` marks each binding's module; the keys
and binding names hold no GC handles. Marked `HIWAVE PATCH (namespace-trace)`.

**Where it showed.** `import()` resolves with the namespace object (a static import never makes
one), so every frame that resolved a dynamic import was kept: on Speedometer 3.1, the frames of
8 of the 20 workloads, every iteration (REALM-RETAINED, legion5, 2026-12-01). Found with a root
walk (a local boa_gc diagnostic): the held realm's only root was a `ModuleRepr` with one handle
outside the heap.

**Tests.** `crates/rustkit-js/tests/module_namespace_release.rs`: a child realm resolves a dynamic
`import()` from a classic script, is dropped, and is collected (red before); the control, the same
import rejected, is collected before and after. `realm_release.rs` (#1558) green. test262
`language/module-code`, `language/expressions` (with `dynamic-import`) and `language/import`: no
flips.

**Upstream.** The field is as shipped in boa_engine 0.22.0; whether Boa's main branch still has
it is not checked here. Reporting it upstream is the owner's call.
