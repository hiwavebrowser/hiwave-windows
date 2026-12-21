//! MEDIA-AVF Milestone 1 step 4 (`docs/design/MEDIA_AVF.md` §3.5, §5.1 P-events,
//! P-seek, P-autoplay): play, pause, seek, loop, volume and rate on the engine's side,
//! against a scripted host.
//!
//! Pinned against Chrome for Testing 148.0.7778.216
//! (`tools/parity_oracle/media_play_log.mjs`, receipt
//! `docs/diagnostics/2026-12-07/media_play_cft148.json`): each case loads
//! `color-steps.mp4` (2 s) the way the oracle's case does and records every media
//! event with the state at it (`type:rs:ns:p<paused>:s<seeking>:e<ended>`, runs of
//! `timeupdate` collapsed into one `timeupdate+`), with the same recorder. The host is
//! a [`PlayHost`] whose clock the test moves, so the event order is exact.
//!
//! Where RustKit differs from the receipt, the test says so:
//! - the autoplay policy is desktop Chrome's (`document-user-activation-required`);
//!   headless Chrome 148 does not enforce it (`autoplay_enforced: false` in the
//!   receipt), so an unmuted `play()` with no activation is pinned to the policy:
//!   `NotAllowedError`, no events;
//! - `pause_pending_play`: Chrome reads each event's state when it dispatches it, after
//!   the `pause()` call and part of the load, so its states run ahead of the order;
//!   the order and the promise are pinned, not the states.
//! - #1766 R1 follow-ups (the cases after `time_advances` in the receipt): where a test
//!   runs a script in two turns that Chrome ran in one task, it compares from the
//!   case's first mark on, and says what else it leaves out.
//!
//! Run by the headless engine suite (`cargo test -p rustkit-engine --lib --features
//! headless media_play_tests`).

use super::*;
use crate::media_fetch_tests::serve_media;
use rustkit_media::host::{Command, ItemStatus, MediaBackend, PlayerId, Snapshot};
use std::sync::Mutex;

const RECEIPT: &str = include_str!("../../../../docs/diagnostics/2026-12-07/media_play_cft148.json");
const COLOR_STEPS: &[u8] = include_bytes!("../../../../fixtures/media/color-steps.mp4");

/// One player as the scripted host keeps it.
#[derive(Clone, Default)]
struct FakePlayer {
    answered: u64,
    playing: bool,
    time: f64,
    seeks: u64,
    ended: bool,
}

#[derive(Default)]
struct PlayState {
    /// The host's wall clock (`MediaBackend::now`): moves with the media time in
    /// [`PlayHost::at`] and [`PlayHost::end`] (rate 1), on its own in [`PlayHost::step`].
    wall: f64,
    commands: Vec<String>,
    players: HashMap<PlayerId, FakePlayer>,
    outbox: HashMap<PlayerId, Vec<Snapshot>>,
}

/// A host whose players play when told and whose clock the test moves
/// ([`PlayHost::at`]); seeks complete at once, ends when the test says
/// ([`PlayHost::end`]).
#[derive(Default)]
struct PlayHost {
    state: Mutex<PlayState>,
}

impl PlayHost {
    fn snapshot(id: PlayerId, p: &FakePlayer) -> Snapshot {
        Snapshot {
            player: id,
            answered: p.answered,
            status: ItemStatus::Ready,
            current_time: p.time,
            duration: Some(2.0),
            paused: !p.playing || p.ended,
            ended: p.ended,
            waiting: false,
            seeks: p.seeks,
            natural_size: Some((64.0, 48.0)),
            loaded: vec![(0.0, 2.0)],
        }
    }

    fn push(state: &mut PlayState, id: PlayerId) {
        let snapshot = Self::snapshot(id, &state.players[&id]);
        state.outbox.entry(id).or_default().push(snapshot);
    }

    /// The (only) player's clock reads `time`; the wall clock moves as far.
    fn at(&self, time: f64) {
        let mut state = self.state.lock().unwrap();
        let ids: Vec<PlayerId> = state.players.keys().copied().collect();
        if let Some(first) = ids.first() {
            state.wall += (time - state.players[first].time).abs();
        }
        for id in ids {
            state.players.get_mut(&id).unwrap().time = time;
            Self::push(&mut state, id);
        }
    }

    /// The media time moves `media` seconds while the wall clock moves `wall`.
    fn step(&self, media: f64, wall: f64) {
        let mut state = self.state.lock().unwrap();
        state.wall += wall;
        let ids: Vec<PlayerId> = state.players.keys().copied().collect();
        for id in ids {
            state.players.get_mut(&id).unwrap().time += media;
            Self::push(&mut state, id);
        }
    }

    /// The player reached the end and stopped there.
    fn end(&self) {
        let mut state = self.state.lock().unwrap();
        let ids: Vec<PlayerId> = state.players.keys().copied().collect();
        if let Some(first) = ids.first() {
            state.wall += (2.0 - state.players[first].time).max(0.0);
        }
        for id in ids {
            let p = state.players.get_mut(&id).unwrap();
            p.time = 2.0;
            p.ended = true;
            Self::push(&mut state, id);
        }
    }

