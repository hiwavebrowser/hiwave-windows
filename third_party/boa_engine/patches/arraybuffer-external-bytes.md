# Patch: an ArrayBuffer can view bytes the host owns (`arraybuffer-external-bytes`)

A `WebAssembly.Memory` made in JS used to be an `ArrayBuffer` whose storage wasmi ran over through
`Memory::new_static(&'static mut [u8])`. Script's writes through the buffer and wasmi's reads through
that `&'static mut` are two live paths to the same bytes, which Rust's aliasing rules forbid: Miri
(Tree Borrows) reports the `&mut`'s tag `Disabled` by script's write and the next wasmi access as
undefined behaviour (unsafe audit 2026-12-14, `memoryNew`). An `ArrayBuffer` owns an `AlignedVec`, so
the other direction (wasmi owns, the buffer views) was not expressible.

**Change.** `ArrayBuffer` gets an optional `external` field (`ExternalBytes`: a `NonNull<u8>`, a
length and a `live` flag the host shares) and `JsArrayBuffer::from_external_bytes(ptr, len, live,
detach_key, context)` (unsafe: the contract is on `ptr`, `len` and `live`). Every access (`len`,
`bytes`, `bytes_mut`, `bytes_with_len`, `data`, `is_detached`) checks the external bytes first; only
a raw pointer is kept, and a slice is made per use. When the host clears `live` the buffer reads as
detached (length 0), so the host may free the bytes while script holds the object. An external
buffer is fixed-length (`resize` throws); script's `transfer()` is a TypeError (the detach key, and a
message that says the host owns the bytes); the host's `detach(key)` drops the view for good.
rustkit-wasm gives a 0-page memory a maximum of 0, so wasm cannot grow it under an empty buffer.

**Cost.** One `Option` test in each buffer accessor; none on an owned buffer's data path beyond it.

Pin: `crates/rustkit-wasm/tests/memory_sync.rs` (run by `cargo test -p rustkit-wasm --test memory_sync`;
under Miri, `MIRIFLAGS='-Zmiri-tree-borrows -Zmiri-disable-isolation' cargo +nightly miri test -p
rustkit-wasm --test memory_sync`): script's write is seen by wasm, wasm's by script, both across a JS
import; the buffer is detached when the realm goes and `transfer()` throws a TypeError. Red on
develop under Miri (`script_write_is_seen_by_wasm`: "reborrow through <tag> ... is forbidden", the tag
created at `lib.rs:921`, disabled by script's write).
