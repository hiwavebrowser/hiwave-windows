//! MSE playback (MEDIA-AVF M2): an element attached to a MediaSource plays over the
//! engine's own clock through its buffered ranges: `timeupdate` while playing, `waiting`
//! at HAVE_CURRENT_DATA where the buffered data runs out and `canplay` / `playing` when
//! an append covers it again, `ended` at the duration `endOfStream()` set; a seek
//! completes (`seeked`) only once data at its target is buffered, and with an infinite
//! duration it is clamped to the highest buffered end (MSE §2.4.4 `seekable`). The frame
//! painted is the one at `currentTime`.
//!
//! Oracle: Chrome for Testing 148.0.7778.216 through
//! `tools/parity_oracle/media_mse_log.mjs`, receipt
//! `docs/diagnostics/2026-12-07/media_mse_cft148.json` (cases `play_through`,
//! `play_starve`, `play_pause_frame`, `play_seek`, `seek`); the case scripts below are
//! the oracle's, run on its recorder.
//!
//! RustKit's canvas does not draw a `<video>` yet, so the recorder's `centre()` (a
//! `drawImage` of the video) reads null here ([`NO_CENTRE`]); the frame a case leaves on
//! screen is read from the presented frame instead, where Chrome's `centre()` read it.
//!
//! Chrome's readyState follows its media pipeline asynchronously: after appends it often
//! still reads HAVE_METADATA when `play()` runs, so its `play()` fires `waiting` then
//! `loadeddata`, `canplay`, `playing`, `canplaythrough`, where RustKit (HAVE_ENOUGH_DATA
//! as soon as data covers the position) fires `play`, `playing`. Through the first
//! `playing` (and a `canplaythrough` right after it) the logs are compared without those
//! readiness events and without the readyState. `timeupdate` is timing (every ~250 ms)
//! and is checked on its own: one comes before each `pause`.
//!
//! Run by the headless engine suite (`cargo test -p rustkit-engine --lib --features
//! headless media_mse_play_tests`).

use crate::media_mse_attach_tests::{chrome, Page};

/// The fixture's frame colours (tools/media_fixtures/make_mse_fixtures.swift): frame n
/// is `COLOURS[n % 10]`, 10 fps, the first frame at 48.3 ms.
const COLOURS: [[u8; 3]; 10] = [
    [255, 0, 0],
    [0, 255, 0],
    [0, 0, 255],
    [255, 255, 0],
    [0, 255, 255],
    [255, 0, 255],
    [255, 255, 255],
    [0, 0, 0],
    [255, 128, 0],
    [128, 0, 255],
];
const FIRST_FRAME: f64 = 0.0483;

/// Run before a case: `centre()` reads null (see the module doc).
const NO_CENTRE: &str = "Rig.prototype.centre = function () { return null; };";

/// The fixture colour nearest `rgb`, by index.
fn nearest(rgb: [u8; 3]) -> usize {
    let d = |c: [u8; 3]| -> i32 { (0..3).map(|i| (rgb[i] as i32 - c[i] as i32).pow(2)).sum() };
    (0..COLOURS.len()).min_by_key(|&i| d(COLOURS[i])).unwrap()
}

/// The colour index of the frame shown at `t`.
fn frame_at(t: f64) -> usize {
    (((t - FIRST_FRAME) / 0.1 + 1e-6).floor().max(0.0) as usize) % 10
}

fn rgb(value: &serde_json::Value) -> [u8; 3] {
    let v: Vec<u8> = serde_json::from_value(value.clone()).expect("rgb");
    [v[0], v[1], v[2]]
}

fn lines(value: &serde_json::Value) -> Vec<String> {
    serde_json::from_value(value.clone()).expect("log")
}