    fn commands(&self) -> Vec<String> {
        self.state.lock().unwrap().commands.clone()
    }
}

impl MediaBackend for PlayHost {
    fn send(&self, command: Command) {
        let id = command.player();
        let mut state = self.state.lock().unwrap();
        let name = match &command {
            Command::Create { .. } => "create".to_string(),
            Command::Load { .. } => "load".to_string(),
            Command::Destroy { .. } => "destroy".to_string(),
            Command::Play { .. } => "play".to_string(),
            Command::Pause { .. } => "pause".to_string(),
            Command::Seek { time, .. } => format!("seek {time}"),
            Command::Rate { rate, .. } => format!("rate {rate}"),
            Command::Volume { volume, .. } => format!("volume {volume}"),
        };
        state.commands.push(name);
        if let Command::Destroy { .. } = command {
            state.players.remove(&id);
            state.outbox.remove(&id);
            return;
        }
        let p = state.players.entry(id).or_default();
        p.answered += 1;
        match command {
            Command::Play { .. } => p.playing = true,
            Command::Pause { .. } => p.playing = false,
            Command::Seek { time, .. } => {
                p.time = time;
                p.seeks += 1;
                p.ended = false;
            }
            _ => {}
        }
        Self::push(&mut state, id);
    }

    fn now(&self) -> Option<f64> {
        Some(self.state.lock().unwrap().wall)
    }

    fn drain(&self, player: PlayerId) -> Vec<Snapshot> {
        self.state
            .lock()
            .unwrap()
            .outbox
            .remove(&player)
            .unwrap_or_default()
    }
}

/// The oracle's recorder (`media_play_log.mjs`), word for word in what it logs.
const RECORDER: &str = r#"
window.rec = function (v) {
  var EVENTS = ['loadstart', 'progress', 'suspend', 'abort', 'error', 'emptied', 'stalled',
    'loadedmetadata', 'loadeddata', 'canplay', 'canplaythrough', 'playing', 'waiting',
    'seeking', 'seeked', 'ended', 'durationchange', 'timeupdate', 'play', 'pause',
    'ratechange', 'resize', 'volumechange'];
  var log = { events: [], times: [], promises: [] };
  EVENTS.forEach(function (e) {
    v.addEventListener(e, function () {
      var s = e + ':rs' + v.readyState + ':ns' + v.networkState + ':p' + (+v.paused) + ':s' + (+v.seeking) + ':e' + (+v.ended);
      var last = log.events[log.events.length - 1];
      if (e === 'timeupdate' && last && last.indexOf('timeupdate') === 0) {
        log.events[log.events.length - 1] = 'timeupdate+' + s.slice('timeupdate'.length);
      } else {
        log.events.push(s);
        log.times.push(e + '@' + v.currentTime.toFixed(2));
      }
    });
  });
  log.play = function () {
    var i = log.promises.length;
    log.promises.push('pending');
    log.events.push('<play()>');
    log.times.push('<play()>');
    v.play().then(function () { log.promises[i] = 'resolved'; }, function (e) { log.promises[i] = e.name; });
  };
  log.mark = function (m) { log.events.push('<' + m + '>'); log.times.push('<' + m + '>'); };
  return log;
};
window.video = function (attrs) {
  var v = document.createElement('video');
  Object.keys(attrs || {}).forEach(function (k) {
    if (k === 'muted') v.muted = attrs[k]; else v.setAttribute(k, attrs[k]);
  });
  return v;
};
"#;

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

struct Page {
    engine: Engine,
    view: EngineViewId,
    rt: tokio::runtime::Runtime,
    host: Option<Arc<PlayHost>>,
    _server: crate::media_fetch_tests::MediaServer,
}

impl Page {
    fn open(host: bool) -> Page {
        let html = format!("<!doctype html><body><script>{RECORDER}</script></body>");
        let server = serve_media(vec![
            ("/", "text/html", html.into_bytes()),
            ("/color-steps.mp4", "video/mp4", COLOR_STEPS.to_vec()),
        ]);
        let host = host.then(|| Arc::new(PlayHost::default()));
        let mut engine = Engine::new(EngineConfig::default()).expect("engine");
        engine.set_media_backend(host.clone().map(|h| h as Arc<dyn MediaBackend>));
        let view = engine
            .create_headless_view(Bounds {
                x: 0,
                y: 0,
                width: 200,
                height: 200,
            })
            .expect("view");
        let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
        let rt = rt();
        rt.block_on(engine.load_url(view, url)).expect("load_url");
        Page {
            engine,
            view,
            rt,
            host,
            _server: server,
        }
    }

    fn host(&self) -> &PlayHost {
        self.host.as_ref().expect("a host")
    }

    fn run(&mut self, script: &str) {
        self.engine
            .execute_script(self.view, script)
            .expect("script");
    }

    fn read(&mut self, expr: &str) -> String {
        let value = self
            .engine
            .execute_script(self.view, &format!("String({expr})"))
            .unwrap();
        value
            .strip_prefix("String(\"")
            .and_then(|v| v.strip_suffix("\")"))
            .unwrap_or(&value)
            .replace("\\\"", "\"")
    }

