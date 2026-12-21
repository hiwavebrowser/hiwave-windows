//! MSE element attach (MEDIA-AVF M2): a MediaSource reaches a `<video>` through an object
//! URL, opens, and the element's state follows its SourceBuffers: `loadstart`, then
//! `sourceopen`; the init segment brings the metadata (`durationchange`, `resize`,
//! `loadedmetadata`); buffered data the readyState; a new load detaches it
//! (`removesourcebuffer`, `sourceclose`). `srcObject` takes no MediaSource; a revoked URL,
//! or the URL of a MediaSource already attached, fails the load.
//!
//! Oracle: Chrome for Testing 148.0.7778.216 through
//! `tools/parity_oracle/media_mse_log.mjs`, receipt
//! `docs/diagnostics/2026-12-07/media_mse_cft148.json`. The page runs the oracle's own
//! recorder (`tools/parity_oracle/media_mse_rig.js`) on the same fixtures
//! (`fixtures/media/mse/av`), and the case scripts below are the oracle's. `v:progress`
//! lines are left out of both logs: Chrome fires `progress` on a ~350 ms timer, so whether
//! one lands between two appends is timing (a rerun of `append` gained one).
//!
//! Run by the headless engine suite (`cargo test -p rustkit-engine --lib --features
//! headless media_mse_attach_tests`).

use super::*;
use crate::media_fetch_tests::serve_media;

const RECEIPT: &str = include_str!("../../../../docs/diagnostics/2026-12-07/media_mse_cft148.json");
const RIG: &str = include_str!("../../../../tools/parity_oracle/media_mse_rig.js");
const AV: &str = "video/mp4; codecs=\"avc1.42E01E, mp4a.40.2\"";

fn fixture(name: &str) -> Vec<u8> {
    fixture_in("av", name)
}

/// A file of fixture set `dir` (fixtures/media/mse/`dir`).
fn fixture_in(dir: &str, name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/../../fixtures/media/mse/{dir}/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("fixture")
}

pub(crate) struct Page {
    pub(crate) engine: Engine,
    pub(crate) view: EngineViewId,
    pub(crate) rt: tokio::runtime::Runtime,
    _server: crate::media_fetch_tests::MediaServer,
}

impl Page {
    pub(crate) fn open() -> Page {
        Page::open_with(None)
    }

    /// [`Page::open`] on an engine with media host `backend` (the app's case: audio out).
    pub(crate) fn open_with(
        backend: Option<std::sync::Arc<dyn rustkit_media::host::MediaBackend>>,
    ) -> Page {
        let mut routes: Vec<(&'static str, &'static str, Vec<u8>)> =
            vec![("/", "text/html", b"<!doctype html><body></body>".to_vec())];
        for name in [
            "init.mp4", "seg1.m4s", "seg2.m4s", "seg3.m4s", "seg4.m4s", "seg5.m4s",
        ] {
            let path: &'static str = Box::leak(format!("/av/{name}").into_boxed_str());
            routes.push((path, "application/octet-stream", fixture(name)));
        }
        // The video-only sets (64x48 and 128x96, the cases that corrupt slices and the
        // quality switch), the audio-only sets (44.1 kHz mono, 22.05 kHz stereo).
        for dir in ["v64", "v128", "a", "a22s"] {
            for name in ["init.mp4", "seg1.m4s", "seg2.m4s", "seg3.m4s", "seg4.m4s"] {
                let path: &'static str = Box::leak(format!("/{dir}/{name}").into_boxed_str());
                routes.push((path, "application/octet-stream", fixture_in(dir, name)));
            }
        }
        let server = serve_media(routes);
        let mut engine = Engine::new(EngineConfig::default()).expect("engine");
        engine.set_media_backend(backend);
        let view = engine
            .create_headless_view(Bounds {
                x: 0,
                y: 0,
                width: 200,
                height: 200,
            })
            .expect("view");
        let url = url::Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(engine.load_url(view, url)).expect("load_url");
        engine.execute_script(view, RIG).expect("rig");
        Page {
            engine,
            view,
            rt,
            _server: server,
        }
    }

