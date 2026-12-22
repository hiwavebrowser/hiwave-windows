//! WEB-STORAGE-ORIGIN: `localStorage` belongs to the origin and
//! `sessionStorage` to the origin within one tab, not to the document.
//! Expected values are Chrome for Testing 148.0.7778.216's
//! (`tools/parity_oracle/web_storage_log.mjs`,
//! `docs/diagnostics/2026-12-10/web_storage/web_storage_cft148.json`).
//! Until this row both were a Map per document: gone on every navigation
//! and reload, and never seen by a second tab.

use super::*;
use crate::script_net_tests::serve_routes;

fn routes() -> Vec<(&'static str, &'static str, String)> {
    let page = |name: &str| {
        format!(
            "<!doctype html><body>{name}<script>window.__events = [];\
             addEventListener('storage', function (e) {{ __events.push([e.key, e.oldValue, e.newValue, \
             new URL(e.url).pathname, e.storageArea === localStorage ? 'local' : \
             e.storageArea === sessionStorage ? 'session' : String(e.storageArea)].join(',')); }});</script>"
        )
    };
    vec![
        ("/one", "text/html", page("one")),
        ("/two", "text/html", page("two")),
        ("/three", "text/html", page("three")),
        ("/five", "text/html", page("five")),
    ]
}

struct Rig {
    engine: Engine,
    rt: tokio::runtime::Runtime,
    port: u16,
    _server: crate::script_net_tests::Server,
}

impl Rig {
    fn new() -> Self {
        let server = serve_routes(routes());
        let port = server.port;
        Rig {
            engine: Engine::new(EngineConfig::default()).expect("engine"),
            rt: tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap(),
            port,
            _server: server,
        }
    }

    fn view(&mut self) -> EngineViewId {
        self.engine
            .create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 200 })
            .expect("view")
    }

    fn load(&mut self, view: EngineViewId, host: &str, path: &str) {
        let url = Url::parse(&format!("http://{host}:{}{path}", self.port)).unwrap();
        self.rt.block_on(self.engine.load_url(view, url)).expect("load_url");
    }

    fn run(&mut self, view: EngineViewId, script: &str) -> String {
        // `execute_script` answers with the value's debug form: `String("...")`.
        let out = self.engine.execute_script(view, script).expect("script");
        out.strip_prefix("String(\"")
            .and_then(|s| s.strip_suffix("\")"))
            .map(|s| s.replace("\\\"", "\"").replace("\\\\", "\\"))
            .unwrap_or(out)
    }

    /// `k|s|localStorage.length|sessionStorage.length`, as the oracle prints it.
    fn read(&mut self, view: EngineViewId) -> String {
        self.run(
            view,
            "[localStorage.getItem('k'), sessionStorage.getItem('s'), localStorage.length, \
             sessionStorage.length].map(function (v) { return v === null ? '' : String(v); }).join('|')",
        )
    }
}

const SET: &str = "localStorage.setItem('k', 'v1'); sessionStorage.setItem('s', 's1'); ''";

#[test]
fn both_storages_outlive_a_same_origin_navigation() {
    let mut rig = Rig::new();
    let tab = rig.view();
    rig.load(tab, "127.0.0.1", "/one");
    rig.run(tab, SET);
    assert_eq!(rig.read(tab), "v1|s1|1|1");
    rig.load(tab, "127.0.0.1", "/two");
    assert_eq!(rig.read(tab), "v1|s1|1|1", "Chrome 148: both kept across a same-origin navigation");
}

#[test]
fn both_storages_outlive_a_reload() {
    let mut rig = Rig::new();
    let tab = rig.view();
    rig.load(tab, "127.0.0.1", "/one");
    rig.run(tab, SET);
    rig.rt.block_on(rig.engine.reload(tab)).expect("reload");
    assert_eq!(rig.read(tab), "v1|s1|1|1", "Chrome 148: both kept across a reload");
}

#[test]
fn a_second_tab_shares_local_storage_but_not_session_storage() {
    let mut rig = Rig::new();
    let first = rig.view();
    rig.load(first, "127.0.0.1", "/one");
    rig.run(first, SET);
    let second = rig.view();
    rig.load(second, "127.0.0.1", "/three");
    assert_eq!(rig.read(second), "v1||1|0", "Chrome 148: a new same-origin tab");
    rig.run(second, "sessionStorage.setItem('s', 'mine'); ''");
    assert_eq!(rig.read(first), "v1|s1|1|1", "the first tab's sessionStorage is its own");
}