    fn json(&mut self, expr: &str) -> serde_json::Value {
        serde_json::from_str(&self.read(&format!("JSON.stringify({expr})"))).expect("json")
    }

    fn pump(&mut self) {
        self.rt.block_on(self.engine.pump_live(self.view, 16));
    }

    /// Pump a few turns: what the last call or host answer queued is fired.
    fn settle(&mut self) {
        for _ in 0..4 {
            self.pump();
        }
    }

    /// Pump until `expr` reads "true", for up to 5 s.
    fn until(&mut self, expr: &str) {
        let started = std::time::Instant::now();
        while started.elapsed() < std::time::Duration::from_secs(5) {
            self.pump();
            if self.read(expr) == "true" {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("never: {expr}");
    }

    /// The host's clock reads `time`, and the engine has seen it.
    fn at(&mut self, time: f64) {
        self.host().at(time);
        self.settle();
    }

    /// A `<video>` made as the oracle makes it (`attrs` as JSON), recorded as `log`,
    /// loading the fixture, in the document.
    fn video(&mut self, attrs: &str) {
        self.run(&format!(
            "window.v = video({attrs}); window.log = rec(v); v.src = '/color-steps.mp4'; document.body.appendChild(v);"
        ));
    }

    fn events(&mut self) -> Vec<String> {
        serde_json::from_value(self.json("log.events")).unwrap()
    }

    fn promises(&mut self) -> Vec<String> {
        serde_json::from_value(self.json("log.promises")).unwrap()
    }
}

fn receipt() -> serde_json::Value {
    let receipt: serde_json::Value = serde_json::from_str(RECEIPT).unwrap();
    assert_eq!(receipt["chrome"], "148.0.7778.216");
    receipt
}

fn chrome(case: &str, key: &str) -> serde_json::Value {
    receipt()["cases"][case][key].clone()
}

fn chrome_events(case: &str) -> Vec<String> {
    serde_json::from_value(chrome(case, "events")).unwrap()
}

fn chrome_promises(case: &str) -> Vec<String> {
    serde_json::from_value(chrome(case, "promises")).unwrap()
}

/// The event names alone.
fn kinds(events: &[String]) -> Vec<String> {
    events
        .iter()
        .map(|e| e.split(':').next().unwrap().to_string())
        .collect()
}

/// P-events: play after `canplaythrough`, to the end: `play`, `playing`, `timeupdate`s,
/// then `timeupdate`, `pause`, `ended` at the end, with the promise resolved.
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn play_to_the_end_fires_chromes_events() {
    let mut page = Page::open(true);
    page.video("{preload:'auto', muted:true}");
    page.until("v.readyState === 4");
    page.run("log.play()");
    page.settle();
    assert_eq!(page.read("v.paused"), "false");
    page.at(0.3);
    page.at(1.0);
    page.host().end();
    page.settle();
    assert_eq!(page.events(), chrome_events("play_to_end"));
    assert_eq!(page.promises(), chrome_promises("play_to_end"));
    assert_eq!(page.read("v.paused"), "true");
    assert_eq!(page.read("v.ended"), "true");
    assert_eq!(page.read("v.currentTime"), "2");
    assert!(
        page.host().commands().contains(&"play".to_string()),
        "{:?}",
        page.host().commands()
    );
}

/// pause() reads paused at once, fires `timeupdate` then `pause`, and holds the time;
/// play() again resumes from it.
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn pause_and_resume_fire_chromes_events() {
    let mut page = Page::open(true);
    page.video("{preload:'auto', muted:true}");
    page.until("v.readyState === 4");
    page.run("log.play()");
    page.settle();
    page.at(0.3);
    page.run("log.mark('pause()'); v.pause(); window.sync = {paused: v.paused, t: v.currentTime};");
    assert_eq!(page.read("sync.paused"), "true");
    page.settle();
    page.at(0.46);
    assert_eq!(page.read("v.currentTime"), "0.3", "paused, the time holds");
    page.run("log.play()");
    page.settle();
    page.at(0.8);
    page.host().end();
    page.settle();
    assert_eq!(page.events(), chrome_events("pause_resume"));
    assert_eq!(page.promises(), chrome_promises("pause_resume"));
    assert!(page.host().commands().contains(&"pause".to_string()));
}

/// play() on a `preload=none` element that waits: the load runs (no second
/// `loadstart`), `waiting` until the data is there, then `playing` before
/// `canplaythrough`.
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn play_before_data_waits_then_plays() {
    let mut page = Page::open(true);
    page.video("{preload:'none', muted:true}");
    page.until("log.events.length >= 2");
    page.run("log.play()");
    page.until("v.readyState === 4");
    page.settle();
    page.at(0.3);
    page.run("v.pause()");
    page.settle();
    assert_eq!(page.events(), chrome_events("play_before_data"));
    assert_eq!(page.promises(), chrome_promises("play_before_data"));
}

/// P-seek: paused, `currentTime = 0.55` reads 0.55 and seeking at once; `seeking` at
/// HAVE_METADATA, then `timeupdate`, `seeked`, `canplay`, `canplaythrough`; the host is
/// asked to seek to 0.55.
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn a_paused_seek_fires_chromes_events() {
    let mut page = Page::open(true);
    page.video("{preload:'auto', muted:true}");
    page.until("v.readyState === 4");
    page.settle();
    page.run("log.mark('currentTime=0.55'); v.currentTime = 0.55; window.sync = {seeking: v.seeking, t: v.currentTime};");
    assert_eq!(page.json("sync"), chrome("seek_paused", "sync"));
    page.settle();
    assert_eq!(page.events(), chrome_events("seek_paused"));
    assert_eq!(page.read("v.currentTime"), "0.55");
    assert!(
        page.host().commands().contains(&"seek 0.55".to_string()),
        "{:?}",
        page.host().commands()
    );
}

/// A seek while playing adds `waiting` after `seeking`, and `playing` after `canplay`.
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn a_seek_while_playing_fires_chromes_events() {
    let mut page = Page::open(true);
    page.video("{preload:'auto', muted:true}");
    page.until("v.readyState === 4");
    page.run("log.play()");
    page.settle();
    page.at(0.3);
    page.run("log.mark('currentTime=1.5'); v.currentTime = 1.5;");
    page.settle();
    page.at(1.8);
    page.host().end();
    page.settle();
    assert_eq!(page.events(), chrome_events("seek_playing"));
    assert_eq!(page.promises(), chrome_promises("seek_playing"));
}

/// `loop`: the end is a seek to 0 and playing goes on (no `pause`, no `ended`).
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn loop_seeks_to_the_start_and_plays_on() {
    let mut page = Page::open(true);
    page.video("{preload:'auto', muted:true, loop:''}");
    page.until("v.readyState === 4");
    page.run("log.play()");
    page.settle();
    page.at(0.3);
    page.at(1.0);
    page.host().end();
    page.settle();
    page.at(0.3);
    page.at(0.6);
    page.run("log.mark('pause()'); v.pause();");
    page.settle();
    assert_eq!(page.events(), chrome_events("loop"));
    assert_eq!(page.read("v.ended"), "false");
    let commands = page.host().commands();
    let seek = commands
        .iter()
        .rposition(|c| c == "seek 0")
        .expect("a seek to 0");
    assert!(
        commands[seek..].contains(&"play".to_string()),
        "plays on after the loop: {commands:?}"
    );
}

/// volume, muted and the rates: one event per change, after the script; a repeated
/// value fires nothing; an out-of-range volume throws IndexSizeError. The host gets the
/// output volume (0 when muted) and the rate.
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn volume_and_rate_fire_chromes_events() {
    let mut page = Page::open(true);
    page.video("{preload:'auto'}");
    page.until("v.readyState === 4");
    page.settle();
    page.run(
        "log.mark('volume=0.5'); v.volume = 0.5; log.mark('volume=0.5 again'); v.volume = 0.5;\
         log.mark('muted=true'); v.muted = true; log.mark('playbackRate=2'); v.playbackRate = 2;\
         log.mark('defaultPlaybackRate=1.5'); v.defaultPlaybackRate = 1.5;\
         window.thrown = null; try { v.volume = 2; } catch (e) { thrown = e.name; }",
    );
    page.settle();
    assert_eq!(page.events(), chrome_events("volume_rate"));
    assert_eq!(
        page.read("v.volume"),
        chrome("volume_rate", "volume").to_string()
    );
    assert_eq!(
        page.read("v.muted"),
        chrome("volume_rate", "muted").to_string()
    );
    assert_eq!(
        page.read("v.playbackRate"),
        chrome("volume_rate", "rate").to_string()
    );
    assert_eq!(
        page.read("v.defaultPlaybackRate"),
        chrome("volume_rate", "defaultRate").to_string()
    );
    assert_eq!(
        page.read("thrown"),
        chrome("volume_rate", "volume2").as_str().unwrap()
    );
    let commands = page.host().commands();
    assert!(commands.contains(&"volume 0.5".to_string()), "{commands:?}");
    assert!(commands.contains(&"volume 0".to_string()), "{commands:?}");
    assert!(commands.contains(&"rate 2".to_string()), "{commands:?}");
}

/// P-autoplay: `autoplay` on a muted element plays once the data is there, after
/// `canplaythrough`.
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn muted_autoplay_plays() {
    let mut page = Page::open(true);
    page.video("{preload:'auto', muted:true, autoplay:''}");
    page.until("v.readyState === 4");
    page.settle();
    page.at(0.3);
    page.at(0.6);
    assert_eq!(page.events(), chrome_events("autoplay_muted"));
    assert_eq!(page.read("v.paused"), "false");
}

/// The autoplay policy (desktop Chrome's; headless Chrome 148 does not enforce it):
/// unmuted `play()` with no user activation rejects with NotAllowedError and fires
/// nothing; after an activation it plays as Chrome does.
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn unmuted_play_needs_a_user_activation() {
    let mut page = Page::open(true);
    page.video("{preload:'auto'}");
    page.until("v.readyState === 4");
    page.settle();
    page.run("log.play()");
    page.settle();
    assert_eq!(page.promises(), vec!["NotAllowedError".to_string()]);
    assert_eq!(page.read("v.paused"), "true");
    let before = chrome_events("play_unmuted_no_activation");
    assert_eq!(
        page.events(),
        [&before[..9], &["<play()>".to_string()]].concat()
    );

    let mut page = Page::open(true);
    page.video("{preload:'auto'}");
    page.until("v.readyState === 4");
    page.settle();
    page.engine.views[&page.view]
        .bindings
        .as_ref()
        .unwrap()
        .notify_user_activation();
    page.run("log.play()");
    page.settle();
    page.at(0.02);
    page.at(0.3);
    let mut ours = page.events();
    let chrome_after = chrome_events("play_unmuted_after_click");
    ours.truncate(chrome_after.len());
    assert_eq!(ours, chrome_after);
    assert_eq!(page.promises(), chrome_promises("play_unmuted_after_click"));
}

/// play() on a source that fails: `play` and `waiting` come before `loadstart`, the
/// `error` reads as playing, then `timeupdate` and `pause`; the promise rejects with
/// NotSupportedError.
#[test]
fn play_on_a_missing_source_rejects() {
    let mut page = Page::open(true);
    page.run(
        "window.v = video({preload:'auto', muted:true}); window.log = rec(v); v.src = '/missing.mp4';\
         document.body.appendChild(v); log.play();",
    );
    page.until("v.networkState === 3");
    page.settle();
    assert_eq!(page.events(), chrome_events("play_404"));
    assert_eq!(page.promises(), chrome_promises("play_404"));
    assert_eq!(
        page.read("v.error.code"),
        chrome("play_404", "error").to_string()
    );
}

/// pause() right after play(), before any data: the promise is aborted (AbortError)
/// and the load still runs to the end (play() asked for the data).
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn pause_aborts_a_pending_play() {
    let mut page = Page::open(true);
    page.video("{preload:'none', muted:true}");
    page.run("log.play(); log.mark('pause()'); v.pause();");
    page.until("v.readyState === 4");
    page.settle();
    assert_eq!(
        kinds(&page.events()),
        kinds(&chrome_events("pause_pending_play"))
    );
    assert_eq!(page.promises(), chrome_promises("pause_pending_play"));
}

/// currentTime moves between events while playing (no `timeupdate` needed to read it).
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn current_time_moves_between_events() {
    let mut page = Page::open(true);
    page.video("{preload:'auto', muted:true}");
    page.until("v.readyState === 4");
    page.run("v.play()");
    page.settle();
    page.at(0.1);
    let a: f64 = page.read("v.currentTime").parse().unwrap();
    page.at(0.2 + a);
    let b: f64 = page.read("v.currentTime").parse().unwrap();
    let chrome = chrome("time_advances", "delta").as_f64().unwrap();
    assert!(
        ((b - a) - chrome).abs() < 1e-9,
        "moved {} (Chrome 148: {chrome})",
        b - a
    );
}

/// With no player host (the headless `EngineBuilder` default), play() rejects as before
/// step 4 and nothing fires.
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn without_a_host_play_rejects() {
    let mut page = Page::open(false);
    page.video("{preload:'auto', muted:true}");
    page.until("v.readyState === 4");
    page.settle();
    page.run("log.play()");
    page.settle();
    assert_eq!(page.promises(), vec!["NotSupportedError".to_string()]);
    assert_eq!(page.read("v.paused"), "true");
}

// ---- #1766 R1 follow-ups (review 6231363398), each against its receipt case.

/// (1) `playbackRate` outside 0 or [0.0625, 16] throws NotSupportedError and keeps its
/// value; `defaultPlaybackRate` ignores such values. `load()` drops the queued
/// `ratechange`s and sets `playbackRate` back to `defaultPlaybackRate`: `abort`,
/// `emptied`, `timeupdate`, `ratechange`, then the new load.
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn playback_rate_limits_and_the_load_reset_are_chromes() {
    let mut page = Page::open(true);
    page.video("{preload:'auto'}");
    page.until("v.readyState === 4");
    page.settle();
    page.run(
        "window.tries = {};\
         ['playbackRate', 'defaultPlaybackRate'].forEach(function (prop) {\
           [-1, 0, 0.05, 0.0625, 16, 17, 3].forEach(function (val) {\
             var r; try { v[prop] = val; r = 'ok'; } catch (e) { r = e.name; }\
             tries[prop + '=' + val] = r + ':' + v[prop];\
           });\
         });\
         v.defaultPlaybackRate = 1.5; v.playbackRate = 2;\
         log.mark('load()'); v.load();\
         window.afterLoad = { rate: v.playbackRate, defaultRate: v.defaultPlaybackRate };",
    );
    assert_eq!(page.json("tries"), chrome("rate_limits", "tries"));
    page.until("v.readyState === 4");
    page.settle();
    assert_eq!(page.events(), chrome_events("rate_limits"));
    assert_eq!(page.json("afterLoad"), chrome("rate_limits", "after_load"));
    assert_eq!(page.read("v.playbackRate"), "1.5");
    assert!(
        page.host().commands().contains(&"rate 1.5".to_string()),
        "{:?}",
        page.host().commands()
    );
}

/// The events from the case's first mark on.
fn from_mark(events: &[String]) -> Vec<String> {
    let at = events
        .iter()
        .position(|e| e.starts_with('<'))
        .expect("a mark");
    events[at..].to_vec()
}

/// (2) A pending play() rejects with AbortError when a new `src` starts a new load;
/// the queued `play` / `waiting` go with the old load. (RustKit's first load ran a
/// turn earlier, so the comparison starts at the play() mark.)
#[test]
fn a_new_src_aborts_a_pending_play() {
    let mut page = Page::open(true);
    page.video("{preload:'none', muted:true}");
    page.until("log.events.length >= 2");
    page.run("log.play(); log.mark('src=again'); v.src = '/color-steps.mp4#2';");
    page.settle();
    assert_eq!(
        from_mark(&page.events()),
        chrome_events("pending_play_new_src")
    );
    assert_eq!(page.promises(), chrome_promises("pending_play_new_src"));
}

/// (2) A pending play() rejects with AbortError on `load()`. Compared up to the new
/// `loadstart`: after it Chrome loads the `preload=none` resource anyway, RustKit
/// waits (a new load forgets that play() asked for data).
#[test]
fn load_aborts_a_pending_play() {
    let mut page = Page::open(true);
    page.video("{preload:'none', muted:true}");
    page.until("log.events.length >= 2");
    page.run("log.play(); log.mark('load()'); v.load();");
    page.settle();
    let upto = |events: Vec<String>| {
        let end = events
            .iter()
            .position(|e| e.starts_with("loadstart"))
            .expect("loadstart");
        kinds(&events[..=end])
    };
    assert_eq!(
        upto(from_mark(&page.events())),
        upto(chrome_events("pending_play_load"))
    );
    assert_eq!(page.promises(), chrome_promises("pending_play_load"));
}

/// (2) A pending play() rejects with AbortError when the element leaves the document:
/// removal runs the pause steps (`timeupdate`, `pause`). Chrome also fires the
/// deferred `loadstart` and loads on; those are left out.
#[test]
fn removal_aborts_a_pending_play() {
    let mut page = Page::open(true);
    page.video("{preload:'none', muted:true}");
    page.until("log.events.length >= 2");
    page.run("log.play(); log.mark('remove()'); v.remove();");
    page.settle();
    let playback = |events: Vec<String>| -> Vec<String> {
        kinds(&from_mark(&events))
            .into_iter()
            .filter(|k| {
                k.starts_with('<')
                    || ["play", "waiting", "timeupdate", "pause"].contains(&k.as_str())
            })
            .collect()
    };
    assert_eq!(
        playback(page.events()),
        playback(chrome_events("pending_play_removed"))
    );
    assert_eq!(page.promises(), chrome_promises("pending_play_removed"));
    assert_eq!(
        page.read("v.paused"),
        chrome("pending_play_removed", "paused").to_string()
    );
}

/// (3) A playing element taken out pauses (`timeupdate`, `pause`) and keeps its
/// position; put back, it reads paused and plays on from there to the end, and its
/// getters follow the engine again (#1766 R1: its `seq` restarted, so overrides stuck).
/// One difference from Chrome, kept on purpose: RustKit frees a removed element's
/// player, bytes and fetches (M1, media_host_tests / media_fetch_tests), so put back it
/// loads again and seeks to its old position; those load events are left out.
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn a_removed_and_reinserted_element_reads_its_state() {
    let mut page = Page::open(true);
    page.video("{preload:'auto', muted:true}");
    page.until("v.readyState === 4");
    page.settle();
    page.run("log.play()");
    page.settle();
    page.at(0.3);
    page.run("log.mark('remove()'); v.remove();");
    page.settle();
    page.run("window.removed = { paused: v.paused, t: +v.currentTime.toFixed(1) };");
    page.run("log.mark('append'); document.body.appendChild(v);");
    page.run("window.early = { paused: v.paused, t: +v.currentTime.toFixed(1) };");
    page.until("v.readyState === 4 && !v.seeking");
    page.settle();
    page.run("window.back = { paused: v.paused, t: +v.currentTime.toFixed(1) };");
    page.run("log.play()");
    page.settle();
    page.at(1.0);
    page.host().end();
    page.settle();
    assert_eq!(page.json("removed"), chrome("reinsert", "removed"));
    assert_eq!(page.json("early"), chrome("reinsert", "back"));
    assert_eq!(page.json("back"), chrome("reinsert", "back"));
    let mut ours = page.events();
    let append = ours.iter().position(|e| e == "<append>").unwrap();
    let play = append + ours[append..].iter().position(|e| e == "<play()>").unwrap();
    let reload: Vec<String> = ours.drain(append + 1..play).collect();
    assert!(
        reload.first().is_some_and(|e| e.starts_with("loadstart")),
        "{reload:?}"
    );
    assert!(reload.iter().any(|e| e.starts_with("seeked")), "{reload:?}");
    assert_eq!(ours, chrome_events("reinsert"));
    assert_eq!(page.promises(), chrome_promises("reinsert"));
    assert_eq!(
        page.json("({ paused: v.paused, ended: v.ended, t: +v.currentTime.toFixed(2) })"),
        chrome("reinsert", "final")
    );
}

/// (4) `currentTime` set before metadata is the default playback start position: the
/// getter reads it at once, and once metadata is in, the element seeks there
/// (`seeking` already true at `durationchange`) before `loadeddata`. Turning
/// `preload` from none to auto loads on, with no new `loadstart`.
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn current_time_before_metadata_is_the_start_position() {
    let mut page = Page::open(true);
    page.video("{preload:'none'}");
    page.until("log.events.length >= 2");
    page.run(
        "log.mark('currentTime=1.25'); v.currentTime = 1.25;\
         window.early = { t: v.currentTime, rs: v.readyState, seeking: v.seeking };\
         log.mark('preload=auto'); v.preload = 'auto';",
    );
    assert_eq!(page.json("early"), chrome("time_before_metadata", "read"));
    page.until("v.readyState === 4");
    page.settle();
    assert_eq!(page.events(), chrome_events("time_before_metadata"));
    assert_eq!(
        page.json("({ t: v.currentTime, seeking: v.seeking })"),
        chrome("time_before_metadata", "final")
    );
    assert!(
        page.host().commands().contains(&"seek 1.25".to_string()),
        "{:?}",
        page.host().commands()
    );
}

/// (5) The autoplay policy (desktop Chrome's: headless Chrome 148 does not enforce it,
/// so the receipt keeps playing): unmuting a muted, playing element with no user
/// activation fires `volumechange`, then pauses it (`timeupdate`, `pause`); `muted`
/// reads false. After an activation it plays on, as the receipt does.
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn unmuting_without_activation_pauses() {
    let mut page = Page::open(true);
    page.video("{preload:'auto', muted:true}");
    page.until("v.readyState === 4");
    page.settle();
    page.run("log.play()");
    page.settle();
    page.run("log.mark('muted=false'); v.muted = false;");
    page.settle();
    let chrome_log = chrome_events("unmute_while_playing");
    let mark = chrome_log
        .iter()
        .position(|e| e == "<muted=false>")
        .unwrap();
    let mut want = chrome_log[..=mark + 1].to_vec();
    assert!(want[mark + 1].starts_with("volumechange:rs4:ns1:p0"));
    want.push("timeupdate:rs4:ns1:p1:s0:e0".into());
    want.push("pause:rs4:ns1:p1:s0:e0".into());
    assert_eq!(page.events(), want);
    assert_eq!(page.read("v.paused"), "true");
    assert_eq!(page.read("v.muted"), "false");
    assert!(
        page.host().commands().contains(&"pause".to_string()),
        "{:?}",
        page.host().commands()
    );

    let mut page = Page::open(true);
    page.video("{preload:'auto', muted:true}");
    page.until("v.readyState === 4");
    page.settle();
    page.run("log.play()");
    page.settle();
    page.engine.views[&page.view]
        .bindings
        .as_ref()
        .unwrap()
        .notify_user_activation();
    page.run("v.muted = false;");
    page.settle();
    assert_eq!(
        page.read("v.paused"),
        chrome("unmute_while_playing", "paused").to_string()
    );
}

/// (6) `timeupdate` comes every ~250 ms of wall time whatever the rate (Chrome 148:
/// 3 in 900 ms at both 2x and 0.5x), not every 250 ms of media time.
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn timeupdate_follows_the_wall_clock() {
    for (rate, key) in [(2.0, "rate2"), (0.5, "rate0.5")] {
        let mut page = Page::open(true);
        page.video("{preload:'auto', muted:true}");
        page.until("v.readyState === 4");
        page.settle();
        page.run(&format!(
            "v.playbackRate = {rate}; window.tu = 0; v.addEventListener('timeupdate', function () {{ tu++; }}); v.play();"
        ));
        page.settle();
        for _ in 0..18 {
            page.host().step(0.05 * rate, 0.05);
            page.settle();
        }
        let chrome_count = receipt()["cases"]["timeupdate_clock"][key]["count"]
            .as_u64()
            .unwrap();
        assert_eq!(page.read("tu"), chrome_count.to_string(), "rate {rate}");
    }
}

/// #1766 R1 (2), the blocker: the `muted` content attribute seeds `muted` only when the
/// parser makes the element (HTML §4.8.11.10; Chrome 148, `muted_attr_script`: set by
/// script it leaves `muted` false, before and after its removal). The R1 script, in one
/// task: set the attribute by script, insert, play(), remove it. Under desktop Chrome's
/// policy, with no activation, play() is refused and the host never hears Play (headless
/// Chrome does not enforce the policy, so only `muted` is Chrome's here).
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn the_muted_attribute_set_by_script_does_not_allow_autoplay() {
    let mut page = Page::open(true);
    page.run(
        "window.v = document.createElement('video'); v.preload = 'auto'; window.log = rec(v);\
         v.setAttribute('muted', ''); window.m1 = v.muted; v.src = '/color-steps.mp4';\
         document.body.appendChild(v); log.play(); v.removeAttribute('muted'); window.m2 = v.muted;",
    );
    page.until("v.readyState === 4");
    page.settle();
    page.at(0.3);
    assert_eq!(
        page.read("[m1, m2]"),
        format!(
            "{},{}",
            chrome("muted_attr_script", "mutedAfterSet"),
            chrome("muted_attr_script", "mutedAfterRemove")
        )
    );
    assert_eq!(page.promises(), vec!["NotAllowedError".to_string()]);
    assert_eq!(page.read("[v.paused, v.muted]"), "true,false");
    let commands = page.host().commands();
    assert!(!commands.iter().any(|c| c == "play"), "{commands:?}");
}

/// A parsed `<video muted>` stays muted when the attribute goes, playing (Chrome 148,
/// `muted_attr_parsed`); its output stays silent; a clone of a muted-attribute element is
/// muted, and `defaultMuted = false` leaves `muted` alone.
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn removing_the_muted_attribute_while_playing_keeps_it_muted() {
    let mut page = Page::open(true);
    page.run(
        "var box = document.createElement('div');\
         box.innerHTML = '<video muted preload=auto src=\"/color-steps.mp4\"></video>';\
         window.v = box.firstChild; window.log = rec(v); window.parsed = v.muted;\
         document.body.appendChild(box);",
    );
    page.until("v.readyState === 4");
    page.settle();
    page.run("log.play()");
    page.settle();
    page.at(0.2);
    page.run("v.removeAttribute('muted')");
    page.settle();
    page.at(0.5);
    let after = chrome("muted_attr_parsed", "afterRemove");
    assert_eq!(
        page.read("parsed"),
        chrome("muted_attr_parsed", "parsed").to_string()
    );
    assert_eq!(
        page.read("[v.muted, v.paused]"),
        format!("{},{}", after["muted"], after["paused"])
    );
    let commands = page.host().commands();
    let volumes: Vec<&String> = commands
        .iter()
        .filter(|c| c.starts_with("volume"))
        .collect();
    assert!(volumes.iter().all(|c| *c == "volume 0"), "{commands:?}");
    page.run(
        "v.setAttribute('muted', ''); window.clone = v.cloneNode(true); v.defaultMuted = false;",
    );
    assert_eq!(
        page.read("[clone.muted, v.muted]"),
        format!(
            "{},{}",
            chrome("muted_attr_parsed", "cloneMuted"),
            chrome("muted_attr_parsed", "afterDefaultMutedFalse")
        )
    );
}

/// #1766 R1 (2) nit: unmuting a playing element with no activation pauses it, and the
/// host hears Pause before the audible volume, so no command leaves it audible.
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn an_unmute_the_policy_refuses_pauses_before_the_volume() {
    let mut page = Page::open(true);
    page.video("{preload:'auto', muted:true}");
    page.until("v.readyState === 4");
    page.settle();
    page.run("log.play()");
    page.settle();
    page.at(0.2);
    let before = page.host().commands().len();
    page.run("v.muted = false; v.volume = 0.7;");
    page.settle();
    let commands = page.host().commands()[before..].to_vec();
    let pause = commands.iter().position(|c| c == "pause");
    let audible = commands
        .iter()
        .position(|c| c.starts_with("volume") && c != "volume 0");
    assert!(pause.is_some(), "{commands:?}");
    if let Some(audible) = audible {
        assert!(pause.unwrap() < audible, "{commands:?}");
    }
    assert_eq!(page.read("v.paused"), "true");
}

/// #1766 R1 (2) nit: play() on a muted element never inserted loads and plays it, with
/// Chrome 148's events (`detached_play`), not an AbortError.
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn a_never_inserted_element_plays() {
    let mut page = Page::open(true);
    page.run(
        "window.v = video({preload:'auto', muted:true}); window.log = rec(v);\
         v.src = '/color-steps.mp4'; log.play();",
    );
    page.until("v.readyState === 4");
    page.settle();
    page.at(0.3);
    let chrome_log = chrome_events("detached_play");
    let mut ours = page.events();
    ours.truncate(chrome_log.len());
    // A run of `timeupdate`s is one entry, `timeupdate+` once there are more (their
    // count is the clock's).
    let kind = |e: &[String]| -> Vec<String> {
        kinds(e)
            .into_iter()
            .map(|k| k.trim_end_matches('+').to_string())
            .collect()
    };
    assert_eq!(kind(&ours), kind(&chrome_log));
    assert_eq!(page.promises(), chrome_promises("detached_play"));
    assert_eq!(
        page.read("v.paused"),
        chrome("detached_play", "paused").to_string()
    );
    assert!(page.host().commands().iter().any(|c| c == "play"));
}
