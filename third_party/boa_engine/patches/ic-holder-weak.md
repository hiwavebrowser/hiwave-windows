# Patch: an inline cache holds a prototype slot's holder shape weakly (`ic-holder-weak`)

**What.** `src/vm/inline_cache/mod.rs`. The `ic-holder` patch caches a property found on the
receiver's prototype with that prototype's shape (`CacheEntry::holder`), so a hit can check the
prototype still has it. That shape was held strongly, and a shape holds its own prototype: a read
site in the parent realm that read an accessor off a child realm's prototype (Speedometer's runner
reading `frame.contentDocument.body`) kept up to four old child realms alive across navigations,
the third root behind REALM-RETAINED's frames (#1558 and the IC mono path were the others).

The holder is now a `Holder { addr, weak, epoch }`. Its check on a hit is the same address compare,
trusted while the GC epoch (vendored boa_gc's `gc-epoch`) is the one at which the holder was last
seen alive; after a collection the weak is checked once, and a dead holder makes the entry stale.
The mono fast path mirrors it (`mono_holder_weak`, checked with the mono shape once per epoch).
Marked `HIWAVE PATCH (ic-holder-weak)`.

**Tests.** `crates/rustkit-js/tests/ic_holder_retention.rs`: three child realms, one parent read
site reading an accessor off each child's prototype; after the realms are dropped, a collection, a
prune and a collection, none of the child `Object.prototype`s is alive (red before: all 3). The
other inline-cache tests (`ic_holder`, `ic_mono_hit`, `ic_mono_epoch`, `ic_site_retention`,
`ic_unique_holder`) are unchanged and green.
