//! A `WebAssembly.Memory` made in JS: script and wasm see each other's writes.
//!
//! The memory's bytes are owned by wasmi; the `ArrayBuffer` script holds is a separate allocation that
//! is copied across at every boundary between script and wasm (docs/design/WASM-W1.md, "Memory").
//! Run by `cargo test -p rustkit-wasm --test memory_sync`. Under Miri
//! (`MIRIFLAGS='-Zmiri-tree-borrows -Zmiri-disable-isolation' cargo +nightly miri test -p rustkit-wasm
//! --test memory_sync`), `script_write_is_seen_by_wasm` is the aliasing probe from the 2026-12-14 unsafe
//! audit: red while wasmi ran over the `ArrayBuffer`'s own bytes through a `&'static mut`.
use boa_engine::{js_string, Context, JsResult, JsValue, Source};

fn setup() -> (Context, std::rc::Rc<rustkit_wasm::WasmRealm>) {
    let mut context = Context::default();
    let realm = rustkit_wasm::WasmRealm::new();
    let natives = rustkit_wasm::natives(&mut context, &realm).unwrap();
    context
        .register_global_property(js_string!("W"), natives, boa_engine::property::Attribute::all())
        .unwrap();
    (context, realm)
}

fn eval(context: &mut Context, src: &str) -> JsResult<JsValue> {
    context.eval(Source::from_bytes(src))
}

/// (module (import "m" "mem" (memory 1)) (func (export "load") (param i32) (result i32)
///   local.get 0 i32.load8_u))
const LOAD: &str = "0,97,115,109,1,0,0,0, 1,6,1,0x60,1,0x7f,1,0x7f, 2,10,1,1,0x6d,3,0x6d,0x65,0x6d,2,0,1, \
    3,2,1,0, 7,8,1,4,0x6c,0x6f,0x61,0x64,0,0, 10,9,1,7,0,0x20,0,0x2d,0,0,0x0b";

/// (module (import "m" "mem" (memory 1)) (func (export "store") (param i32 i32)
///   local.get 0 local.get 1 i32.store8))
const STORE: &str = "0,97,115,109,1,0,0,0, 1,6,1,0x60,2,0x7f,0x7f,0, 2,10,1,1,0x6d,3,0x6d,0x65,0x6d,2,0,1, \
    3,2,1,0, 7,9,1,5,0x73,0x74,0x6f,0x72,0x65,0,0, 10,11,1,9,0,0x20,0,0x20,1,0x3a,0,0,0x0b";

/// (module (import "m" "mem" (memory 1)) (import "m" "f" (func (param i32)))
///   (func (export "run") (result i32)
///     i32.const 0  i32.const 7  i32.store8      ;; wasm writes 7 at 0
///     i32.const 0  call 0                       ;; the import runs: reads 7, writes 9 at 1
///     i32.const 1  i32.load8_u))                ;; wasm reads the import's write
const RUN: &str = "0,97,115,109,1,0,0,0, 1,9,2,0x60,1,0x7f,0,0x60,0,1,0x7f, \
    2,16,2,1,0x6d,3,0x6d,0x65,0x6d,2,0,1,1,0x6d,1,0x66,0,0, 3,2,1,1, 7,7,1,3,0x72,0x75,0x6e,0,1, \
    10,20,1,18,0,0x41,0,0x41,7,0x3a,0,0,0x41,0,0x10,0,0x41,1,0x2d,0,0,0x0b";

#[test]
fn script_write_is_seen_by_wasm() {
    let (mut context, _realm) = setup();
    let v = eval(
        &mut context,
        &format!(
            r#"
        const bytes = new Uint8Array([{LOAD}]).buffer;
        const [memId, buf] = W.memoryNew(1, -1);
        const rows = W.instantiate(W.compile(bytes), [["m", "mem", memId]]);
        const load = rows.find(r => r[0] === "load");
        const before = W.call(load[1], [0]);
        new Uint8Array(buf)[0] = 42;
        const after = W.call(load[1], [0]);
        before * 1000 + after;
        "#
        ),
    )
    .unwrap();
    assert_eq!(v.as_number(), Some(42.0));
}