#[test]
fn another_origin_sees_neither() {
    let mut rig = Rig::new();
    let tab = rig.view();
    rig.load(tab, "127.0.0.1", "/one");
    rig.run(tab, SET);
    let other = rig.view();
    rig.load(other, "localhost", "/five");
    assert_eq!(rig.read(other), "||0|0", "Chrome 148: another origin");
    // And the same tab, navigated to another origin and back.
    rig.load(tab, "localhost", "/five");
    assert_eq!(rig.read(tab), "||0|0", "the same tab on another origin");
    rig.load(tab, "127.0.0.1", "/two");
    assert_eq!(rig.read(tab), "v1|s1|1|1", "the same tab back on the first origin");
}

/// Chrome 148: a localStorage write fires `storage` at every other
/// same-origin document (key, old, new, the writer's URL, the area), not
/// at the writer, not at another origin; `clear()` fires one with a null
/// key; an unchanged `setItem` fires none; sessionStorage writes reach no
/// other tab.
#[test]
fn local_storage_writes_fire_storage_events_at_the_other_same_origin_tabs() {
    let mut rig = Rig::new();
    let writer = rig.view();
    rig.load(writer, "127.0.0.1", "/one");
    let peer = rig.view();
    rig.load(peer, "127.0.0.1", "/three");
    let foreign = rig.view();
    rig.load(foreign, "localhost", "/five");
    rig.run(writer, "localStorage.setItem('k', 'v1'); ''");
    for v in [writer, peer, foreign] {
        rig.run(v, "__events.length = 0; ''");
    }
    rig.run(
        writer,
        "localStorage.setItem('k', 'v2'); localStorage.setItem('n', 'x'); localStorage.removeItem('n'); \
         sessionStorage.setItem('s', 's1b'); localStorage.setItem('k', 'v2'); ''",
    );
    let events = |rig: &mut Rig, v| rig.run(v, "__events.join(';')");
    assert_eq!(events(&mut rig, writer), "", "the writer hears nothing");
    assert_eq!(
        events(&mut rig, peer),
        "k,v1,v2,/one,local;n,,x,/one,local;n,x,,/one,local",
        "Chrome 148: the other same-origin tab"
    );
    assert_eq!(events(&mut rig, foreign), "", "another origin hears nothing");
    rig.run(writer, "__events.length = 0; ''");
    rig.run(peer, "localStorage.clear(); ''");
    assert_eq!(events(&mut rig, writer), ",,,/three,local", "Chrome 148: clear() from the other tab");
}

/// The Storage object itself, as Chrome 148 reports it (oracle "key order
/// and named properties", "setItem coerces"): items are its own enumerable
/// properties, `delete` removes one, a name the prototype has is an expando
/// rather than an item, and values are strings.
#[test]
fn storage_items_are_the_object_s_own_properties() {
    let mut rig = Rig::new();
    let tab = rig.view();
    rig.load(tab, "127.0.0.1", "/one");
    let probe = "localStorage.clear(); localStorage.setItem('b', '1'); localStorage.setItem('a', '2'); \
        localStorage.foo = 4; \
        var r = [Object.keys(localStorage).sort().join(','), localStorage.foo, 'a' in localStorage, \
          'zz' in localStorage, String(localStorage.zz), delete localStorage.a, String(localStorage.getItem('a')), \
          String(localStorage.key(99)), JSON.stringify(localStorage, Object.keys(localStorage).sort()), \
          Object.prototype.toString.call(localStorage), localStorage.setItem.length, localStorage instanceof Storage, \
          localStorage.length]; \
        localStorage['getItem'] = 'x'; \
        r.push(typeof localStorage.getItem, String(Storage.prototype.getItem.call(localStorage, 'getItem'))); \
        delete localStorage.getItem; r.push(typeof localStorage.getItem); \
        localStorage.setItem(1, null); localStorage.setItem('u', undefined); \
        r.push(localStorage.getItem('1'), localStorage.getItem('u'), String(localStorage.getItem(1))); \
        r.join(' | ')";
    assert_eq!(
        rig.run(tab, probe),
        "a,b,foo | 4 | true | false | undefined | true | null | null | {\"b\":\"1\",\"foo\":\"4\"} | \
         [object Storage] | 2 | true | 2 | string | null | function | null | undefined | null",
        "Chrome 148"
    );
}

