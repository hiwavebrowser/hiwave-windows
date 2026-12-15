//! MSE audio (MEDIA-AVF M2): an attached MediaSource's AAC plays out through
//! `rustkit_media::audio_sync::AacOutput` (AVSampleBufferAudioRenderer under a render
//! synchronizer) in step with the element's position: started at the position on play,
//! stopped on pause, flushed and restarted at the target after a seek. Only with a media
//! host (the app): a headless capture or test with none plays no sound.
//!
//! RustKit only: Chrome's audio output is not observable from the page, so the check is
//! that the output's clock follows `currentTime` (both on real time here: the page is
//! pumped with `pump_live_real`). The element is muted (the recorder's video is), so the
//! run is silent. Run by the headless engine suite (`cargo test -p rustkit-engine --lib
//! --features headless media_mse_audio_tests`).

use crate::media_mse_attach_tests::Page;
use rustkit_media::host::{Command, MediaBackend, PlayerId, Snapshot};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How far the output's clock and `currentTime` may be apart: the position waits for
/// the output to start (it takes about 0.15 s, more under load), as a pipeline clocked
/// by its audio does, so they differ only by a tick and the reads.
pub(crate) const IN_STEP: f64 = 0.06;

/// A host that runs nothing: the engine has one (as in the app), no `<video src>` here.
struct NoPlayers;

impl MediaBackend for NoPlayers {
    fn send(&self, _: Command) {}
    fn drain(&self, _: PlayerId) -> Vec<Snapshot> {
        Vec::new()
    }
}

thread_local! {
    /// The engine this thread last pumped (its address), when, and the fraction of a
    /// millisecond its page's clock is owed. Another engine starts afresh.
    static PUMPED: std::cell::Cell<Option<(usize, Instant, f64)>> = const { std::cell::Cell::new(None) };
}

/// Pump on real time for `ms`. The page's clock (the timers' clock, which an MSE
/// element's position runs on) is given all the real time since the last pump, as the
/// app's content loop gives it: the time the test spent between two `run`s (reading the
/// page) and the sub-millisecond remainders are not dropped. Dropping them put the
/// position behind the audio output's real-time clock by up to 0.17 s under load.
pub(crate) fn run(page: &mut Page, ms: u64) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(ms) {
        let now = Instant::now();
        let engine = &page.engine as *const _ as usize;
        let owed = PUMPED.with(|p| match p.get() {
            Some((pumped, at, carry)) if pumped == engine => {
                (now - at).as_secs_f64() * 1000.0 + carry
            }
            _ => 1.0,
        });
        let elapsed = owed.floor();
        PUMPED.with(|p| p.set(Some((engine, now, owed - elapsed))));
        page.rt
            .block_on(page.engine.pump_live_real(page.view, elapsed as u64));
        std::thread::sleep(Duration::from_millis(8));
    }
}

/// Pump on real time until `expr` reads "true", for up to 10 s.
fn until(page: &mut Page, expr: &str) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        run(page, 20);
        if page.read(expr) == "true" {
            return;
        }
    }
    panic!("never: {expr}");
}

fn position(page: &mut Page) -> f64 {
    page.read("__rig.v.currentTime").parse().unwrap()
}

/// The audio output's clock and whether it renders.
fn audio(page: &Page) -> Option<(f64, bool)> {
    page.engine.views[&page.view].media.mse_audio()
}

/// The output's clock and the position, read in the same turn (the last feed): what is
/// heard against what is shown. The clock read after the turn has run on by the time
/// since, times the rate (R1 6298912453: 0.086 s at 2x, 43 ms after a turn at load 15).
fn in_turn() -> (f64, f64) {
    crate::media::MSE_AUDIO_TURN.with(|s| s.get()).expect("a turn fed a running output")
}

