//! REALM-RETAINED: a realm that resolved a dynamic `import()` is collected after it is dropped.
//!
//! `import()` resolves with the module's namespace object. Boa's `ModuleNamespace` caches each
//! export's resolved binding (`resolved_bindings`), and each binding holds a `Module` handle, in a
//! field marked `#[unsafe_ignore_trace]`. boa_gc finds roots by subtracting the handles it traces
//! inside the heap from each box's count, so an untraced handle inside the heap counts as a root:
//! the module rooted itself through its own namespace (module -> namespace -> binding -> module),
//! and the module's realm, its global and its document with it, for the life of the thread. On
//! Speedometer 3.1 that kept the frame of every workload that loads code with `import()` from a
//! classic script (8 of 20, every iteration; a Linux lane machine, 2026-12-01, a root walk named
//! `ModuleRepr` with one outside handle as the realm's only root).
//!
//! The probe is #1558's (`realm_release.rs`): a native registered in the realm owns an `Rc` token,
//! dropped only when the realm is collected. Runs in `cargo test -p rustkit-js` (CI and the batch).

use rustkit_js::{FetchedModule, JsRuntime, JsValue, RealmId};
use std::rc::{Rc, Weak};

const BASE: &str = "https://site.test/page/index.html";
const MODULE: &str = "https://site.test/page/m.js";

/// A child realm with a token-owning native that runs `script`, and the weak handle to the token.
fn realm_with_token(rt: &mut JsRuntime, script: &str) -> (RealmId, Weak<()>) {
    let realm = rt.create_realm().expect("realm");
    let outer = rt.enter_realm(realm);
    let token = Rc::new(());
    let probe = Rc::downgrade(&token);
    rt.register_host_function(
        "__realmToken",
        0,
        Box::new(move |_| {
            let _ = &token;
            JsValue::Undefined
        }),
    )
    .expect("native");
    rt.evaluate_script(script).expect("script");
    rt.enter_realm(outer);
    (realm, probe)
}

fn in_realm(rt: &mut JsRuntime, realm: RealmId, script: &str) -> String {
    let outer = rt.enter_realm(realm);
    let got = match rt.evaluate_script(script) {
        Ok(JsValue::String(s)) => s,
        other => format!("{other:?}"),
    };
    rt.enter_realm(outer);
    got
}

fn collect() {
    boa_gc::force_collect();
    boa_gc::force_collect();
}

/// Import `./m.js` from a classic script in a child realm, answer it with `outcome`, and return the
/// realm, its probe and what the import settled to.
fn imported(outcome: Result<FetchedModule, String>) -> (JsRuntime, RealmId, Weak<()>, String) {
    let mut rt = JsRuntime::new().expect("runtime");
    rt.set_module_base(BASE);
    let (realm, probe) = realm_with_token(
        &mut rt,
        "globalThis.got = 'pending'; import('./m.js').then(function (m) { globalThis.got = 'val ' + m.val + ' ' + m.default; }, function (e) { globalThis.got = 'error'; });",
    );
    assert_eq!(rt.take_module_requests(), vec![MODULE.to_string()]);
    rt.supply_module(MODULE, outcome);
    let got = in_realm(&mut rt, realm, "String(globalThis.got)");
    (rt, realm, probe, got)
}

#[test]
fn a_dropped_realm_whose_dynamic_import_resolved_is_collected() {
    let (mut rt, realm, probe, got) = imported(Ok(FetchedModule {
        final_url: MODULE.into(),
        source: "export const val = 42; export default 7;".into(),
    }));
    assert_eq!(got, "val 42 7", "the import resolved with the namespace");
    assert!(rt.drop_realm(realm));
    collect();
    assert!(
        probe.upgrade().is_none(),
        "the realm is still alive after a collection"
    );
}

/// The control: the same import, rejected (no namespace object is made). Green before the fix.
#[test]
fn a_dropped_realm_whose_dynamic_import_failed_is_collected() {
    let (mut rt, realm, probe, got) = imported(Err("status 404".into()));
    assert_eq!(got, "error");
    assert!(rt.drop_realm(realm));
    collect();
    assert!(
        probe.upgrade().is_none(),
        "the realm is still alive after a collection"
    );
}

/// #1573 R1 nit (Prometheus): a namespace whose bindings are re-exports (`export {x} from`,
/// `export * as`, `export *`) names other modules in its cache. They must stay readable through
/// collections while the realm lives (the trace marks them), and the realm must still be collected
/// once it is dropped.
#[test]
fn a_re_exporting_namespace_stays_readable_and_its_dropped_realm_is_collected() {
    const DEP: &str = "https://site.test/page/dep.js";
    let mut rt = JsRuntime::new().expect("runtime");
    rt.set_module_base(BASE);
    let (realm, probe) = realm_with_token(
        &mut rt,
        "globalThis.got = 'pending'; import('./m.js').then(function (m) { globalThis.ns = m; globalThis.got = 'ok'; }, function (e) { globalThis.got = 'error ' + e; });",
    );
    assert_eq!(rt.take_module_requests(), vec![MODULE.to_string()]);
    rt.supply_module(
        MODULE,
        Ok(FetchedModule {
            final_url: MODULE.into(),
            source: "export { x } from './dep.js'; export * as d from './dep.js'; export * from './dep.js'; export const own = 3;".into(),
        }),
    );
    assert_eq!(rt.take_module_requests(), vec![DEP.to_string()]);
    rt.supply_module(
        DEP,
        Ok(FetchedModule {
            final_url: DEP.into(),
            source: "export const x = 1; export const y = 2; export function f() { return 'f'; }"
                .into(),
        }),
    );
    assert_eq!(in_realm(&mut rt, realm, "String(globalThis.got)"), "ok");
    collect();
    let read = "[ns.x, ns.d.x, ns.d.y, ns.y, ns.f(), ns.own, Object.keys(ns).join(',')].join('|')";
    assert_eq!(in_realm(&mut rt, realm, read), "1|1|2|2|f|3|d,f,own,x,y");
    in_realm(&mut rt, realm, "delete globalThis.ns; 'gone'");
    assert!(rt.drop_realm(realm));
    collect();
    assert!(
        probe.upgrade().is_none(),
        "the realm is still alive after a collection"
    );
}