#[test]
fn wasm_write_is_seen_by_script() {
    let (mut context, _realm) = setup();
    let v = eval(
        &mut context,
        &format!(
            r#"
        const bytes = new Uint8Array([{STORE}]).buffer;
        const [memId, buf] = W.memoryNew(1, -1);
        const rows = W.instantiate(W.compile(bytes), [["m", "mem", memId]]);
        const store = rows.find(r => r[0] === "store");
        W.call(store[1], [5, 77]);
        const seen = new Uint8Array(buf)[5];
        W.call(store[1], [5, 78]);
        seen * 1000 + new Uint8Array(buf)[5];
        "#
        ),
    )
    .unwrap();
    assert_eq!(v.as_number(), Some(77078.0));
}

#[test]
fn an_import_sees_wasms_write_and_wasm_sees_the_imports() {
    let (mut context, _realm) = setup();
    let v = eval(
        &mut context,
        &format!(
            r#"
        const bytes = new Uint8Array([{RUN}]).buffer;
        const [memId, buf] = W.memoryNew(1, -1);
        const view = new Uint8Array(buf);
        const f = () => {{ if (view[0] !== 7) throw new Error("import saw " + view[0]); view[1] = 9; }};
        const rows = W.instantiate(W.compile(bytes), [["m", "mem", memId], ["m", "f", f]]);
        W.call(rows.find(r => r[0] === "run")[1], []);
        "#
        ),
    )
    .unwrap();
    assert_eq!(v.as_number(), Some(9.0));
}

#[test]
fn the_buffer_reads_as_detached_once_the_realm_is_gone_and_script_cannot_transfer_it() {
    let (mut context, realm) = setup();
    let v = eval(
        &mut context,
        r#"
        globalThis.buf = W.memoryNew(2, -1)[1];
        let threw = "";
        try { buf.transfer(); } catch (e) { threw = e.constructor.name; }
        threw + ":" + buf.byteLength;
        "#,
    )
    .unwrap();
    assert_eq!(v.to_string(&mut context).unwrap().to_std_string_escaped(), "TypeError:131072");
    // The store (and wasmi's bytes) go with the realm; the buffer script still holds must not read them.
    drop(realm);
    let after = r#"
        const view = () => { try { new Uint8Array(buf); return 'ok'; } catch (e) { return e.constructor.name; } };
        buf.byteLength + ':' + view();
    "#;
    let v = eval(&mut context, after).unwrap();
    assert_eq!(v.to_string(&mut context).unwrap().to_std_string_escaped(), "0:TypeError");
}

/// (module (import "m" "mem" (memory 0)) (func (export "grow") (result i32) i32.const 1 memory.grow))
const GROW: &str = "0,97,115,109,1,0,0,0, 1,5,1,0x60,0,1,0x7f, 2,10,1,1,0x6d,3,0x6d,0x65,0x6d,2,0,0, \
    3,2,1,0, 7,8,1,4,0x67,0x72,0x6f,0x77,0,0, 10,8,1,6,0,0x41,1,0x40,0,0x0b";

#[test]
fn a_memory_with_no_pages_cannot_be_grown_by_wasm_so_its_buffer_stays_the_memory() {
    let (mut context, _realm) = setup();
    let v = eval(
        &mut context,
        &format!(
            r#"
        const bytes = new Uint8Array([{GROW}]).buffer;
        const [memId, buf] = W.memoryNew(0, -1);
        const rows = W.instantiate(W.compile(bytes), [["m", "mem", memId]]);
        const grown = W.call(rows.find(r => r[0] === "grow")[1], []);
        grown + ":" + buf.byteLength + ":" + W.memoryGrow(memId, 0);
        "#
        ),
    )
    .unwrap();
    // wasm's memory.grow answers -1 (refused); the buffer and the memory are both still 0 pages.
    assert_eq!(v.to_string(&mut context).unwrap().to_std_string_escaped(), "-1:0:0");
}
