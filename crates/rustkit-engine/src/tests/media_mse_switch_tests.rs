//! MSE quality switches through the engine (#1795 R1 findings 1 and 2): a SourceBuffer
//! takes a second init segment with another decoder configuration while frames coded
//! with the first are still ahead of the position.
//!
//! - Video (v64 then v128, `fixtures/media/mse`): each frame is decoded with the
//!   configuration it was coded with, through `with_mse_video` and the element's
//!   decoder, so the frame at a time before the switch paints its own colour (frame n is
//!   colour n % 10, as `tools/media_fixtures/make_mse_fixtures.swift` drew it) and no
//!   decode error fires. Expected colours are the fixture's, not a Chrome receipt.
//! - Audio (a: 44.1 kHz mono, then a22s: 22.05 kHz stereo): while the feed waits for
//!   the position to reach the switch, the old output still follows pause, play and the
//!   volume, and the new output takes over at the switch.
//!
//! Run by the headless engine suite (`cargo test -p rustkit-engine --lib --features
//! headless media_mse_switch_tests`).

use crate::media_mse_attach_tests::Page;
use crate::media_mse_audio_tests::{run, IN_STEP};
use rustkit_media::host::{Command, MediaBackend, PlayerId, Snapshot};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The fixture's frame colours (make_mse_fixtures.swift COLOURS).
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

/// H.264 at 4:2:0 moves a solid colour by a few levels.
const TOLERANCE: i32 = 12;

fn near(got: [u8; 3], want: [u8; 3]) -> bool {
    (0..3).all(|i| (i32::from(got[i]) - i32::from(want[i])).abs() <= TOLERANCE)
}

/// The colour painted at the video's centre after a seek to `t`, with the element's error.
fn painted_at(page: &mut Page, t: f64) -> ([u8; 3], String) {
    let out = page.case(&format!(
        "const r = window.__r; const seeked = r.until('seeked', 3000); r.v.currentTime = {t}; \
         await seeked; await new Promise((ok) => requestAnimationFrame(() => requestAnimationFrame(ok))); \
         return {{ err: r.v.error && r.v.error.code, w: r.v.videoWidth }};"
    ));
    for _ in 0..4 {
        page.rt.block_on(page.engine.pump_live(page.view, 16));
    }
    // The 128x96 box at the body's (8, 8); either rendition fills it.
    (page.pixel(72, 56), out.to_string())
}