#[test]
fn the_audio_clock_follows_play_pause_and_seek() {
    // Thread-locals: fresh on a test's own thread, not under `--test-threads=1`.
    crate::media::FROZEN_AUDIO_CLOCK.with(|f| f.set(false));
    crate::media::AUDIO_START_ENDS.with(|e| e.set((0, 0)));
    let mut page = Page::open_with(Some(Arc::new(NoPlayers)));
    page.engine
        .execute_script(
            page.view,
            "window.__ready = false; (async () => { const r = new Rig(); window.__rig = r; \
             await r.open(); r.add('video/mp4; codecs=\"avc1.42E01E, mp4a.40.2\"'); \
             for (const s of ['init.mp4', 'seg1.m4s', 'seg2.m4s', 'seg3.m4s', 'seg4.m4s']) \
             await r.append(0, '/av/' + s); r.ms.endOfStream(); window.__ready = true; })(); 0",
        )
        .expect("case");
    until(&mut page, "window.__ready");

    page.engine
        .execute_script(page.view, "__rig.v.play(); 0")
        .expect("play");
    // The position waits for the output to start (up to 0.5 s, `MSE_AUDIO_START_WAIT`;
    // 0.44 s seen at load 34), then moves at 1x. The wait begins when the element can
    // play, up to 0.7 s after `play()` under load: counted from its end, not from `play()`.
    until_start_ended(&mut page, 0);
    run(&mut page, 500);
    let t = position(&mut page);
    let (_, rendering) = audio(&page).expect("an audio output while playing");
    assert!(rendering, "the renderer renders");
    assert!(t > 0.45, "played to {t}");
    // Load-independent: the wait ended because the output's clock moved, not because the
    // cap ran out (after which the output would be re-anchored, its sound jumping).
    assert_eq!(
        crate::media::AUDIO_START_ENDS.with(|e| e.get()),
        (1, 0),
        "(heard, capped) start waits"
    );
    let (a, t) = in_turn();
    assert!((a - t).abs() < IN_STEP, "audio {a} vs position {t} (in the same turn)");

    page.engine
        .execute_script(page.view, "__rig.v.pause(); 0")
        .expect("pause");
    run(&mut page, 100);
    let (paused_at, _) = audio(&page).expect("audio");
    run(&mut page, 400);
    let (later, _) = audio(&page).expect("audio");
    assert!(
        (later - paused_at).abs() < 0.02,
        "audio ran on paused: {paused_at} -> {later}"
    );

    page.engine
        .execute_script(page.view, "__rig.v.currentTime = 3; 0")
        .expect("seek");
    until(&mut page, "!__rig.v.seeking");
    page.engine
        .execute_script(page.view, "__rig.v.play(); 0")
        .expect("play");
    until_start_ended(&mut page, 1);
    run(&mut page, 400);
    let t = position(&mut page);
    assert!(t > 3.2, "played on from 3 to {t}");
    let (a, t) = in_turn();
    assert!(
        (a - t).abs() < IN_STEP,
        "after the seek: audio {a} vs position {t} (in the same turn)"
    );
}

/// #1795 R2: an output whose clock never moves (no device, no data, a synchronizer that
/// holds its rate) is waited for once, at most `MSE_AUDIO_START_WAIT` (0.5 s), and then
/// the position moves on the page's clock at the element's rate. The drift check that
/// re-anchors the output must not start the wait again (it did: the video moved 0.25 s
/// in every 0.75 s, a third of its speed).
#[test]
fn a_stuck_audio_clock_does_not_slow_the_picture() {
    crate::media::FROZEN_AUDIO_CLOCK.with(|f| f.set(true));
    crate::media::AUDIO_START_ENDS.with(|e| e.set((0, 0)));
    let mut page = Page::open_with(Some(Arc::new(NoPlayers)));
    page.engine
        .execute_script(
            page.view,
            "window.__ready = false; (async () => { const r = new Rig(); window.__rig = r; \
             await r.open(); r.add('video/mp4; codecs=\"avc1.42E01E, mp4a.40.2\"'); \
             for (const s of ['init.mp4', 'seg1.m4s', 'seg2.m4s', 'seg3.m4s', 'seg4.m4s']) \
             await r.append(0, '/av/' + s); r.ms.endOfStream(); window.__ready = true; })(); 0",
        )
        .expect("case");
    until(&mut page, "window.__ready");
    page.engine
        .execute_script(page.view, "__rig.v.play(); 0")
        .expect("play");
    // Past the one wait. It begins when the element can play, up to 0.7 s after `play()`
    // under load: a fixed 0.7 s left it inside the measured window (moved 1.017 s in
    // 1.509 s, the 0.5 s wait short).
    until_start_ended(&mut page, 0);
    assert_eq!(crate::media::AUDIO_START_ENDS.with(|e| e.get()), (0, 1), "the start wait ran out");
    let (from, at) = (position(&mut page), Instant::now());
    run(&mut page, 1500);
    let moved = position(&mut page) - from;
    let real = at.elapsed().as_secs_f64();
    let (clock, _) = audio(&page).expect("an audio output");
    assert!(clock < 0.01, "the output's clock stayed put: {clock}");
    assert!(
        moved > 0.85 * real,
        "the picture moved {moved:.3} s in {real:.3} s of play"
    );
}

/// R2 on #1832: a rate change while playing (a speed control) restarts the sound at the
/// new rate at once. The output kept its old rate until the 0.25 s drift check
/// re-anchored it, so for the first half second at 2x the sound fell 0.05 s behind the
/// picture every 0.1 s.
#[test]
fn a_rate_change_while_playing_moves_the_sound_with_the_picture() {
    crate::media::FROZEN_AUDIO_CLOCK.with(|f| f.set(false));
    crate::media::AUDIO_START_ENDS.with(|e| e.set((0, 0)));
    let mut page = Page::open_with(Some(Arc::new(NoPlayers)));
    play(&mut page);
    // Past the start wait (it begins when the element can play: not a fixed time), in step.
    until_start_ended(&mut page, 0);
    run(&mut page, 200);
    page.engine
        .execute_script(page.view, "__rig.v.playbackRate = 2; 0")
        .expect("rate");
    for step in 1..=5 {
        run(&mut page, 100);
        let (a, t) = in_turn();
        assert!(
            (a - t).abs() < IN_STEP,
            "{} ms into rate 2: audio {a} vs position {t} (in the same turn)",
            step * 100
        );
    }
    // Past the wait for the sound at the new rate (as at a start), the position moves at 2x.
    let (t1, at) = (position(&mut page), Instant::now());
    run(&mut page, 500);
    let moved = position(&mut page) - t1;
    let real = at.elapsed().as_secs_f64();
    assert!(moved > 1.7 * real, "at rate 2 the position moved {moved:.3} s in {real:.3} s");
}