/// Chrome 148: an area holds 10 MiB counted as UTF-16; the write that
/// would go over throws a `QuotaExceededError` DOMException (code 22) and
/// stores nothing.
#[test]
fn a_write_over_quota_throws_and_stores_nothing() {
    let mut rig = Rig::new();
    let tab = rig.view();
    rig.load(tab, "127.0.0.1", "/one");
    let probe = "localStorage.clear(); var big = 'x'.repeat(1024 * 1024), stored = 0, err = ''; \
        try { for (; stored < 20; stored++) localStorage.setItem('q' + stored, big); } \
        catch (e) { err = e.name + '/' + (e instanceof DOMException) + '/' + e.code; } \
        var r = stored + ' ' + err + ' ' + localStorage.length; localStorage.clear(); r";
    assert_eq!(rig.run(tab, probe), "4 QuotaExceededError/true/22 4", "Chrome 148");
}

/// The app runs one engine per content view, some on their own content
/// thread. A tab in another engine shares the origin's `localStorage`,
/// not the other tab's `sessionStorage`, and hears the `storage` event at
/// its next live turn.
#[test]
fn a_tab_in_another_engine_shares_local_storage_and_hears_its_writes() {
    let mut rig = Rig::new();
    let first = rig.view();
    rig.load(first, "127.0.0.1", "/one");
    // A second engine (the store is the process's, whichever thread an engine runs on).
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let tab = engine.create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 200 }).expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/three", rig.port)).unwrap();
    rt.block_on(engine.load_url(tab, url)).expect("load_url");
    rig.run(first, "localStorage.setItem('k', 'v1'); sessionStorage.setItem('s', 's1'); ''");
    let read = |engine: &mut Engine| {
        let out = engine
            .execute_script(
                tab,
                "[localStorage.getItem('k'), String(sessionStorage.getItem('s')), __events.join(';')].join('|')",
            )
            .expect("script");
        out.trim_start_matches("String(\"").trim_end_matches("\")").to_string()
    };
    assert_eq!(read(&mut engine), "v1|null|", "shared, and no event before the other engine's turn");
    rt.block_on(engine.pump_live(tab, 16));
    assert_eq!(read(&mut engine), "v1|null|k,,v1,/one,local", "the event, at the next live turn");
}

/// #1839 R2: the app shows every tab in one view and names the tab it is
/// showing (`Engine::set_storage_tab`): `sessionStorage` is that tab's, so
/// two tabs on one origin in one view keep their own areas, and the first
/// tab, shown again, finds its own.
#[test]
fn app_tabs_shown_in_one_view_keep_their_own_session_storage() {
    let (tab_a, tab_b) = (9_100_001, 9_100_002);
    let mut rig = Rig::new();
    let view = rig.view();
    rig.engine.set_storage_tab(view, tab_a);
    rig.load(view, "127.0.0.1", "/one");
    rig.run(view, SET);
    rig.engine.set_storage_tab(view, tab_b);
    rig.load(view, "127.0.0.1", "/three");
    assert_eq!(rig.read(view), "v1||1|0", "Chrome 148: a new same-origin tab");
    rig.run(view, "sessionStorage.setItem('s', 'b'); ''");
    rig.engine.set_storage_tab(view, tab_a);
    rig.load(view, "127.0.0.1", "/two");
    assert_eq!(rig.read(view), "v1|s1|1|1", "tab a's own sessionStorage");
}

/// #1839 R2: closing the app's tab drops its `sessionStorage`; the other
/// tab's stays.
#[test]
fn closing_an_app_tab_drops_its_session_storage() {
    let (tab_a, tab_b) = (9_100_011, 9_100_012);
    let mut rig = Rig::new();
    let view = rig.view();
    rig.engine.set_storage_tab(view, tab_a);
    rig.load(view, "127.0.0.1", "/one");
    rig.run(view, SET);
    rig.engine.set_storage_tab(view, tab_b);
    rig.load(view, "127.0.0.1", "/three");
    rig.run(view, "sessionStorage.setItem('s', 'b'); ''");
    assert_eq!((crate::storage_tab_session_areas(tab_a), crate::storage_tab_session_areas(tab_b)), (1, 1));
    crate::close_storage_tab(tab_a);
    assert_eq!(crate::storage_tab_session_areas(tab_a), 0, "the closed tab's sessionStorage is gone");
    assert_eq!(rig.read(view), "v1|b|1|1", "the open tab keeps its own");
}