    pub(crate) fn read(&mut self, expr: &str) -> String {
        let value = self
            .engine
            .execute_script(self.view, &format!("String({expr})"))
            .unwrap();
        value
            .strip_prefix("String(\"")
            .and_then(|v| v.strip_suffix("\")"))
            .unwrap_or(&value)
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
    }

    /// Run an oracle case (an async function body taking `AV`) to its result, pumping the
    /// live loop for up to 10 s.
    pub(crate) fn case(&mut self, body: &str) -> serde_json::Value {
        self.case_within(body, 10)
    }

    /// [`Page::case`], pumping for up to `secs`.
    pub(crate) fn case_within(&mut self, body: &str, secs: u64) -> serde_json::Value {
        let script = format!(
            "window.__out = undefined; (async (AV) => {{ {body} }})({AV:?}).then(\
             (r) => {{ window.__out = JSON.stringify(r); }}, \
             (e) => {{ window.__out = JSON.stringify({{ failed: String(e) }}); }}); 0"
        );
        self.engine
            .execute_script(self.view, &script)
            .expect("case");
        let started = std::time::Instant::now();
        while started.elapsed() < std::time::Duration::from_secs(secs) {
            self.rt.block_on(self.engine.pump_live(self.view, 16));
            if self.read("window.__out !== undefined") == "true" {
                let out = self.read("window.__out");
                return serde_json::from_str(&out).expect("case result");
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!(
            "the case never finished; log so far: {}",
            self.read("JSON.stringify(window.__rig ? __rig.log : null)")
        );
    }
}

impl Page {
    /// The pixel at (x, y) of the view's frame, presented now.
    pub(crate) fn pixel(&mut self, x: usize, y: usize) -> [u8; 3] {
        let path = std::env::temp_dir().join(format!(
            "rustkit-mse-attach-{}-{:?}.ppm",
            std::process::id(),
            std::thread::current().id(),
        ));
        self.engine
            .capture_frame(self.view, path.to_str().unwrap())
            .expect("capture");
        let ppm = std::fs::read(&path).expect("frame");
        let _ = std::fs::remove_file(&path);
        let mut fields = Vec::new();
        let mut pos = 0;
        while fields.len() < 4 {
            let start = pos;
            while !ppm[pos].is_ascii_whitespace() {
                pos += 1;
            }
            fields.push(std::str::from_utf8(&ppm[start..pos]).unwrap().to_string());
            pos += 1;
        }
        let width: usize = fields[1].parse().unwrap();
        let at = pos + (y * width + x) * 3;
        [ppm[at], ppm[at + 1], ppm[at + 2]]
    }
}

pub(crate) fn chrome(case: &str) -> serde_json::Value {
    let receipt: serde_json::Value = serde_json::from_str(RECEIPT).unwrap();
    assert_eq!(receipt["chrome"], "148.0.7778.216");
    receipt["cases"][case].clone()
}

/// A log without its `v:progress` lines (timing; see the module doc).
fn log(value: &serde_json::Value) -> Vec<String> {
    serde_json::from_value::<Vec<String>>(value.clone())
        .expect("log")
        .into_iter()
        .filter(|l| !l.starts_with("v:progress"))
        .collect()
}

/// The events alone: the recorder's step marks (`<…>`) and `sync:` reads left out. A
/// task the bindings queue (`setTimeout(0)`, as web_mse.js runs MSE's queued events)
/// still runs after a fetch the same turn started has resolved, where Chrome's network
/// round trip puts it first (plan row LIVE-TIMER-VS-FETCH): the events keep their order,
/// the marks' place among them does not.
fn events(value: &serde_json::Value) -> Vec<String> {
    log(value)
        .into_iter()
        .filter(|l| !l.starts_with('<') && !l.starts_with("sync:"))
        .collect()
}

/// M-open: `loadstart`, then `sourceopen`; src and currentSrc are the object URL.
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn attaching_opens_the_media_source() {
    let mut page = Page::open();
    let ours = page.case(
        "const r = new Rig(); window.__rig = r;
         const before = { readyState: r.ms.readyState, duration: dur(r.ms.duration), sourceBuffers: r.ms.sourceBuffers.length };
         let closedAdd = null;
         try { r.ms.addSourceBuffer('video/mp4; codecs=\"avc1.42E01E\"'); } catch (e) { closedAdd = e.name; }
         await r.open();
         await sleep(100);
         return { before, closedAdd, log: r.log, url_prefix: r.url.slice(0, 5),
           src_is_url: r.v.src === r.url, after: r.state(), activeSourceBuffers: r.ms.activeSourceBuffers.length,
           currentSrc_is_url: r.v.currentSrc === r.url };",
    );
    let want = chrome("open");
    assert_eq!(log(&ours["log"]), log(&want["log"]));
    for key in [
        "before",
        "closedAdd",
        "url_prefix",
        "src_is_url",
        "after",
        "activeSourceBuffers",
        "currentSrc_is_url",
    ] {
        assert_eq!(ours[key], want[key], "{key}");
    }
}

/// M-append: the init segment brings the metadata (rs 1, the 64x48 size, an Infinity
/// duration), buffered data HAVE_ENOUGH_DATA with `loadeddata`, `canplay`,
/// `canplaythrough`; the element's buffered is the SourceBuffer's. Where among the appends
/// `loadeddata` lands is Chrome's decoder pipeline timing (see below), so the element's
/// events are compared in their own order and the MediaSource's in theirs.
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn appends_bring_the_metadata_then_the_data() {
    let mut page = Page::open();
    let ours = page.case(
        "const r = new Rig(); window.__rig = r;
         await r.open();
         r.add(AV);
         const steps = {};
         steps.init = await r.append(0, '/av/init.mp4');
         steps.seg1 = await r.append(0, '/av/seg1.m4s');
         steps.seg2 = await r.append(0, '/av/seg2.m4s');
         steps.seg3 = await r.append(0, '/av/seg3.m4s');
         await sleep(100);
         return { log: r.log, steps };",
    );
    let want = chrome("append");
    let (ours_log, want_log) = (log(&ours["log"]), log(&want["log"]));
    // The MediaSource's and SourceBuffers' events, in order.
    let not_element = |l: Vec<String>| -> Vec<String> {
        l.into_iter().filter(|x| !x.starts_with("v:")).collect()
    };
    assert_eq!(
        not_element(events(&ours["log"])),
        not_element(events(&want["log"]))
    );
    // The element's own events, in order.
    let element = |l: &Vec<String>| -> Vec<String> {
        l.iter().filter(|x| x.starts_with("v:")).cloned().collect()
    };
    assert_eq!(element(&ours_log), element(&want_log));
    // The metadata comes with the init segment, before the first media segment.
    let at = |l: &Vec<String>, line: &str| l.iter().position(|x| x == line).expect(line);
    for l in [&ours_log, &want_log] {
        let metadata = at(l, "v:loadedmetadata:rs1:ns2:p1:s0:e0");
        assert!(
            at(l, "<sb0.append /av/init.mp4>") < metadata
                && metadata < at(l, "<sb0.append /av/seg1.m4s>")
        );
    }
    // Buffered, durations and size at each step. The readyState read at an append's
    // updateend is Chrome's pipeline timing (1 after seg1 and seg2 there, 4 after seg3):
    // only the last, settled one is compared.
    for step in ["init", "seg1", "seg2", "seg3"] {
        let (mut a, mut b) = (ours["steps"][step].clone(), want["steps"][step].clone());
        if step != "seg3" {
            a["rs"] = serde_json::Value::Null;
            b["rs"] = serde_json::Value::Null;
        }
        assert_eq!(a, b, "{step}");
    }
}

/// M-close: `load()` with no source detaches it: `abort`, `removesourcebuffer`,
/// `sourceclose`, `emptied`, `timeupdate`.
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn a_new_load_detaches_and_closes_it() {
    let mut page = Page::open();
    let ours = page.case(
        "const r = new Rig(); window.__rig = r;
         await r.open();
         r.add(AV);
         await r.append(0, '/av/init.mp4');
         r.mark('removeAttribute(src); load()');
         r.v.removeAttribute('src');
         r.v.load();
         await sleep(200);
         return { log: r.log, ms_state: r.ms.readyState, sourceBuffers: r.ms.sourceBuffers.length };",
    );
    let want = chrome("close");
    assert_eq!(events(&ours["log"]), events(&want["log"]));
    assert_eq!(ours["ms_state"], want["ms_state"]);
    assert_eq!(ours["sourceBuffers"], want["sourceBuffers"]);
}

/// M-attach: `srcObject = mediaSource` throws Chrome's TypeError and attaches nothing.
#[test]
fn src_object_takes_no_media_source() {
    let mut page = Page::open();
    let ours = page.case(
        "const wait = (t, type, ms) => new Promise((r) => { t.addEventListener(type, () => r(true), { once: true }); setTimeout(() => r(false), ms); });
         const v = document.createElement('video'); v.muted = true; document.body.appendChild(v);
         const ms = new MediaSource();
         let out;
         try { v.srcObject = ms; out = { thrown: null }; } catch (e) { out = { thrown: e.name, message: e.message }; }
         const opened = await wait(ms, 'sourceopen', 500);
         Object.assign(out, { opened, same: v.srcObject === ms, srcObject_null: v.srcObject === null, ns: v.networkState,
           err: v.error ? v.error.code : null, ms_state: ms.readyState });
         return out;",
    );
    assert_eq!(ours, chrome("src_object")["src_object"]);
}

/// M-attach: a URL revoked before the load is no MediaSource's: `loadstart`, `error` 4.
#[test]
fn a_revoked_url_fails_the_load() {
    let mut page = Page::open();
    let ours = page.case(
        "const wait = (t, type, ms) => new Promise((r) => { t.addEventListener(type, () => r(true), { once: true }); setTimeout(() => r(false), ms); });
         const v = document.createElement('video'); v.muted = true; document.body.appendChild(v);
         const ms = new MediaSource();
         const url = URL.createObjectURL(ms);
         URL.revokeObjectURL(url);
         const log = [];
         for (const e of ['loadstart', 'error', 'emptied', 'abort']) v.addEventListener(e, () => log.push(e));
         v.src = url;
         const opened = await wait(ms, 'sourceopen', 500);
         return { opened, log, err: v.error ? v.error.code : null, ns: v.networkState, ms_state: ms.readyState };",
    );
    assert_eq!(ours, chrome("src_object")["revoked_before"]);
}

/// M-attach: a second element given an attached MediaSource's URL fails (`error` 4); the
/// first keeps it, and revoking the URL afterwards changes nothing.
#[test]
fn an_attached_media_source_refuses_a_second_element() {
    let mut page = Page::open();
    let ours = page.case(
        "const wait = (t, type, ms) => new Promise((r) => { t.addEventListener(type, () => r(true), { once: true }); setTimeout(() => r(false), ms); });
         const a = document.createElement('video'); a.muted = true; document.body.appendChild(a);
         const b = document.createElement('video'); b.muted = true; document.body.appendChild(b);
         const ms = new MediaSource();
         const url = URL.createObjectURL(ms);
         a.src = url;
         await wait(ms, 'sourceopen', 1000);
         const log = [];
         for (const e of ['loadstart', 'error', 'emptied', 'abort']) b.addEventListener(e, () => log.push(e));
         b.src = url;
         await sleep(500);
         const second = { log, err: b.error ? b.error.code : null, ns: b.networkState, a_err: a.error ? a.error.code : null, ms_state: ms.readyState };
         URL.revokeObjectURL(url);
         await sleep(100);
         return { second, after: { ms_state: ms.readyState, a_src_is_url: a.src === url, a_err: a.error ? a.error.code : null } };",
    );
    let want = chrome("src_object");
    assert_eq!(ours["second"], want["second_element"]);
    assert_eq!(ours["after"], want["revoked_after"]);
}
