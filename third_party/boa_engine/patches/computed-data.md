# Patch: computed writes and reads in JavaScript loops

**Why** The Census2x 2x elements generator executes about 2.6 million
computed writes, eight million indexed or computed reads and 6.9 million
name loads. Repeated assignment to a plain object's existing data
property used to rebuild a descriptor and invoke the general definition
algorithm on each iteration.

**What** The `computed-data` changes in `SetPropertyByValue` look up the
current shape when a primitive string names a property of an ordinary
object that is also the receiver. A writable own data slot takes the
value directly. Index keys, other receivers, objects requiring key
conversion, accessors, missing properties and exotic objects keep the
existing paths. No slot persists across writes.

Dense element and array length reads borrow the register's object.
`GetName` reads a declarative stack binding directly under the same
conditions as the early return from `find_runtime_binding`. A dynamic
scope, deleted binding or uninitialized value falls through to the
existing name resolution. The bytecode and work counting points stay
the same.

**Tests** Run `cargo test -p rustkit-js --test computed_data --test
index_fast_paths --test eval_var_per_call --test work_unit_points`.
The tests exercise descriptor changes, a different super receiver,
proxy traps, string indices, sparse reads, closures, eval and with.