/// Open the five-segment audio-and-video case and play it.
fn play(page: &mut Page) {
    page.engine
        .execute_script(
            page.view,
            "window.__ready = false; (async () => { const r = new Rig(); window.__rig = r; \
             await r.open(); r.add('video/mp4; codecs=\"avc1.42E01E, mp4a.40.2\"'); \
             for (const s of ['init.mp4', 'seg1.m4s', 'seg2.m4s', 'seg3.m4s', 'seg4.m4s']) \
             await r.append(0, '/av/' + s); r.ms.endOfStream(); window.__ready = true; })(); 0",
        )
        .expect("case");
    until(page, "window.__ready");
    page.engine
        .execute_script(page.view, "__rig.v.play(); 0")
        .expect("play");
}

/// Pump until more than `before` start waits ended (heard or capped), for up to 5 s. A
/// wait begins when the element can play, which under load is up to 0.7 s after
/// `play()`: a fixed pump from `play()` can end inside the 0.5 s wait.
fn until_start_ended(page: &mut Page, before: u32) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        run(page, 20);
        let (heard, capped) = crate::media::AUDIO_START_ENDS.with(|e| e.get());
        if heard + capped > before {
            return;
        }
    }
    panic!("the start wait never ended");
}

/// Step through a speed menu: `rates` set 100 ms apart. Returns how far the position
/// moved and the real time it took, from just before the first step to `tail_ms` after
/// the last.
fn step_rates(page: &mut Page, rates: &[f64], tail_ms: u64) -> (f64, f64) {
    let (from, at) = (position(page), Instant::now());
    for r in rates {
        page.engine
            .execute_script(page.view, &format!("__rig.v.playbackRate = {r}; 0"))
            .expect("rate");
        run(page, 100);
    }
    run(page, tail_ms);
    (position(page) - from, at.elapsed().as_secs_f64())
}

/// R2 6296962305 on #1832: an output that does not run at a rate (no device, a speed it
/// does not play at) held the picture for the full start wait (0.5 s) at every rate
/// change, so stepping through a speed menu froze it at each step. Once a wait ran out
/// unheard, a rate change does not wait for that output again until it is heard.
#[test]
fn a_rate_the_output_does_not_play_does_not_hold_the_picture_at_each_step() {
    crate::media::FROZEN_AUDIO_CLOCK.with(|f| f.set(true));
    crate::media::AUDIO_START_ENDS.with(|e| e.set((0, 0)));
    let mut page = Page::open_with(Some(Arc::new(NoPlayers)));
    play(&mut page);
    until_start_ended(&mut page, 0);
    assert_eq!(crate::media::AUDIO_START_ENDS.with(|e| e.get()), (0, 1), "the start wait ran out");
    let (moved, real) = step_rates(&mut page, &[1.25, 1.5, 1.75, 2.0], 200);
    assert!(
        moved > 1.0 * real,
        "stepping 1.25x to 2x the picture moved {moved:.3} s in {real:.3} s"
    );
    assert_eq!(
        crate::media::AUDIO_START_ENDS.with(|e| e.get()),
        (0, 1),
        "no rate change waited for the stuck output"
    );
}

/// R2 6296962305 on #1832: rate changes during a wait (a speed menu stepped through as
/// the sound starts) each restarted it, so the picture held for the whole run of
/// changes and a full wait after the last. The first wait's clock covers the run: the
/// picture holds at most `MSE_AUDIO_START_WAIT` (0.5 s) from the play for all of them.
/// On a stuck output, as a working one is heard within a tick of a change.
#[test]
fn back_to_back_rate_changes_hold_the_picture_once() {
    crate::media::FROZEN_AUDIO_CLOCK.with(|f| f.set(true));
    crate::media::AUDIO_START_ENDS.with(|e| e.set((0, 0)));
    let mut page = Page::open_with(Some(Arc::new(NoPlayers)));
    play(&mut page);
    // Ten changes 100 ms apart from the play on, 1.1x to 2x, and 0.3 s after: about
    // 1.3 s of real time, the first 0.5 s of it (or less) held.
    let rates: Vec<f64> = (1..=10).map(|k| 1.0 + 0.1 * k as f64).collect();
    let (moved, real) = step_rates(&mut page, &rates, 300);
    assert!(
        moved > 1.1 * (real - 0.5) - IN_STEP,
        "ten rate changes: the picture moved {moved:.3} s in {real:.3} s"
    );
    assert_eq!(
        crate::media::AUDIO_START_ENDS.with(|e| e.get()),
        (0, 1),
        "one wait for the whole run"
    );
}