/// The log from `mark` on: events only (no `sync:` reads, no SourceBuffer events, no
/// marks, no `progress` or `timeupdate`), and through the first `playing` (and the
/// `canplaythrough` right after it) without the readiness events or the readyState
/// (see the module doc).
fn played(value: &serde_json::Value, mark: &str) -> Vec<String> {
    let all = lines(value);
    let from = all
        .iter()
        .position(|l| l == &format!("<{mark}>"))
        .unwrap_or_else(|| panic!("no <{mark}> in {all:#?}"));
    let mut out = Vec::new();
    let mut playing = false;
    let mut just_playing = false;
    for l in &all[from + 1..] {
        if l.starts_with('<')
            || l.starts_with("sync:")
            || l.starts_with("sb")
            || l.starts_with("v:progress")
            || l.starts_with("v:timeupdate")
        {
            continue;
        }
        let kind = l.split(':').nth(1).unwrap_or("");
        if std::mem::take(&mut just_playing) && kind == "canplaythrough" {
            continue;
        }
        if !playing {
            if matches!(
                kind,
                "waiting" | "loadeddata" | "canplay" | "canplaythrough"
            ) {
                continue;
            }
            playing = kind == "playing";
            just_playing = playing;
            let masked: Vec<&str> = l
                .split(':')
                .map(|f| if f.starts_with("rs") { "rs*" } else { f })
                .collect();
            out.push(masked.join(":"));
            continue;
        }
        out.push(l.clone());
    }
    out
}

/// Each `pause` in the log right after a `timeupdate` (progress aside).
fn timeupdate_before_pause(value: &serde_json::Value) -> bool {
    let all: Vec<String> = lines(value)
        .into_iter()
        .filter(|l| !l.starts_with("v:progress") && !l.starts_with('<'))
        .collect();
    all.iter()
        .enumerate()
        .filter(|(_, l)| l.starts_with("v:pause:"))
        .all(|(i, _)| i > 0 && all[i - 1].starts_with("v:timeupdate"))
}

const PLAY_THROUGH: &str = r#"
    const r = new Rig();
    await r.open();
    r.add(AV);
    await r.append(0, '/av/init.mp4');
    for (const s of ['seg1', 'seg2', 'seg3', 'seg4']) await r.append(0, `/av/${s}.m4s`);
    r.mark('endOfStream()');
    r.ms.endOfStream();
    await sleep(100);
    r.mark('play()');
    const t0 = performance.now();
    await r.v.play();
    const ended = await r.until('ended', 8000);
    const took = +((performance.now() - t0) / 1000).toFixed(1);
    await sleep(100);
    return { log: r.log, ended, took_s: took, t: +r.v.currentTime.toFixed(4), paused: r.v.paused, final: r.state() };
"#;

#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn it_plays_through_to_the_end_of_stream() {
    let want = chrome("play_through");
    let mut page = Page::open();
    let got = page.case(PLAY_THROUGH);
    assert_eq!(
        played(&got["log"], "play()"),
        played(&want["log"], "play()"),
        "{got:#}"
    );
    for key in ["ended", "t", "paused", "final"] {
        assert_eq!(got[key], want[key], "{key}: {got:#}");
    }
    assert!(timeupdate_before_pause(&got["log"]), "{got:#}");
    // 4.05 s of media at rate 1 (Chrome 4.1 s); the upper bound leaves room for a
    // loaded runner (rule 7).
    let took = got["took_s"].as_f64().unwrap();
    assert!((3.8..8.0).contains(&took), "took {took} s");
}

const PLAY_STARVE: &str = r#"
    const r = new Rig();
    await r.open();
    r.add(AV);
    await r.append(0, '/av/init.mp4');
    await r.append(0, '/av/seg1.m4s');
    r.mark('play()');
    await r.v.play();
    const waited = await r.until('waiting', 4000);
    const at_waiting = { t: +r.v.currentTime.toFixed(4), rs: r.v.readyState, paused: r.v.paused };
    await sleep(300);
    const still = +r.v.currentTime.toFixed(4);
    await r.append(0, '/av/seg2.m4s');
    const resumed = await r.until('playing', 3000);
    await sleep(300);
    r.mark('pause()');
    r.v.pause();
    await sleep(100);
    return { log: r.log, waited, at_waiting, still, resumed, paused_t_above: r.v.currentTime > 1.1 };