#[test]
fn video_frames_on_both_sides_of_a_quality_switch_paint_their_own_colours() {
    let mut page = Page::open();
    let out = page.case(
        "const r = new Rig(); window.__r = r; r.v.style.cssText = 'display:block;width:128px;height:96px'; await r.open(); \
         r.add('video/mp4; codecs=\"avc1.42E01E\"'); \
         for (const s of ['init.mp4', 'seg1.m4s', 'seg2.m4s']) await r.append(0, '/v64/' + s); \
         for (const s of ['init.mp4', 'seg3.m4s', 'seg4.m4s']) await r.append(0, '/v128/' + s); \
         return { buffered: r.state() };",
    );
    assert!(!out.to_string().contains("failed"), "{out}");
    let mut failures = Vec::new();
    // Frames 12 and 3 (v64, before the switch), 33 and 27 (v128, after it).
    for (t, frame) in [(1.25, 12), (0.35, 3), (3.35, 33), (2.75, 27)] {
        let (got, state) = painted_at(&mut page, t);
        let want = COLOURS[frame % 10];
        if !near(got, want) || state.contains("\"err\":3") {
            failures.push(format!(
                "{t} s (frame {frame}): painted {got:?}, drawn {want:?}; {state}"
            ));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// A host that runs nothing: the engine has one (as in the app), no `<video src>` here.
struct NoPlayers;

impl MediaBackend for NoPlayers {
    fn send(&self, _: Command) {}
    fn drain(&self, _: PlayerId) -> Vec<Snapshot> {
        Vec::new()
    }
}

fn position(page: &mut Page) -> f64 {
    page.read("__r.v.currentTime").parse().unwrap()
}

/// The audio output's clock and whether it renders.
fn audio(page: &Page) -> Option<(f64, bool)> {
    page.engine.views[&page.view].media.mse_audio()
}

/// The output's (sample rate, channels), from its AudioSpecificConfig (ISO 14496-3
/// 1.6.2.1: 5 bits object type, 4 bits frequency index, 4 bits channel configuration).
fn heard(page: &Page) -> (u32, u16) {
    let asc = page.engine.views[&page.view]
        .media
        .mse_audio_config()
        .expect("an audio output");
    let bits = u16::from_be_bytes([asc[0], asc[1]]);
    let rate = [
        96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000,
    ][usize::from((bits >> 7) & 0xf)];
    (rate, (bits >> 3) & 0xf)
}

/// a (44.1 kHz mono) for [0, 2) s, then a22s (22.05 kHz stereo) for [2, 4) s. From the
/// first play the feed is 2 s ahead, so it reaches the switch at once and waits there:
/// a pause and a play in that time must still stop and start the old output, and once
/// the position passes 2 s the new output plays in step.
#[test]
fn the_audio_output_follows_pause_and_play_while_a_switch_waits_ahead() {
    let mut page = Page::open_with(Some(Arc::new(NoPlayers)));
    page.engine
        .execute_script(
            page.view,
            "window.__ready = false; (async () => { const r = new Rig(); window.__r = r; \
             await r.open(); r.add('audio/mp4; codecs=\"mp4a.40.2\"'); r.v.muted = true; \
             for (const s of ['init.mp4', 'seg1.m4s', 'seg2.m4s']) await r.append(0, '/a/' + s); \
             for (const s of ['init.mp4', 'seg3.m4s', 'seg4.m4s']) await r.append(0, '/a22s/' + s); \
             r.ms.endOfStream(); window.__ready = true; })(); 0",
        )
        .expect("case");
    let start = Instant::now();
    while page.read("window.__ready") != "true" {
        assert!(start.elapsed() < Duration::from_secs(10), "never ready");
        run(&mut page, 20);
    }
    page.engine
        .execute_script(page.view, "__r.v.play(); 0")
        .expect("play");
    run(&mut page, 400);
    assert_eq!(heard(&page), (44100, 1), "a plays first");
    page.engine
        .execute_script(page.view, "__r.v.pause(); 0")
        .expect("pause");
    run(&mut page, 200);
    let (paused_at, _) = audio(&page).expect("an audio output");
    run(&mut page, 200);
    let (later, _) = audio(&page).expect("audio");
    assert!(
        (later - paused_at).abs() < 0.02,
        "audio ran on paused: {paused_at} -> {later}"
    );
    page.engine
        .execute_script(page.view, "__r.v.play(); 0")
        .expect("play again");
    run(&mut page, 500);
    let t = position(&mut page);
    let (a, rendering) = audio(&page).expect("audio");
    assert!(t < 1.9, "still before the switch: {t}");
    assert_eq!(
        heard(&page),
        (44100, 1),
        "the old output still plays at {t}"
    );
    assert!(rendering, "the old output renders again after play, at {t}");
    assert!(
        (a - t).abs() < IN_STEP,
        "after play: audio {a} vs position {t}"
    );
    // Past the switch: the new output, in step.
    let start = Instant::now();
    while position(&mut page) < 2.5 {
        assert!(
            start.elapsed() < Duration::from_secs(6),
            "never reached 2.5 s"
        );
        run(&mut page, 50);
    }
    let t = position(&mut page);
    let (a, rendering) = audio(&page).expect("audio");
    assert!(rendering, "the new output renders at {t}");
    assert_eq!(heard(&page), (22050, 2), "the new output plays at {t}");
    assert!(
        (a - t).abs() < IN_STEP,
        "after the switch: audio {a} vs position {t}"
    );
}