"#;

#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn it_waits_where_the_buffered_data_ends_and_plays_on_after_an_append() {
    let want = chrome("play_starve");
    let mut page = Page::open();
    let got = page.case(PLAY_STARVE);
    assert_eq!(
        played(&got["log"], "play()"),
        played(&want["log"], "play()"),
        "{got:#}"
    );
    for key in ["waited", "resumed", "paused_t_above"] {
        assert_eq!(got[key], want[key], "{key}: {got:#}");
    }
    assert_eq!(got["at_waiting"]["rs"], want["at_waiting"]["rs"], "{got:#}");
    assert_eq!(got["at_waiting"]["paused"], false, "{got:#}");
    // Chrome stops at 0.9601 (its audio runs out first); the buffered end is 1.0217.
    let t = got["at_waiting"]["t"].as_f64().unwrap();
    assert!((0.9..=1.0217).contains(&t), "waiting at {t}");
    assert_eq!(
        got["still"], got["at_waiting"]["t"],
        "the position moved while waiting"
    );
    assert!(timeupdate_before_pause(&got["log"]), "{got:#}");
}

const PLAY_PAUSE_FRAME: &str = r#"
    const r = new Rig();
    await r.open();
    r.add(AV);
    await r.append(0, '/av/init.mp4');
    await r.append(0, '/av/seg1.m4s');
    await r.append(0, '/av/seg2.m4s');
    r.mark('play()');
    await r.v.play();
    await sleep(600);
    r.mark('pause()');
    r.v.pause();
    await sleep(200);
    return { log: r.log, t: +r.v.currentTime.toFixed(4), pixel: r.centre() };
"#;

#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn a_paused_video_shows_the_frame_at_its_position() {
    let want = chrome("play_pause_frame");
    let chrome_t = want["t"].as_f64().unwrap();
    assert_eq!(
        nearest(rgb(&want["pixel"])),
        frame_at(chrome_t),
        "the receipt itself"
    );
    let mut page = Page::open();
    let got = page.case(&format!("{NO_CENTRE}{PLAY_PAUSE_FRAME}"));
    assert_eq!(
        played(&got["log"], "play()"),
        played(&want["log"], "play()"),
        "{got:#}"
    );
    let t = got["t"].as_f64().unwrap();
    // 600 ms of play (Chrome 0.5551); room for a loaded runner.
    assert!((0.4..1.5).contains(&t), "paused at {t}");
    // The video at (8, 8) (the body's margin), 64x48: its centre, presented.
    let pixel = page.pixel(40, 32);
    assert_eq!(nearest(pixel), frame_at(t), "at {t}: pixel {pixel:?}");
    assert!(timeupdate_before_pause(&got["log"]), "{got:#}");
}

const PLAY_SEEK: &str = r#"
    const r = new Rig();
    await r.open();
    r.add(AV);
    await r.append(0, '/av/init.mp4');
    for (const s of ['seg1', 'seg2', 'seg3', 'seg4']) await r.append(0, `/av/${s}.m4s`);
    r.ms.endOfStream();
    await r.v.play();
    await sleep(300);
    r.mark('currentTime=3.5');
    r.v.currentTime = 3.5;
    const seeked = await r.until('seeked', 3000);
    const ended = await r.until('ended', 3000);
    await sleep(100);
    return { log: r.log, seeked, ended, t: +r.v.currentTime.toFixed(4) };
"#;

#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn a_seek_while_playing_plays_on_from_the_target() {
    let want = chrome("play_seek");
    let mut page = Page::open();
    let got = page.case(PLAY_SEEK);
    // Already playing at the mark: compared whole (the masking stops at no `playing`
    // before the seek's own, which Chrome and RustKit both fire).
    assert_eq!(
        played(&got["log"], "currentTime=3.5"),
        played(&want["log"], "currentTime=3.5"),
        "{got:#}"
    );
    for key in ["seeked", "ended", "t"] {
        assert_eq!(got[key], want[key], "{key}: {got:#}");
    }
}

const SEEK: &str = r#"
    const r = new Rig();
    await r.open();
    r.add(AV);
    await r.append(0, '/av/init.mp4');
    await r.append(0, '/av/seg1.m4s');
    await r.append(0, '/av/seg2.m4s');
    r.mark('currentTime=1.55');
    r.v.currentTime = 1.55;
    await r.until('seeked', 2000);
    await sleep(100);
    const pixel = r.centre();
    r.mark('currentTime=3.55 (duration Infinity)');
    r.v.currentTime = 3.55;
    await sleep(500);
    const clamped = { seeking: r.v.seeking, rs: r.v.readyState, t: +r.v.currentTime.toFixed(4) };
    await r.append(0, '/av/seg4.m4s');
    const seeked_on_seg4 = await r.until('seeked', 10000);
    await r.append(0, '/av/seg3.m4s');
    const seeked_on_seg3 = await r.until('seeked', 10000);
    await sleep(100);
    const after_seg3 = { seeking: r.v.seeking, t: +r.v.currentTime.toFixed(4), pixel: r.centre() };

    const q = new Rig();
    await q.open();
    q.add(AV);
    await q.append(0, '/av/init.mp4');
    await q.append(0, '/av/seg1.m4s');
    await q.append(0, '/av/seg2.m4s');
    q.ms.duration = 4;
    q.mark('duration=4; currentTime=3.55');
    q.v.currentTime = 3.55;
    await sleep(500);
    const unbuffered = { seeking: q.v.seeking, rs: q.v.readyState, t: +q.v.currentTime.toFixed(4) };
    await q.append(0, '/av/seg4.m4s');
    const seeked = await q.until('seeked', 10000);
    await sleep(100);
    return {
      log: r.log, pixel_at_155: pixel, clamped, seeked_on_seg4, seeked_on_seg3, after_seg3, final: r.state(),
      set_duration: { log: q.log, unbuffered, seeked, t: +q.v.currentTime.toFixed(4), pixel_at_355: q.centre(), final: q.state() },
    };
"#;

/// A paused seek: to buffered data at once, to unbuffered data once it is appended (with
/// an infinite duration clamped to the highest buffered end, so only the segment there
/// completes it).
#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn a_seek_completes_once_its_target_is_buffered() {
    let want = chrome("seek");
    let mut page = Page::open();
    let got = page.case_within(&format!("{NO_CENTRE}{SEEK}"), 30);
    for key in ["clamped", "seeked_on_seg4", "seeked_on_seg3"] {
        assert_eq!(got[key], want[key], "{key}: {got:#}");
    }
    assert_eq!(got["after_seg3"]["seeking"], want["after_seg3"]["seeking"]);
    assert_eq!(got["after_seg3"]["t"], want["after_seg3"]["t"]);
    // What the two videos show at the end, side by side (64x48 each, inline from the
    // body's (8, 8)): r after seg3, q at 3.55 (the 1.55 frame is
    // media_mse_frame_tests').
    for ((x, y), theirs) in [
        ((40, 32), &want["after_seg3"]["pixel"]),
        ((104, 32), &want["set_duration"]["pixel_at_355"]),
    ] {
        let ours = page.pixel(x, y);
        assert_eq!(
            nearest(ours),
            nearest(rgb(theirs)),
            "({x},{y}) {ours:?}: {got:#}"
        );
    }
    let (ours, theirs) = (&got["set_duration"], &want["set_duration"]);
    for key in ["unbuffered", "seeked", "t"] {
        assert_eq!(ours[key], theirs[key], "set_duration {key}: {got:#}");
    }
}
