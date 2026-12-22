//! Media elements' resource loading (MEDIA-AVF Milestone 1 step 2,
//! `docs/design/MEDIA_AVF.md` §3.2-3.5): HTML §4.8.11.5's load algorithm, up to the
//! metadata; step 3 adds the players on the main-thread host and their frames; step 4
//! plays them (below).
//!
//! Each `<video>` / `<audio>` of a view's document is tracked by raw NodeId in its
//! [`MediaElements`] (the engine side of `docs/design/MEDIA_AVF.md` §3.2: the main-thread
//! `MediaHost` that will own players comes in step 3). The live loop syncs them with the
//! document after each layout and after `load()` calls, and an element whose resource changed (its `src`, its first
//! acceptable `<source>`, or a `load()`) runs the algorithm again:
//!
//! 1. `loadstart`. With `preload=none` the element then idles (`suspend`) and fetches
//!    nothing.
//! 2. An AVFoundation probe (`rustkit_media::avf::Probe`) starts reading the resource.
//!    What it reads and is not held becomes a *want*, fetched through rustkit-net (so
//!    through the shield) with `Range`, at most [`CHUNK`] per request, as AVFoundation
//!    reads: loading metadata fetches the header and the `moov` atom (wherever it
//!    sits), not the resource. Sequential read-ahead stops at [`METADATA_BUDGET`] held;
//!    a seek is still fetched. A server that ignores `Range` answers 200 with the whole
//!    body, refused past [`WHOLE_CAP`]; an element never holds more than [`WHOLE_CAP`]
//!    (`MEDIA_ERR_NETWORK`). A failed, blocked or 404 fetch is
//!    `MEDIA_ERR_SRC_NOT_SUPPORTED` (Chrome 148 reports 4 for a 404).
//! 3. `progress` and `suspend` when the first bytes come.
//! 4. Metadata: `durationchange`, `resize` (video), `loadedmetadata` at
//!    HAVE_METADATA. When every byte is in hand (a small resource), `loadeddata`,
//!    `canplay`, `canplaythrough` at HAVE_ENOUGH_DATA follow. The probe and its bytes
//!    are then let go: nothing plays in step 2.
//!
//! Removing an element, or giving it another resource, drops its fetches (the requests
//! are cancelled) and its bytes.
//!
//! Step 3 (§3.2, §3.3): when the engine has a [`MediaBackend`] (the main-thread
//! `MediaHost`, always compiled on macOS), an element whose metadata is in gets a player
//! there: `Create`, then `Load` over a feed of the same bytes, which the element keeps
//! fetching by range as the player reads. The host answers with snapshots, drained at
//! each live turn ([`MediaElements::tick_host`]): a failed item is
//! `MEDIA_ERR_DECODE`, a new presentation size a `resize`. A video's frames are pulled
//! from its player's output here, on the engine's thread, and posted under its box's key
//! (`rustkit-video:<node>@<player>`) for the presenter to upload: a new frame changes
//! no box, so it is a present-only frame (no build, no layout). Without a backend
//! (the default until step 6) nothing changes from step 2.
//!
//! Step 4 (§3.5): script's `play()`, `pause()`, `currentTime` writes, `volume`,
//! `muted` and `playbackRate` reach [`MediaElements::apply_calls`] at the next turn,
//! before the document sync (so a `play()` made before the load fires `play` before
//! `loadstart`, as in Chrome 148). The element keeps HTML §4.8.11's playback state
//! (paused, seeking, ended, the official position) and fires the events in Chrome 148's
//! order (docs/diagnostics/2026-12-07/media_play_cft148.json); its player gets `Play`,
//! `Pause`, zero-tolerance `Seek`, `Rate` and `Volume`. While playing, the position is
//! the player's (each snapshot), `timeupdate` fires every 250 ms of media time, the end
//! is `timeupdate` / `pause` / `ended` (or, with `loop`, a seek to 0 and playing on),
//! and the state is pushed to the getters each turn it moves. A playing element's bytes
//! are a window of what its player read last ([`PLAY_HOLD`]), so a long resource plays.
//! The autoplay policy is desktop Chrome's: muted, or after a user activation.
//!
//! The state each event carries is the element's as of that event (pushed with it to
//! the getters in dom.rs). The order is Chrome 148's
//! (`docs/diagnostics/2026-11-18/media_load_cft148.json`).

use rustkit_bindings::MediaCall;
use rustkit_dom::{Document, Node, NodeType};
use rustkit_media::fmp4::Codec;
use rustkit_media::host::{Command, ItemStatus, MediaBackend, PlayerId, RgbaFrame, VideoFrames};
use rustkit_media::mse::CodedFrame;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

/// The display-list key of a video's box once its size is known: its frames paint under
/// it (step 3), as `rustkit-video:<node>@<player>`.
pub(crate) const VIDEO_KEY_PREFIX: &str = "rustkit-video:";

/// `node`'s video key for its run `player`.
pub(crate) fn video_key(node: usize, player: PlayerId) -> String {
    format!("{VIDEO_KEY_PREFIX}{node}@{player}")
}

/// A new video key for `node`'s attached MediaSource: its frames paint under it. Unique
/// in the process (the frames are posted to one table for every view), as a player's.
fn mse_video_key(node: usize) -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{VIDEO_KEY_PREFIX}{node}@mse{n}")
}

pub(crate) fn is_video_key(key: &str) -> bool {
    key.starts_with(VIDEO_KEY_PREFIX)
}

/// The newest frame of each video, by key, posted by the page side and uploaded by the
/// presenter (which runs on the window thread in the app): `fresh` until uploaded.
static FRAMES: std::sync::LazyLock<Mutex<HashMap<String, (Arc<RgbaFrame>, bool)>>> =
    std::sync::LazyLock::new(Default::default);

fn post_frame(key: &str, frame: RgbaFrame) {
    if let Ok(mut frames) = FRAMES.lock() {
        frames.insert(key.to_string(), (Arc::new(frame), true));
    }
}

fn forget_frame(key: &str) {
    if let Ok(mut frames) = FRAMES.lock() {
        frames.remove(key);
    }
}

/// The keys the frame store holds (tests).
#[cfg(all(test, feature = "headless"))]
pub(crate) fn held_frame_keys() -> Vec<String> {
    FRAMES.lock().map(|f| f.keys().cloned().collect()).unwrap_or_default()
}

/// Presenter: the frame to upload under `key`: the newest when it is fresh, or when the
/// presenter holds no texture for it (`has_texture` false). Taking it makes it stale.
pub(crate) fn frame_to_upload(key: &str, has_texture: bool) -> Option<Arc<RgbaFrame>> {
    let mut frames = FRAMES.lock().ok()?;
    let (frame, fresh) = frames.get_mut(key)?;
    if !*fresh && has_texture {
        return None;
    }
    *fresh = false;
    Some(frame.clone())
}

/// An attached MediaSource's video decoder, kept across frames: a run from the same
/// sync frame decodes only its new frames, and a new run reuses the session while the
/// stream's configuration stays the same.
#[cfg(target_os = "macos")]
struct MseDecoder {
    config: Vec<u8>,
    vt: rustkit_media::vt::VideoDecoder,
    /// The decode time of the sync frame the frames fed so far start at.
    sync_dts: f64,
    /// How many frames of that run were fed.
    fed: usize,
    /// Pictures out and not shown yet (presentation time, picture): with frames
    /// reordered, a picture comes out before the frames shown ahead of it.
    pictures: Vec<(f64, RgbaFrame)>,
}

#[cfg(not(target_os = "macos"))]
struct MseDecoder;

/// An attached MediaSource's sound: its AAC through an `AVSampleBufferAudioRenderer`
/// under a render synchronizer (`rustkit_media::audio_sync`), fed ahead of the position.
#[cfg(target_os = "macos")]
struct MseAudio {
    out: rustkit_media::audio_sync::AacOutput,
    /// The AudioSpecificConfig it was made for.
    asc: Vec<u8>,
    /// Frames are queued up to here (the end of the last one queued).
    fed_to: f64,
    /// The position at the last tick: a seek back is a flush.
    last_t: f64,
    /// The element's seek count when it was last fed: any seek since is a flush.
    seeks: u64,
    /// The synchronizer's rate is not 0.
    running: bool,
    /// The (muted, volume) last given to the renderer.
    output: Option<(bool, f32)>,
    /// The rate the output was last started at: a change restarts it at once (R2 on #1832).
    rate: f32,
    /// Started at this position (`set_rate_at`), and when: the synchronizer's clock does
    /// not move until the audio output runs (about 0.15 s, more under load), and the
    /// element's position waits for it ([`MseAudio::start`]).
    starting: Option<(f64, std::time::Instant)>,
    /// The last wait ran out unheard (no device, a rate the output does not run at): a
    /// rate change does not wait for this output until its clock is seen moving again,
    /// so stepping through a speed menu does not hold the picture at each step
    /// (R2 6296962305 on #1832).
    unheard: bool,
    /// The position the output was last anchored at (`set_rate_at`): its clock past it
    /// means the output plays.
    anchored: f64,
}

#[cfg(all(test, feature = "headless"))]
thread_local! {
    /// Tests: the MSE audio outputs' clocks never move (the feed does not start them), as
    /// an output with no device or no data does.
    pub(crate) static FROZEN_AUDIO_CLOCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Tests: how the start waits ended, as (heard: the output's clock moved, capped:
    /// `MSE_AUDIO_START_WAIT` ran out).
    pub(crate) static AUDIO_START_ENDS: std::cell::Cell<(u32, u32)> = const { std::cell::Cell::new((0, 0)) };
    /// Tests: the MSE audio output's clock and the element's position, read in the same
    /// turn (the last feed of a running output). A test that reads the position after a
    /// turn and the clock later sees the clock run on by the time between, times the rate.
    pub(crate) static MSE_AUDIO_TURN: std::cell::Cell<Option<(f64, f64)>> = const { std::cell::Cell::new(None) };
}

/// What an element's audio output says about its position this tick.
enum AudioStart {
    /// Not starting: the position moves on the page's clock.
    Free,
    /// Started, not heard yet: the position holds.
    Waiting,
    /// Heard from this position on: the position takes it.
    Heard(f64),
}

/// How long the position waits for an output that does not start (no device, a rate
/// the output does not run at) before it moves on its own.
#[cfg(target_os = "macos")]
const MSE_AUDIO_START_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

#[cfg(target_os = "macos")]
impl MseAudio {
    /// Whether the output started since [`MseAudio::starting`] was set.
    fn start(&mut self) -> AudioStart {
        let Some((anchor, since)) = self.starting else {
            return AudioStart::Free;
        };
        let now = self.out.time();
        if now.is_finite() && now > anchor + 1e-3 {
            self.starting = None;
            #[cfg(all(test, feature = "headless"))]
            AUDIO_START_ENDS.with(|e| e.set((e.get().0 + 1, e.get().1)));
            return AudioStart::Heard(now);
        }
        if since.elapsed() >= MSE_AUDIO_START_WAIT {
            self.starting = None;
            self.unheard = true;
            #[cfg(all(test, feature = "headless"))]
            AUDIO_START_ENDS.with(|e| e.set((e.get().0, e.get().1 + 1)));
            return AudioStart::Free;
        }
        AudioStart::Waiting
    }
}

#[cfg(target_os = "macos")]
impl Drop for MseAudio {
    fn drop(&mut self) {
        // No sound after the element lets go of its MediaSource.
        self.out.set_rate(0.0);
    }
}

#[cfg(not(target_os = "macos"))]
struct MseAudio;

#[cfg(not(target_os = "macos"))]
impl MseAudio {
    fn start(&mut self) -> AudioStart {
        AudioStart::Free
    }
}

/// How far ahead of the position audio is queued, in seconds.
#[cfg(target_os = "macos")]
const MSE_AUDIO_AHEAD: f64 = 2.0;

/// How many decoded pictures a [`MseDecoder`] keeps ahead of the one shown.
#[cfg(target_os = "macos")]
const MSE_PICTURES_KEPT: usize = 16;

/// The stream does not decode: `MEDIA_ERR_DECODE`.
#[derive(Debug)]
struct Undecodable;

/// The picture `run` (from a sync frame through the shown frame, in decode order)
/// shows at `pts`, decoded with `decoder` (made, or remade for a new configuration).
/// `Ok(None)`: nothing to show (no run, no picture at `pts`); `Err`: the configuration
/// or a frame does not decode.
#[cfg(target_os = "macos")]
fn decode_shown(
    decoder: &mut Option<MseDecoder>,
    codec: &Codec,
    run: &[&CodedFrame],
    pts: f64,
) -> Result<Option<RgbaFrame>, Undecodable> {
    let Codec::Avc(avcc) = codec else {
        return Ok(None);
    };
    let Some(sync_dts) = run.first().map(|f| f.dts) else {
        return Ok(None);
    };
    if decoder.as_ref().is_none_or(|d| d.config != *avcc) {
        *decoder = None;
        let vt = rustkit_media::vt::VideoDecoder::h264(avcc).map_err(|_| Undecodable)?;
        *decoder = Some(MseDecoder {
            config: avcc.clone(),
            vt,
            sync_dts,
            fed: 0,
            pictures: Vec::new(),
        });
    }
    let Some(d) = decoder.as_mut() else {
        return Ok(None);
    };
    if d.sync_dts != sync_dts {
        d.sync_dts = sync_dts;
        d.fed = 0;
        d.pictures.clear();
    }
    let near = |t: f64| (t - pts).abs() < 1e-3;
    // Fed already (a seek back within the run): from its sync frame again.
    if d.fed >= run.len() && !d.pictures.iter().any(|(t, _)| near(*t)) {
        d.fed = 0;
        d.pictures.clear();
    }
    for frame in &run[d.fed.min(run.len())..] {
        let out = d.vt.decode(frame);
        d.fed += 1;
        match out {
            Ok(pictures) => d.pictures.extend(pictures),
            Err(_) => {
                *decoder = None;
                return Err(Undecodable);
            }
        }
    }
    let Some(at) = d
        .pictures
        .iter()
        .position(|(t, _)| near(*t))
        .or_else(|| (!d.pictures.is_empty()).then(|| d.pictures.len() - 1))
    else {
        return Ok(None);
    };
    let picture = d.pictures[at].1.clone();
    // What is behind the shown frame is not shown again going forward.
    d.pictures.retain(|(t, _)| *t > pts + 1e-3);
    if d.pictures.len() > MSE_PICTURES_KEPT {
        d.pictures.drain(..d.pictures.len() - MSE_PICTURES_KEPT);
    }
    Ok(Some(picture))
}

#[cfg(not(target_os = "macos"))]
fn decode_shown(
    _: &mut Option<MseDecoder>,
    _: &Codec,
    _: &[&CodedFrame],
    _: f64,
) -> Result<Option<RgbaFrame>, Undecodable> {
    Ok(None)
}

/// `MEDIA_ERR_DECODE`.
const DECODE: u16 = 3;

/// `timeupdate` while playing: every 250 ms of media time (HTML: 15 to 250 ms; Chrome
/// 148 fires about every 250 ms, docs/diagnostics/2026-12-07/media_play_cft148.json).
const TIMEUPDATE_EVERY: f64 = 0.25;
/// How many departed elements' [`Departed`] records are kept.
const DEPARTED_KEEP: usize = 256;

/// What an element that left the document keeps for when it comes back: its resource
/// went (player, bytes, fetches), its position, rates, volume and script's call count
/// did not.
#[derive(Clone, Copy)]
struct Departed {
    order: u64,
    seq: u64,
    position: f64,
    rate: Option<f64>,
    default_rate: Option<f64>,
    volume: Option<f64>,
    muted: Option<bool>,
}

/// How long a video whose item is ready waits for its first frame before the live loop
/// stops turning for it.
const FIRST_FRAME_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// An element's player on the host. Dropping it destroys the player.
pub(crate) struct PlayerLink {
    id: PlayerId,
    backend: Arc<dyn MediaBackend>,
    frames: Arc<VideoFrames>,
    /// The feed the player reads through: told when bytes land.
    feed: Arc<rustkit_media::avf::Feed>,
    /// Commands sent, and the host's count of those it ran (from the snapshots).
    sent: u64,
    answered: u64,
    status: ItemStatus,
    /// The box's key, for a video.
    key: Option<String>,
    /// A frame came.
    framed: bool,
    /// When the item read ready.
    ready_at: Option<std::time::Instant>,
}

impl PlayerLink {
    fn send(&mut self, command: Command) {
        self.sent += 1;
        self.backend.send(command);
    }

    /// Whether the live loop has to keep turning for the player: a command is
    /// unanswered, or a video waits for its first frame.
    fn busy(&self) -> bool {
        if self.sent > self.answered {
            return true;
        }
        match self.status {
            ItemStatus::None | ItemStatus::Loading => true,
            ItemStatus::Failed => false,
            ItemStatus::Ready => {
                self.key.is_some()
                    && !self.framed
                    && self.ready_at.is_none_or(|t| t.elapsed() < FIRST_FRAME_WAIT)
            }
        }
    }
}

impl Drop for PlayerLink {
    fn drop(&mut self) {
        self.backend.send(Command::Destroy { player: self.id });
        if let Some(key) = &self.key {
            forget_frame(key);
        }
    }
}

/// What a turn of the host's answers brought.
#[derive(Default, Debug, PartialEq)]
pub(crate) struct HostTick {
    /// A video's size changed: its box is laid out again.
    pub(crate) resized: bool,
    /// A video has a new frame: the view is presented again, with no build.
    pub(crate) new_frames: bool,
}

/// `MEDIA_ERR_NETWORK`.
const NETWORK: u16 = 2;
/// `MEDIA_ERR_SRC_NOT_SUPPORTED`.
const SRC_NOT_SUPPORTED: u16 = 4;

pub(crate) use rustkit_media::avf::CHUNK;

/// Sequential bytes the metadata may read ahead (an MP3's ID3 tag with cover art can be
/// a few MB): see `MediaSource::take_wants`.
pub(crate) const METADATA_BUDGET: u64 = 8 << 20;

/// What a playing element holds at most (M1.4): the bytes it read last. Below
/// [`WHOLE_CAP`], so a long resource never reaches `MEDIA_ERR_NETWORK`.
pub(crate) const PLAY_HOLD: u64 = 32 << 20;

/// The most an element holds, and the largest whole body (a server that ignores
/// `Range`) it accepts: past it, `MEDIA_ERR_NETWORK`.
pub(crate) const WHOLE_CAP: u64 = 64 << 20;

thread_local! {
    /// Tests lower [`WHOLE_CAP`] to reach it with a small resource.
    pub(crate) static CAP_FOR_TESTS: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
thread_local! {
    /// Tests lower [`METADATA_BUDGET`] to bound the read-ahead of a small resource by bytes
    /// (MEDIA-FETCH-CAP-FLAKE: at 8 MB the bound is AVFoundation's timing, not the budget).
    /// Test builds only (R2 6416793997 on #2058): a release build reads the constant.
    pub(crate) static METADATA_BUDGET_FOR_TESTS: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn metadata_budget() -> u64 {
    METADATA_BUDGET_FOR_TESTS.with(|c| c.get()).unwrap_or(METADATA_BUDGET)
}

#[cfg(not(test))]
fn metadata_budget() -> u64 {
    METADATA_BUDGET
}

pub(crate) fn whole_cap() -> u64 {
    CAP_FOR_TESTS.with(|c| c.get()).unwrap_or(WHOLE_CAP)
}

/// What a media element's getters read (pushed as JSON, dom.rs `MEDIA_INITIAL`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MediaState {
    pub(crate) ready_state: u8,
    pub(crate) network_state: u8,
    pub(crate) duration: Option<f64>,
    pub(crate) current_src: String,
    pub(crate) error: Option<u16>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) buffered: Vec<(f64, f64)>,
    pub(crate) seekable: Vec<(f64, f64)>,
    /// M1.4: playback (HTML §4.8.11.6-8).
    pub(crate) paused: bool,
    pub(crate) seeking: bool,
    pub(crate) ended: bool,
    /// The official playback position (`currentTime`).
    pub(crate) current_time: f64,
    /// How many of the element's script calls the engine has run (the getters drop
    /// their overrides once the state has seen every call, dom.rs `mval`).
    pub(crate) seq: u64,
    /// MSE-M2: the MediaSource the element is attached to (its buffered is read live).
    pub(crate) mse: Option<u32>,
}

impl MediaState {
    fn initial() -> Self {
        MediaState {
            ready_state: 0,
            network_state: 0,
            duration: None,
            current_src: String::new(),
            error: None,
            width: 0,
            height: 0,
            buffered: Vec::new(),
            seekable: Vec::new(),
            paused: true,
            seeking: false,
            ended: false,
            current_time: 0.0,
            seq: 0,
            mse: None,
        }
    }

    pub(crate) fn json(&self) -> String {
        serde_json::json!({
            "rs": self.ready_state,
            "ns": self.network_state,
            // JSON has no Infinity (an MSE stream of unknown length): sent as a string.
            "duration": match self.duration {
                Some(d) if d.is_infinite() => serde_json::json!("Infinity"),
                d => serde_json::json!(d),
            },
            "src": self.current_src,
            "error": self.error,
            "w": self.width,
            "h": self.height,
            "buffered": self.buffered.iter().map(|(a, b)| [a, b]).collect::<Vec<_>>(),
            "seekable": self.seekable.iter().map(|(a, b)| [a, b]).collect::<Vec<_>>(),
            "paused": self.paused,
            "seeking": self.seeking,
            "ended": self.ended,
            "t": self.current_time,
            "seq": self.seq,
            "mse": self.mse,
        })
        .to_string()
    }
}

/// `preload`, as the element's resource loading reads it (HTML §4.8.11.2: missing or
/// invalid is `metadata` here, as in Chrome; empty is `auto`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Preload {
    None,
    Metadata,
    Auto,
}

impl Preload {
    fn of(value: Option<&str>) -> Preload {
        match value.map(|v| v.trim().to_ascii_lowercase()) {
            Some(v) if v == "none" => Preload::None,
            Some(v) if v.is_empty() || v == "auto" => Preload::Auto,
            _ => Preload::Metadata,
        }
    }
}

enum Stage {
    /// Nothing to load (no source), or waiting (`preload=none`).
    Idle,
    /// The probe reads, and its wants are fetched by range.
    Loading {
        source: Arc<rustkit_media::avf::MediaSource>,
        probe: rustkit_media::avf::Probe,
        /// Whether `progress` / `suspend` fired (the first bytes came).
        announced: bool,
        url: url::Url,
    },
    /// Metadata in, and a player on the host reads the same bytes (step 3). Its
    /// reads become wants, fetched as the probe's were.
    Playing {
        source: Arc<rustkit_media::avf::MediaSource>,
        url: url::Url,
        player: PlayerLink,
    },
    /// Metadata in with no player (no backend), or an error: nothing more until the
    /// resource changes.
    Done,
    /// MSE-M2: attached to the MediaSource `id` (web_mse.js); the element's state follows
    /// its SourceBuffers ([`MediaElements::mse_status`]).
    Mse {
        id: u32,
        /// The first init segment came (`loadedmetadata` fired).
        metadata: bool,
        /// HAVE_CURRENT_DATA or more was reached (`loadeddata` fired).
        data: bool,
        /// The last status changed something: one more turn to see what follows.
        changed: bool,
        /// The display-list key its frames are posted under.
        key: String,
        /// The presentation time of the frame shown, once one is.
        shown: Option<f64>,
        /// A decoded frame was posted (the stream has decoded once).
        presented: bool,
        /// The video decoder, once a frame was decoded.
        decoder: Option<MseDecoder>,
        /// The audio output, once it played (only with a media host).
        audio: Option<MseAudio>,
        /// Making the audio output failed for this stream: not tried again.
        audio_failed: bool,
        /// The MediaSource's readyState is "ended" (`endOfStream()`): playback ends at
        /// the duration.
        source_ended: bool,
        /// The wall-clock time ([`MediaElements::wall`]) the position was last moved at
        /// while playing; None when it does not move (paused, seeking, waiting).
        clock: Option<f64>,
    },
}

/// What the bindings say a load's URL is (MSE §2.4.1): no MediaSource's object URL
/// (fetched as any URL), that of a MediaSource attached elsewhere (the load fails), or a
/// MediaSource now attached and open.
pub(crate) enum MseAttach {
    NotMse,
    Refused,
    Attached(u32),
}

/// The event kind that stands, in the element's event sequence, for detaching its
/// MediaSource (MSE §2.4.2): the engine runs the detach there instead of firing an
/// event, so `removesourcebuffer` and `sourceclose` fall between `abort` and `emptied`
/// as in Chrome 148 (media_mse_cft148 close).
pub(crate) const MSE_DETACH: &str = "rustkit-mse-detach";

impl Stage {
    /// The resource's bytes and URL while they are fetched.
    fn fetching(&self) -> Option<(&Arc<rustkit_media::avf::MediaSource>, &url::Url)> {
        match self {
            Stage::Loading { source, url, .. } | Stage::Playing { source, url, .. } => {
                Some((source, url))
            }
            _ => None,
        }
    }
}

/// One media element.
pub(crate) struct MediaElement {
    video: bool,
    /// The resource the element selected (absolute), with its `preload`.
    selected: Option<(String, Preload)>,
    /// Bumped each time the load algorithm runs: a fetch of an earlier run is dropped.
    serial: u64,
    stage: Stage,
    pub(crate) state: MediaState,
    /// M1.4: what playback needs beyond the getters' state.
    play: Playback,
    /// It has been in the document. One that never was (script made it and called
    /// `play()` or `load()`) loads and plays detached, as in Chrome 148 (`detached_play`);
    /// one that leaves the document pauses (HTML §4.8.11.8).
    connected: bool,
}

/// An element's playback bookkeeping (M1.4).
#[derive(Default)]
struct Playback {
    /// `play()` asked for data: `preload=none` loads anyway.
    wants_data: bool,
    /// The seek out: its target, and the host's seek count that completes it.
    seek: Option<(f64, u64)>,
    seeks_sent: u64,
    /// The readyState before the seek dropped it to HAVE_METADATA.
    ready_before_seek: u8,
    /// The wall-clock time ([`MediaElements::wall`]) of the last `timeupdate` while
    /// playing: Chrome 148 fires one every ~250 ms of wall time, whatever the rate.
    last_update: f64,
    /// The host reported the player waiting for data (`waiting` fired).
    stalled: bool,
    /// `playbackRate` and the output volume, sent to each new player.
    rate: Option<f64>,
    /// `defaultPlaybackRate`: a new load sets the rate back to it.
    default_rate: Option<f64>,
    /// `currentTime` set before metadata: the default playback start position.
    default_start: Option<f64>,
    /// The seek out is the one to the start position, at metadata.
    start_seek: bool,
    volume: Option<f64>,
    /// Script set `muted` (else the `muted` attribute counts).
    muted: Option<bool>,
    /// An autoplay was tried for this resource.
    autoplay_tried: bool,
    /// Attributes read at the last sync.
    autoplay: bool,
    looping: bool,
    /// The state changed with no event: pushed at the end of the turn.
    dirty: bool,
}

impl MediaElement {
    fn new(video: bool) -> MediaElement {
        MediaElement {
            video,
            selected: None,
            serial: 0,
            stage: Stage::Idle,
            state: MediaState::initial(),
            play: Playback::default(),
            connected: false,
        }
    }

    fn muted(&self) -> bool {
        self.play.muted.unwrap_or(false)
    }
}

/// A ranged fetch's outcome, for the element and run that asked.
pub(crate) struct MediaFetched {
    pub(crate) node: usize,
    pub(crate) serial: u64,
    pub(crate) span: Result<FetchedSpan, FetchFailed>,
}

/// Bytes a response brought: from `start`, of a resource `total` long.
pub(crate) struct FetchedSpan {
    pub(crate) start: u64,
    pub(crate) total: u64,
    pub(crate) content_type: Option<String>,
    pub(crate) bytes: bytes::Bytes,
}

pub(crate) enum FetchFailed {
    /// Refused, blocked, not found, or not media: `MEDIA_ERR_SRC_NOT_SUPPORTED`.
    NotSupported,
    /// Too large to hold (`WHOLE_CAP`): `MEDIA_ERR_NETWORK`.
    TooLarge,
    /// A response whose range does not add up (not where it was asked, past its total,
    /// or overflowing): `MEDIA_ERR_NETWORK`.
    BadResponse,
}

/// The response to a ranged GET from `start`, read into a span. A 206 gives its
/// `Content-Range`; a 200 (a server that ignores `Range`) is the whole resource.
pub(crate) async fn read_span(
    response: rustkit_net::Response,
    start: u64,
) -> Result<FetchedSpan, FetchFailed> {
    let content_type = response.content_type.as_ref().map(|m| m.to_string());
    let status = response.status.as_u16();
    let content_range = response
        .headers
        .get("content-range")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let bytes = response
        .bytes()
        .await
        .map_err(|_| FetchFailed::NotSupported)?;
    let (start, total) = span_of(status, content_range.as_deref(), bytes.len() as u64, start)?;
    Ok(FetchedSpan {
        start,
        total,
        content_type,
        bytes,
    })
}

/// Where a response's `len` bytes sit, and the resource's length: a 206's
/// `Content-Range: bytes first-last/total`, or a 200's whole body. The numbers are the
/// server's: a 206 must start where it was asked to (`asked`), and its span must end
/// within its total without overflowing; anything else is a bad response
/// (`MEDIA_ERR_NETWORK`), never offset arithmetic that wraps.
pub(crate) fn span_of(
    status: u16,
    content_range: Option<&str>,
    len: u64,
    asked: u64,
) -> Result<(u64, u64), FetchFailed> {
    match status {
        206 => {
            let (range, total) = content_range
                .and_then(|v| v.rsplit_once('/'))
                .ok_or(FetchFailed::BadResponse)?;
            let first = range
                .trim()
                .strip_prefix("bytes")
                .and_then(|r| r.trim().split('-').next())
                .and_then(|f| f.trim().parse::<u64>().ok())
                .ok_or(FetchFailed::BadResponse)?;
            let total = total
                .trim()
                .parse::<u64>()
                .map_err(|_| FetchFailed::BadResponse)?;
            let end = first.checked_add(len).ok_or(FetchFailed::BadResponse)?;
            if first != asked || end > total {
                return Err(FetchFailed::BadResponse);
            }
            Ok((first, total))
        }
        200 => Ok((0, len)),
        _ => Err(FetchFailed::NotSupported),
    }
}

/// An event to fire, with the element's state as of it.
pub(crate) struct MediaEvent {
    pub(crate) node: usize,
    pub(crate) kind: &'static str,
    pub(crate) state: String,
}

/// A view's media elements.
#[derive(Default)]
pub(crate) struct MediaElements {
    elements: HashMap<usize, MediaElement>,
    events: Vec<MediaEvent>,
    /// The layout generation the document was last synced at.
    pub(crate) synced_for: Option<u64>,
    /// The document has had a user activation (the autoplay policy).
    activated: bool,
    /// The host, for its wall clock ([`MediaBackend::now`]).
    clock: Option<Arc<dyn MediaBackend>>,
    /// The engine's own clock, when the host has none.
    epoch: Option<std::time::Instant>,
    /// Departures from the document so far.
    departures: u64,
    /// Elements that left the document, for when they come back (#1766 R1: their
    /// `seq` must not restart, or script's overrides never clear).
    departed: HashMap<usize, Departed>,
    /// The MediaSources to detach, in the order their [`MSE_DETACH`] events were queued.
    detaches: std::collections::VecDeque<u32>,
    /// An attached MediaSource's init segment sized a video since the engine last took
    /// it ([`MediaElements::take_mse_resized`]): its box is laid out again.
    mse_resized: bool,
    /// MediaSources whose video failed to decode since the last
    /// [`MediaElements::take_mse_decode_errors`]: their element's error is not null.
    mse_decode_errors: Vec<u32>,
    /// A MediaSource's video posted a frame since the last
    /// [`MediaElements::take_mse_posted`]: the view is presented again.
    mse_posted: bool,
}

/// A ranged fetch to start: `url`'s bytes [start, end) for `node`'s run `serial`.
pub(crate) struct MediaFetch {
    pub(crate) node: usize,
    /// A `<video>`'s fetch (else an `<audio>`'s): its `Sec-Fetch-Dest`.
    pub(crate) video: bool,
    pub(crate) serial: u64,
    pub(crate) url: url::Url,
    pub(crate) start: u64,
    pub(crate) end: u64,
}

/// Two durations alike (NaN, unknown, is like itself).
fn same_duration(a: Option<f64>, b: Option<f64>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a == b || (a.is_nan() && b.is_nan()),
        (a, b) => a.is_none() && b.is_none(),
    }
}

fn is_tag(node: &Node, tag: &str) -> bool {
    node.tag_name().is_some_and(|t| t.eq_ignore_ascii_case(tag))
}

/// Every `<video>` and `<audio>` element of `document`, in tree order. The walk keeps
/// its own stack.
fn media_elements(document: &Document) -> Vec<Rc<Node>> {
    let mut out = Vec::new();
    let mut stack: Vec<Rc<Node>> = vec![document.root().clone()];
    while let Some(node) = stack.pop() {
        if matches!(node.node_type, NodeType::Element { .. })
            && (is_tag(&node, "video") || is_tag(&node, "audio"))
        {
            out.push(node.clone());
        }
        let children = node.children();
        stack.extend(children.into_iter().rev());
    }
    out
}

impl MediaElements {
    pub(crate) fn take_events(&mut self) -> Vec<MediaEvent> {
        std::mem::take(&mut self.events)
    }

    /// The MediaSources to detach, one per [`MSE_DETACH`] event taken.
    pub(crate) fn take_detaches(&mut self) -> std::collections::VecDeque<u32> {
        std::mem::take(&mut self.detaches)
    }

    /// The elements attached to a MediaSource: (node, its id, the playback position).
    pub(crate) fn mse_attached(&self) -> Vec<(usize, u32, f64)> {
        self.elements
            .iter()
            .filter_map(|(n, e)| match e.stage {
                Stage::Mse { id, .. } => Some((*n, id, e.state.current_time)),
                _ => None,
            })
            .collect()
    }

    /// The attached MediaSource's state (`status`, web_mse.js `__rk.mseStatus`), taken
    /// into the element (HTML §4.8.11.5 and MSE §2.4.4): the first init segment brings
    /// the metadata (HAVE_METADATA, the duration, the video size: `durationchange`,
    /// `resize`, `loadedmetadata`); a later duration fires `durationchange`; buffered is
    /// the MediaSource's; data at the playback position is HAVE_ENOUGH_DATA (`loadeddata`
    /// the first time, `canplay`, `canplaythrough`), none drops it to HAVE_METADATA.
    /// Returns whether the video's size came (its box is laid out again).
    pub(crate) fn mse_status(&mut self, node: usize, status: Option<&str>) -> bool {
        let Some(status) = status.and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
        else {
            return false;
        };
        let duration = match &status["duration"] {
            serde_json::Value::String(s) if s == "Infinity" => Some(f64::INFINITY),
            v => v.as_f64(),
        };
        let buffered: Vec<(f64, f64)> = status["buffered"]
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(|r| Some((r.get(0)?.as_f64()?, r.get(1)?.as_f64()?)))
                    .collect()
            })
            .unwrap_or_default();
        let size = status["video"]
            .as_array()
            .and_then(|v| Some((v.first()?.as_u64()? as u32, v.get(1)?.as_u64()? as u32)));
        let init = status["init"].as_bool().unwrap_or(false);
        let ended = status["state"].as_str() == Some("ended");
        let Some(e) = self.elements.get_mut(&node) else {
            return false;
        };
        let video = e.video;
        let Stage::Mse {
            metadata,
            data,
            changed,
            source_ended,
            ..
        } = &mut e.stage
        else {
            return false;
        };
        *source_ended = ended;
        let before = (e.state.clone(), *metadata, *data);
        let mut kinds: Vec<(&'static str, MediaState)> = Vec::new();
        let mut resized = false;
        if init && !*metadata {
            *metadata = true;
            e.state.ready_state = 1;
            e.state.duration = duration;
            kinds.push(("durationchange", e.state.clone()));
            if let (true, Some((w, h))) = (video, size) {
                e.state.width = w;
                e.state.height = h;
                resized = true;
                kinds.push(("resize", e.state.clone()));
            }
            e.state.buffered = buffered.clone();
            kinds.push(("loadedmetadata", e.state.clone()));
        } else if *metadata && !same_duration(e.state.duration, duration) {
            e.state.duration = duration;
            kinds.push(("durationchange", e.state.clone()));
        }
        let mut seek_done = false;
        if *metadata {
            e.state.buffered = buffered.clone();
            let t = e.state.current_time;
            // At the end of an ended MediaSource the last frame is all there is to have:
            // HAVE_ENOUGH_DATA stays (Chrome 148 play_through: rs 4 once ended).
            let at_end = ended && buffered.last().is_some_and(|r| (t - r.1).abs() < 1e-3);
            let covered = at_end || buffered.iter().any(|&(s, end)| s <= t + 1e-6 && t < end);
            if e.state.error.is_some() {
                // After a decode error the readiness stays where it was.
            } else if e.state.seeking {
                // The seek completes once data at its target is buffered (Chrome 148
                // seek: seg4 alone does not complete a seek to 2.0201, seg3 does).
                if covered {
                    seek_done = true;
                    *data = true;
                }
            } else if covered && e.state.ready_state < 4 {
                e.state.ready_state = 4;
                if !std::mem::replace(data, true) {
                    kinds.push(("loadeddata", e.state.clone()));
                }
                kinds.push(("canplay", e.state.clone()));
                // Playing on (after `waiting`): Chrome 148 play_starve.
                if !e.state.paused {
                    kinds.push(("playing", e.state.clone()));
                }
                kinds.push(("canplaythrough", e.state.clone()));
                e.play.stalled = false;
            } else if !covered && e.state.ready_state > 1 && !e.play.stalled {
                e.state.ready_state = 1;
            }
        }
        self.mse_resized |= resized;
        *changed = before != (e.state.clone(), *metadata, *data);
        if *changed && kinds.is_empty() {
            e.play.dirty = true;
        }
        for (kind, state) in kinds {
            self.events.push(MediaEvent {
                node,
                kind,
                state: state.json(),
            });
        }
        if seek_done {
            if let Some(e) = self.elements.get_mut(&node) {
                e.play.ready_before_seek = 4;
                e.play.stalled = false;
            }
            self.seeked(node);
        }
        resized
    }

    /// The first attached element's audio output: its clock and whether it renders.
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn mse_audio(&self) -> Option<(f64, bool)> {
        self.elements.values().find_map(|e| match &e.stage {
            Stage::Mse { audio: Some(a), .. } => Some((a.out.time(), a.out.rendering())),
            _ => None,
        })
    }

    /// The AudioSpecificConfig of the MSE audio output playing now (tests: which side of
    /// an audio quality switch is heard).
    #[cfg(all(test, feature = "headless", target_os = "macos"))]
    pub(crate) fn mse_audio_config(&self) -> Option<Vec<u8>> {
        self.elements.values().find_map(|e| match &e.stage {
            Stage::Mse { audio: Some(a), .. } => Some(a.asc.clone()),
            _ => None,
        })
    }

    /// MSE-M2 sound: with a media host (the app; a capture or test with none plays no
    /// sound), each attached element that plays queues its MediaSource's AAC up to
    /// [`MSE_AUDIO_AHEAD`] past its position (`with_audio(id, from, to, f)` runs `f` over
    /// the codec and the frames starting in [from, to)) and runs the output's clock at its
    /// rate from its position: started on play, stopped (rate 0) while paused, seeking or
    /// waiting, flushed and fed again from the target after a seek, and set to the
    /// position again if it drifts more than 0.25 s from it. Muted and volume follow the
    /// element.
    #[cfg(target_os = "macos")]
    pub(crate) fn feed_mse_audio(
        &mut self,
        with_audio: impl Fn(u32, f64, f64, &mut dyn FnMut(&Codec, &[&CodedFrame])),
    ) {
        if self.clock.is_none() {
            return;
        }
        for e in self.elements.values_mut() {
            let moving = !e.state.paused
                && !e.state.seeking
                && !e.play.stalled
                && e.state.ready_state >= 3
                && e.state.error.is_none();
            let t = e.state.current_time;
            let seeks = e.play.seeks_sent;
            let rate = e.play.rate.filter(|r| r.is_finite()).unwrap_or(1.0) as f32;
            let output = (
                e.play.muted.unwrap_or(false),
                e.play.volume.unwrap_or(1.0).clamp(0.0, 1.0) as f32,
            );
            let Stage::Mse {
                id,
                audio,
                audio_failed,
                ..
            } = &mut e.stage
            else {
                continue;
            };
            if !moving {
                if let Some(a) = audio.as_mut().filter(|a| a.running) {
                    a.out.set_rate(0.0);
                    a.running = false;
                    // The restart on play sets its own wait (R2 6296962305, nit 1).
                    a.starting = None;
                }
                continue;
            }
            if *audio_failed {
                continue;
            }
            // A seek, a jump back, or past what was queued: flushed, fed again from the
            // position.
            let jumped = audio
                .as_ref()
                .is_some_and(|a| a.seeks != seeks || t + 0.05 < a.last_t || t > a.fed_to + 0.05);
            let from = match audio.as_ref() {
                Some(a) if !jumped => a.fed_to,
                // The frame that holds `t` (an AAC frame lasts about 23 ms).
                _ => t - 0.05,
            };
            with_audio(*id, from, t + MSE_AUDIO_AHEAD, &mut |codec, frames| {
                let Codec::Aac(asc) = codec else {
                    return;
                };
                // An audio quality switch ahead (the feed reached frames coded with
                // another configuration, `audio_run`): what is queued plays out first;
                // the new output takes over when the position gets there. Until then
                // nothing is queued, but the old output still follows pause, play, the
                // volume and the rate.
                let hold =
                    audio.as_ref().is_some_and(|a| a.asc != *asc && !jumped && from > t + 0.05);
                if !hold && audio.as_ref().is_none_or(|a| a.asc != *asc) {
                    match rustkit_media::audio_sync::AacOutput::new(asc) {
                        Ok(out) => {
                            *audio = Some(MseAudio {
                                out,
                                asc: asc.clone(),
                                fed_to: from,
                                last_t: t,
                                seeks,
                                running: false,
                                output: None,
                                rate,
                                starting: None,
                                unheard: false,
                                anchored: t,
                            });
                        }
                        Err(_) => {
                            *audio_failed = true;
                            return;
                        }
                    }
                }
                let Some(a) = audio.as_mut() else {
                    return;
                };
                if jumped {
                    a.out.seek(t);
                    a.fed_to = from;
                    a.running = false;
                }
                let fed_to = a.fed_to;
                let frames = if hold { &[][..] } else { frames };
                for frame in frames.iter().filter(|f| f.pts >= fed_to - 1e-6) {
                    if a.out.enqueue(frame).is_err() {
                        break;
                    }
                    a.fed_to = frame.pts + frame.duration;
                }
                if a.output != Some(output) {
                    a.out.set_muted(output.0);
                    a.out.set_volume(output.1);
                    a.output = Some(output);
                }
                // A rate change (a speed control) re-anchors at once: the output kept the old
                // rate until the drift check caught it (R2 on #1832).
                let rate_changed = a.running && a.rate != rate;
                if a.unheard && a.running && a.starting.is_none() && a.out.time() > a.anchored + 1e-3 {
                    a.unheard = false;
                }
                if !a.running || rate_changed || (a.out.time() - t).abs() > 0.25 {
                    #[cfg(all(test, feature = "headless"))]
                    let frozen = FROZEN_AUDIO_CLOCK.with(|f| f.get());
                    #[cfg(not(all(test, feature = "headless")))]
                    let frozen = false;
                    if !frozen {
                        a.out.set_rate_at(rate, t);
                    }
                    a.anchored = t;
                    // A start waits for the output (`MseAudio::start`), and so does a rate
                    // change: the synchronizer holds its clock at the new anchor for a
                    // moment after `set_rate_at`, and the picture at the new rate would run
                    // ahead of the sound meanwhile. A drift re-anchor does not wait: a stuck
                    // output was waited for when it started. A rate change does not wait for
                    // an output whose last wait ran out unheard, and one during a wait keeps
                    // that wait's clock: a run of changes (a speed menu stepped through)
                    // holds the picture once, for at most `MSE_AUDIO_START_WAIT`
                    // (R2 6296962305). One clock owner still: only `play_mse` moves the
                    // position, this only anchors the output.
                    if !a.running {
                        a.starting = (rate > 0.0).then(|| (t, std::time::Instant::now()));
                    } else if rate_changed {
                        let since = a.starting.map(|(_, since)| since);
                        a.starting = (rate > 0.0 && (since.is_some() || !a.unheard))
                            .then(|| (t, since.unwrap_or_else(std::time::Instant::now)));
                    }
                    a.running = true;
                    a.rate = rate;
                }
                a.last_t = t;
                a.seeks = seeks;
                #[cfg(all(test, feature = "headless"))]
                MSE_AUDIO_TURN.with(|s| s.set(Some((a.out.time(), t))));
            });
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub(crate) fn feed_mse_audio(
        &mut self,
        _: impl Fn(u32, f64, f64, &mut dyn FnMut(&Codec, &[&CodedFrame])),
    ) {
    }

    /// Whether a MediaSource sized a video since the last call (the box is laid out
    /// again: the size may have come in a turn that only set the sizes).
    pub(crate) fn take_mse_resized(&mut self) -> bool {
        std::mem::take(&mut self.mse_resized)
    }

    /// An attached video's frame did not decode (HTML §4.8.11.5, "the media data is
    /// corrupted"): `MEDIA_ERR_DECODE`, NETWORK_IDLE, `error`. Its MediaSource stays
    /// open (Chrome 148 decode_error) but takes no more appends
    /// ([`MediaElements::take_mse_decode_errors`]), and the position no longer moves.
    /// A stream that never decoded a frame never had HAVE_CURRENT_DATA: the readiness
    /// this turn's status brought is taken back (Chrome reads HAVE_METADATA, with no
    /// `loadeddata` or `canplay`, its first frame not decoded).
    fn mse_decode_error(&mut self, node: usize) {
        let Some(e) = self.elements.get_mut(&node) else {
            return;
        };
        let Stage::Mse {
            id,
            presented,
            data,
            clock,
            ..
        } = &mut e.stage
        else {
            return;
        };
        let never_decoded = !*presented;
        if never_decoded {
            *data = false;
            e.state.ready_state = e.state.ready_state.min(1);
        }
        *clock = None;
        e.state.error = Some(DECODE);
        e.state.network_state = 1;
        self.mse_decode_errors.push(*id);
        if never_decoded {
            self.events.retain(|ev| {
                ev.node != node
                    || !matches!(
                        ev.kind,
                        "loadeddata" | "canplay" | "canplaythrough" | "playing"
                    )
            });
        }
        self.queue(node, "error");
    }

    /// Whether a MediaSource's video posted a frame since the last call.
    pub(crate) fn take_mse_posted(&mut self) -> bool {
        std::mem::take(&mut self.mse_posted)
    }

    /// The MediaSources whose element took a decode error since the last call: each is
    /// told (web_mse.js), so `appendBuffer` throws InvalidStateError.
    pub(crate) fn take_mse_decode_errors(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.mse_decode_errors)
    }

    /// MSE-M2 frames: each attached video with data at its playback position
    /// (HAVE_CURRENT_DATA) shows the frame there: `with_video` runs its argument over
    /// the MediaSource's coded frames for it (codec, the run to decode,
    /// [`rustkit_media::mse::SourceBuffer::video_run`], and the shown frame's time),
    /// decoded here and posted under the element's video key when it is a frame not
    /// shown yet ([`MediaElements::take_mse_posted`]). A frame that does not decode is a
    /// decode error ([`MediaElements::mse_decode_error`]).
    pub(crate) fn show_mse_frames(
        &mut self,
        with_video: impl Fn(u32, f64, &mut dyn FnMut(&Codec, &[&CodedFrame], f64)),
    ) {
        let mut posted = false;
        let mut failed = Vec::new();
        for (node, e) in self.elements.iter_mut() {
            let Stage::Mse {
                id,
                key,
                shown,
                presented,
                decoder,
                ..
            } = &mut e.stage
            else {
                continue;
            };
            if !e.video || e.state.ready_state < 2 || e.state.error.is_some() {
                continue;
            }
            with_video(*id, e.state.current_time, &mut |codec, run, pts| {
                if *shown == Some(pts) {
                    return;
                }
                *shown = Some(pts);
                match decode_shown(decoder, codec, run, pts) {
                    Ok(Some(picture)) => {
                        post_frame(key, picture);
                        *presented = true;
                        posted = true;
                    }
                    Ok(None) => {}
                    Err(Undecodable) => {
                        tracing::debug!(target: "media_trace", node = *node, pts, "MSE frame did not decode");
                        failed.push(*node);
                    }
                }
            });
        }
        self.mse_posted |= posted;
        for node in failed {
            self.mse_decode_error(node);
        }
    }

    /// MSE-M2 playback: each attached element that plays moves its position on the
    /// page's clock (`page_now`, seconds: the clock its timers and `performance.now()`
    /// read, real time in the app and virtual time in a capture's settle, so a page sees
    /// the video keep time with it) at its rate, through the buffered range it is in:
    /// where the range ends it waits (HAVE_CURRENT_DATA, `timeupdate`, `waiting`; Chrome
    /// 148 play_starve), at the duration of an ended MediaSource it ends (`timeupdate`,
    /// `pause`, `ended`; play_through), and in between `timeupdate` comes every 250 ms.
    /// `page_now` is read only when an element plays.
    pub(crate) fn play_mse(&mut self, page_now: impl FnOnce() -> f64) {
        const EPS: f64 = 1e-6;
        let mut page_now = Some(page_now);
        let mut now_cached: Option<f64> = None;
        let nodes: Vec<usize> = self
            .elements
            .iter()
            .filter(|(_, e)| matches!(e.stage, Stage::Mse { .. }))
            .map(|(n, _)| *n)
            .collect();
        for node in nodes {
            let e = self.elements.get_mut(&node).expect("listed");
            let moving = !e.state.paused
                && !e.state.seeking
                && !e.play.stalled
                && e.state.ready_state >= 3
                && e.state.error.is_none();
            let Stage::Mse {
                clock,
                source_ended,
                audio,
                ..
            } = &mut e.stage
            else {
                continue;
            };
            if !moving {
                *clock = None;
                continue;
            }
            let now = *now_cached.get_or_insert_with(|| page_now.take().map_or(0.0, |f| f()));
            let Some(at) = clock.replace(now) else {
                // Started (or resumed) now: `timeupdate` counts from here.
                e.play.last_update = now;
                continue;
            };
            // The audio output was started: the position waits until it is heard, then
            // takes its clock, as a pipeline clocked by its audio does (else the sound
            // trails the picture by the output's start-up, up to the 0.25 s drift check).
            match audio.as_mut().map_or(AudioStart::Free, MseAudio::start) {
                AudioStart::Free => {}
                AudioStart::Waiting => continue,
                AudioStart::Heard(heard) => {
                    if heard > e.state.current_time {
                        e.state.current_time = heard;
                        e.play.dirty = true;
                    }
                    continue;
                }
            }
            let source_ended = *source_ended;
            let rate = e.play.rate.filter(|r| r.is_finite()).unwrap_or(1.0);
            let t = e.state.current_time;
            let next = (t + (now - at) * rate).max(0.0);
            let range_end = e
                .state
                .buffered
                .iter()
                .find(|&&(s, end)| s <= t + EPS && t < end)
                .map(|r| r.1);
            let duration = e.state.duration.filter(|d| d.is_finite());
            if let (true, Some(d)) = (source_ended, duration) {
                if next >= d - EPS && range_end.is_none_or(|end| end >= d - 1e-3) {
                    e.state.current_time = d;
                    if e.play.looping {
                        self.seek(node, 0.0);
                        continue;
                    }
                    e.state.paused = true;
                    e.state.ended = true;
                    self.queue(node, "timeupdate");
                    self.queue(node, "pause");
                    self.queue(node, "ended");
                    continue;
                }
            }
            match range_end {
                Some(end) if next < end => {
                    e.state.current_time = next;
                    e.play.dirty = true;
                }
                _ => {
                    // The data runs out: the last frame stays, HAVE_CURRENT_DATA.
                    if let Some(end) = range_end {
                        e.state.current_time = end;
                    }
                    e.play.stalled = true;
                    e.state.ready_state = 2;
                    e.play.last_update = now;
                    self.queue(node, "timeupdate");
                    self.queue(node, "waiting");
                    continue;
                }
            }
            if now - e.play.last_update >= TIMEUPDATE_EVERY {
                e.play.last_update = now;
                self.queue(node, "timeupdate");
            }
        }
    }

    /// Whether the live loop has to keep turning for the media: a load is under way,
    /// or events wait.
    pub(crate) fn busy(&self) -> bool {
        !self.events.is_empty()
            || self.elements.values().any(|e| match &e.stage {
                Stage::Loading { .. } => true,
                Stage::Playing { player, .. } => {
                    player.busy() || !e.state.paused || e.play.seek.is_some()
                }
                Stage::Mse { changed, .. } => {
                    *changed || (!e.state.paused && !e.play.stalled && !e.state.seeking)
                }
                _ => false,
            })
    }

    /// Whether a fetch for `node`'s run `serial` is still wanted (the element is there,
    /// still loading that resource). The engine drops the others' requests.
    pub(crate) fn wants_fetch(&self, node: usize, serial: u64) -> bool {
        self.elements
            .get(&node)
            .is_some_and(|e| e.serial == serial && e.stage.fetching().is_some())
    }

    /// Bytes the elements hold, in all.
    #[cfg(test)]
    pub(crate) fn held(&self) -> usize {
        self.elements
            .values()
            .map(|e| e.stage.fetching().map_or(0, |(source, _)| source.held()))
            .sum()
    }

    /// The ranged fetches the probes wait on, to start now.
    pub(crate) fn take_fetches(&mut self) -> Vec<MediaFetch> {
        let mut out = Vec::new();
        for (node, e) in &self.elements {
            let Some((source, url)) = e.stage.fetching() else {
                continue;
            };
            // A player reads on as it plays (M1.4): it keeps a window of what it read
            // last instead of the metadata's read-ahead budget, so a resource of any
            // length plays within [`PLAY_HOLD`] held.
            let budget = if matches!(e.stage, Stage::Playing { .. }) {
                source.evict_to(PLAY_HOLD - PLAY_HOLD / 4);
                PLAY_HOLD
            } else {
                metadata_budget()
            };
            for (start, end) in source.take_wants(budget) {
                let end = end
                    .min(start.saturating_add(CHUNK))
                    .min(source.total().unwrap_or(u64::MAX));
                if start < end {
                    out.push(MediaFetch {
                        node: *node,
                        video: e.video,
                        serial: e.serial,
                        url: url.clone(),
                        start,
                        end,
                    });
                }
            }
        }
        out
    }

    /// Every video's display size whose metadata is in, with its box's key, by raw
    /// NodeId. The key names the player (the frames painted under it); with no player,
    /// the element's run.
    pub(crate) fn video_sizes(&self) -> HashMap<usize, (u32, u32, String)> {
        self.elements
            .iter()
            .filter(|(_, e)| e.video && e.state.width > 0 && e.state.height > 0)
            .map(|(n, e)| {
                let key = match &e.stage {
                    Stage::Playing {
                        player: PlayerLink { key: Some(key), .. },
                        ..
                    } => key.clone(),
                    Stage::Mse { key, .. } => key.clone(),
                    _ => format!("{VIDEO_KEY_PREFIX}{n}"),
                };
                (*n, (e.state.width, e.state.height, key))
            })
            .collect()
    }

    /// The host whose clock times `timeupdate` (none: the engine's own).
    pub(crate) fn set_clock(&mut self, backend: Option<Arc<dyn MediaBackend>>) {
        self.clock = backend;
    }

    /// Wall-clock seconds: the host's, else the engine's monotonic clock.
    fn wall(&mut self) -> f64 {
        if let Some(t) = self.clock.as_ref().and_then(|c| c.now()) {
            return t;
        }
        self.epoch
            .get_or_insert_with(std::time::Instant::now)
            .elapsed()
            .as_secs_f64()
    }

    /// `node`'s element, made if new: an element that left the document and came back
    /// takes up its [`Departed`] record (its position is the new load's start
    /// position).
    fn element(&mut self, node: usize, video: bool) -> &mut MediaElement {
        let back = if self.elements.contains_key(&node) {
            None
        } else {
            self.departed.remove(&node)
        };
        let e = self
            .elements
            .entry(node)
            .or_insert_with(|| MediaElement::new(video));
        if let Some(d) = back {
            e.state.seq = d.seq;
            e.play.rate = d.rate;
            e.play.default_rate = d.default_rate;
            e.play.volume = d.volume;
            e.play.muted = d.muted;
            if d.position > 0.0 {
                e.play.default_start = Some(d.position);
                e.state.current_time = d.position;
            }
        }
        e
    }

    fn queue(&mut self, node: usize, kind: &'static str) {
        let state = self.elements[&node].state.json();
        self.events.push(MediaEvent { node, kind, state });
    }

    /// Bring the host in line with `document`: forget elements that left it, and run
    /// the load algorithm for each one whose selected resource changed or whose
    /// `load()` script called (`reload`). `resolve` makes a URL absolute against the
    /// document; `can_play` is `canPlayType`. The fetches the new loads ask for come
    /// from [`MediaElements::take_fetches`].
    pub(crate) fn sync(
        &mut self,
        document: &Document,
        reload: &[usize],
        resolve: &dyn Fn(&str) -> Option<url::Url>,
        can_play: &dyn Fn(&str) -> &'static str,
        attach: &dyn Fn(&str) -> MseAttach,
    ) {
        let mut alive = std::collections::HashSet::new();
        let connected = media_elements(document);
        let in_tree: std::collections::HashSet<usize> =
            connected.iter().map(|n| n.id.raw()).collect();
        // Elements script played or loaded that were never inserted: still made (their
        // node is in the document's table), so they load and play detached.
        let detached: Vec<Rc<Node>> = self
            .elements
            .iter()
            .filter(|(raw, e)| !e.connected && !in_tree.contains(raw))
            .filter_map(|(raw, _)| document.get_node(rustkit_dom::NodeId::new(*raw)))
            .filter(|n| is_tag(n, "video") || is_tag(n, "audio"))
            .collect();
        for node in connected.into_iter().chain(detached) {
            let raw = node.id.raw();
            alive.insert(raw);
            let video = is_tag(&node, "video");
            let selected = Self::select(&node, resolve, can_play);
            let entry = self.element(raw, video);
            entry.video = video;
            entry.connected |= in_tree.contains(&raw);
            entry.play.autoplay = node.get_attribute("autoplay").is_some();
            entry.play.looping = node.get_attribute("loop").is_some();
            // `muted` starts as the element was made (HTML §4.8.11.10): the attribute the
            // parser or a clone gave it, never one script set or removed later (#1766 R1).
            if entry.play.muted.is_none() {
                entry.play.muted = Some(document.default_muted(node.id));
            }
            let same_url = entry.selected.as_ref().map(|s| &s.0) == selected.as_ref().map(|s| &s.0);
            if same_url && entry.serial != 0 && entry.selected != selected && !reload.contains(&raw)
            {
                // Only `preload` changed: no new load (Chrome 148, time_before_metadata).
                // A waiting `preload=none` element that may now load starts its fetch.
                entry.selected = selected.clone();
                let start = matches!(entry.stage, Stage::Idle)
                    && entry.state.network_state == 1
                    && entry.state.error.is_none()
                    && selected.as_ref().is_some_and(|s| s.1 != Preload::None);
                if start {
                    entry.state.network_state = 2;
                    let url = selected.expect("checked").0;
                    self.start_loading(raw, &url);
                }
                continue;
            }
            let changed = entry.selected != selected || entry.serial == 0;
            if !(changed || reload.contains(&raw)) {
                continue;
            }
            if entry.serial == 0 && selected.is_none() {
                // Never had a resource: nothing to announce.
                entry.serial = 1;
                continue;
            }
            let first = entry.serial == 0;
            if first {
                // HTML §4.8.11.5 load step 4: the element's queued media tasks are
                // dropped. Script calls run before the load in a turn, so only a
                // `volume` / `muted` / rate setter made before the element's first
                // load is in the queue (Chrome 148: `video.muted = true` before `src`
                // fires no `volumechange`); `play` / `waiting` stay, as in Chrome,
                // where play() runs after `src` started the load.
                self.events.retain(|ev| {
                    ev.node != raw || !matches!(ev.kind, "volumechange" | "ratechange")
                });
            }
            if !first {
                // A new load (HTML §4.8.11.5 steps 4-7): the element's queued tasks
                // are dropped (Chrome 148, rate_limits: the ratechanges a script made
                // before load() never fire).
                self.events.retain(|ev| ev.node != raw);
            }
            let entry = self.elements.get_mut(&raw).expect("there");
            let had_data = entry.state.ready_state > 0;
            // NETWORK_EMPTY: the element never had a resource (put in the document with no
            // source): the new load fires no `abort`, `emptied` or `timeupdate` (HTML
            // §4.8.11.5 load step 7; Chrome 148, media_mse_cft148 src_object
            // second_element).
            let was_empty = entry.state.network_state == 0;
            let old_source = match &entry.stage {
                Stage::Mse { id, key, .. } => {
                    forget_frame(key);
                    Some(*id)
                }
                _ => None,
            };
            entry.serial += 1;
            entry.selected = selected.clone();
            entry.stage = Stage::Idle;
            // A first load keeps what a play() before it did (Chrome 148: `play` and
            // `waiting` come before `loadstart`); a new resource starts over.
            let (paused, seq, position) = (
                entry.state.paused,
                entry.state.seq,
                entry.state.current_time,
            );
            entry.state = MediaState::initial();
            entry.state.seq = seq;
            if first && entry.play.default_start.is_some() {
                // Back in the document: it reads its old position until the new load
                // seeks there.
                entry.state.current_time = position;
            }
            if first {
                entry.state.paused = paused;
            } else {
                let keep = std::mem::take(&mut entry.play);
                // playbackRate goes back to defaultPlaybackRate.
                let rate = keep.default_rate.or(keep.rate);
                let rate_changed = rate.unwrap_or(1.0) != keep.rate.unwrap_or(1.0);
                entry.play = Playback {
                    rate,
                    default_rate: keep.default_rate,
                    volume: keep.volume,
                    muted: keep.muted,
                    autoplay: keep.autoplay,
                    looping: keep.looping,
                    ..Playback::default()
                };
                // Chrome 148 (rate_limits, pending_play_*): `abort` when the old
                // resource had data, `emptied`, `timeupdate`, `ratechange` when the rate
                // was reset, at NETWORK_NO_SOURCE and paused; a pending play() is
                // rejected at `emptied` (dom.rs). Then the new load's events.
                if !was_empty {
                    entry.state.network_state = 3;
                    // An attached MediaSource is a load under way, which aborts even with
                    // no data yet (Chrome 148, media_mse_cft148 close: `abort` at rs 0).
                    if had_data || old_source.is_some() {
                        self.queue(raw, "abort");
                    }
                    if let Some(source) = old_source {
                        self.detaches.push_back(source);
                        self.queue(raw, MSE_DETACH);
                    }
                    self.queue(raw, "emptied");
                    self.queue(raw, "timeupdate");
                    if rate_changed {
                        self.queue(raw, "ratechange");
                    }
                }
            }
            let entry = self.elements.get_mut(&raw).expect("there");
            let Some((url, mut preload)) = selected else {
                continue;
            };
            if entry.play.wants_data {
                preload = Preload::Auto;
            }
            entry.state.current_src = url.clone();
            if preload == Preload::None {
                // Chrome 148: `loadstart` already at NETWORK_IDLE, then `suspend`.
                entry.state.network_state = 1;
                self.queue(raw, "loadstart");
                self.queue(raw, "suspend");
                continue;
            }
            entry.state.network_state = 2;
            if url.starts_with("blob:") {
                match attach(&url) {
                    MseAttach::Attached(id) => {
                        entry.state.mse = Some(id);
                        entry.stage = Stage::Mse {
                            id,
                            metadata: false,
                            data: false,
                            changed: true,
                            key: mse_video_key(raw),
                            shown: None,
                            decoder: None,
                            audio: None,
                            audio_failed: false,
                            presented: false,
                            source_ended: false,
                            clock: None,
                        };
                        self.queue(raw, "loadstart");
                        continue;
                    }
                    MseAttach::Refused => {
                        self.queue(raw, "loadstart");
                        self.fail(raw, SRC_NOT_SUPPORTED);
                        continue;
                    }
                    MseAttach::NotMse => {}
                }
            }
            match url::Url::parse(&url) {
                Ok(url) => {
                    let source = rustkit_media::avf::MediaSource::new();
                    entry.stage = Stage::Loading {
                        probe: rustkit_media::avf::Probe::start(source.clone()),
                        source,
                        announced: false,
                        url,
                    };
                    self.queue(raw, "loadstart");
                }
                Err(_) => {
                    self.queue(raw, "loadstart");
                    self.fail(raw, SRC_NOT_SUPPORTED);
                }
            }
        }
        // An element that left the document runs the pause steps (HTML §4.8.11.8;
        // Chrome 148, reinsert and pending_play_removed: `timeupdate`, `pause`, a
        // pending play() rejected), then its probe, bytes, fetches and player go. What
        // it needs to come back as it was is kept ([`Departed`]).
        let gone: Vec<usize> = self
            .elements
            .keys()
            .copied()
            .filter(|n| !alive.contains(n))
            .collect();
        for node in gone {
            self.pause(node);
            let e = self.elements.remove(&node).expect("listed");
            if let Stage::Mse { key, .. } = &e.stage {
                forget_frame(key);
            }
            self.departures += 1;
            self.departed.insert(
                node,
                Departed {
                    order: self.departures,
                    seq: e.state.seq,
                    position: e.state.current_time,
                    rate: e.play.rate,
                    default_rate: e.play.default_rate,
                    volume: e.play.volume,
                    muted: e.play.muted,
                },
            );
        }
        self.enforce_autoplay();
        if self.departed.len() > DEPARTED_KEEP {
            let mut order: Vec<(u64, usize)> =
                self.departed.iter().map(|(n, d)| (d.order, *n)).collect();
            order.sort_unstable();
            for (_, node) in &order[..order.len() - DEPARTED_KEEP] {
                self.departed.remove(node);
            }
        }
    }

    /// The element's resource (HTML §4.8.11.5, resource selection): its `src`, else the
    /// first `<source>` child with a `src` whose `type` is empty or one `canPlayType`
    /// does not reject. With the `preload` it loads under.
    fn select(
        node: &Rc<Node>,
        resolve: &dyn Fn(&str) -> Option<url::Url>,
        can_play: &dyn Fn(&str) -> &'static str,
    ) -> Option<(String, Preload)> {
        let preload = Preload::of(node.get_attribute("preload"));
        if let Some(src) = node.get_attribute("src") {
            return resolve(src).map(|u| (u.to_string(), preload));
        }
        node.children().into_iter().find_map(|child| {
            if !is_tag(&child, "source") {
                return None;
            }
            let src = child.get_attribute("src")?;
            if let Some(kind) = child.get_attribute("type") {
                if !kind.trim().is_empty() && can_play(kind).is_empty() {
                    return None;
                }
            }
            resolve(src).map(|u| (u.to_string(), preload))
        })
    }

    fn fail(&mut self, node: usize, code: u16) {
        let Some(e) = self.elements.get_mut(&node) else {
            return;
        };
        // Its probe and bytes go with the stage.
        e.stage = Stage::Done;
        e.state.network_state = 3;
        e.state.error = Some(code);
        let playing = !e.state.paused;
        self.queue(node, "error");
        if playing {
            // Chrome 148 (play_404): `timeupdate` and `pause` follow the `error`, which
            // still reads as playing.
            if let Some(e) = self.elements.get_mut(&node) {
                e.state.paused = true;
            }
            self.queue(node, "timeupdate");
            self.queue(node, "pause");
        }
    }

    /// A ranged fetch came back.
    pub(crate) fn fetched(&mut self, fetched: MediaFetched) {
        if !self.wants_fetch(fetched.node, fetched.serial) {
            return;
        }
        let node = fetched.node;
        let span = match fetched.span {
            Ok(span) => span,
            Err(FetchFailed::NotSupported) => return self.fail(node, SRC_NOT_SUPPORTED),
            Err(FetchFailed::TooLarge | FetchFailed::BadResponse) => {
                return self.fail(node, NETWORK)
            }
        };
        let cap = whole_cap();
        let e = self.elements.get_mut(&node).expect("checked");
        let Some((source, _)) = e.stage.fetching() else {
            return;
        };
        if source.held() as u64 + span.bytes.len() as u64 > cap {
            return self.fail(node, NETWORK);
        }
        source.set_info(span.content_type, span.total);
        source.add(span.start, span.bytes);
        match &mut e.stage {
            Stage::Loading {
                probe, announced, ..
            } => {
                probe.bytes_changed();
                if !std::mem::replace(announced, true) {
                    // Chrome 148: `progress` and `suspend` before the metadata events.
                    e.state.network_state = 1;
                    self.queue(node, "progress");
                    self.queue(node, "suspend");
                }
            }
            Stage::Playing { player, .. } => player.feed.bytes_changed(),
            _ => {}
        }
    }

    /// Poll the probes. Returns whether a video's size changed (its box must be laid
    /// out again). With a `backend`, an element whose metadata came gets a player.
    pub(crate) fn poll(&mut self, backend: Option<&Arc<dyn MediaBackend>>) -> bool {
        let mut resized = false;
        let nodes: Vec<usize> = self
            .elements
            .iter()
            .filter(|(_, e)| matches!(e.stage, Stage::Loading { .. }))
            .map(|(n, _)| *n)
            .collect();
        for node in nodes {
            let e = self.elements.get_mut(&node).expect("listed");
            let Stage::Loading { probe, source, .. } = &mut e.stage else {
                continue;
            };
            let complete = source.complete();
            match probe.poll() {
                rustkit_media::avf::ProbeState::Pending => {}
                rustkit_media::avf::ProbeState::Failed => self.fail(node, SRC_NOT_SUPPORTED),
                rustkit_media::avf::ProbeState::Ready {
                    duration, video, ..
                } => {
                    // With a host, a player reads the same bytes (step 3); without
                    // one, the probe and its bytes go.
                    let stage = std::mem::replace(&mut e.stage, Stage::Done);
                    if let (Some(backend), Stage::Loading { source, url, .. }) = (backend, stage) {
                        let id = rustkit_media::host::next_player_id();
                        let frames = VideoFrames::new();
                        let feed = rustkit_media::avf::Feed::new(source.clone());
                        let mut player = PlayerLink {
                            id,
                            backend: backend.clone(),
                            frames: frames.clone(),
                            feed: feed.clone(),
                            sent: 0,
                            answered: 0,
                            status: ItemStatus::None,
                            key: e.video.then(|| video_key(node, id)),
                            framed: false,
                            ready_at: None,
                        };
                        player.send(Command::Create { player: id, frames });
                        player.send(Command::Load { player: id, feed });
                        if let Some(rate) = e.play.rate {
                            player.send(Command::Rate { player: id, rate });
                        }
                        let volume = if e.muted() {
                            0.0
                        } else {
                            e.play.volume.unwrap_or(1.0)
                        };
                        player.send(Command::Volume { player: id, volume });
                        if !e.state.paused && (e.muted() || self.activated) {
                            player.send(Command::Play { player: id });
                        }
                        e.stage = Stage::Playing {
                            source,
                            url,
                            player,
                        };
                    }
                    e.state.network_state = 1;
                    e.state.ready_state = 1;
                    e.state.duration = Some(duration);
                    e.state.seekable = vec![(0.0, duration)];
                    if complete {
                        e.state.buffered = vec![(0.0, duration)];
                    }
                    let sized = match (e.video, video) {
                        (true, Some((w, h))) if w > 0.0 && h > 0.0 => {
                            e.state.width = w.round() as u32;
                            e.state.height = h.round() as u32;
                            true
                        }
                        _ => false,
                    };
                    // A start position script set before metadata: the element seeks
                    // there now, and reads as seeking from `durationchange` on (Chrome
                    // 148, time_before_metadata).
                    let start = e
                        .play
                        .default_start
                        .take()
                        .filter(|t| *t > 0.0)
                        .map(|t| t.min(duration));
                    if start.is_some() {
                        e.state.seeking = true;
                    }
                    self.queue(node, "durationchange");
                    if sized {
                        resized = true;
                        self.queue(node, "resize");
                    }
                    self.queue(node, "loadedmetadata");
                    if let Some(t) = start {
                        let e = self.elements.get_mut(&node).expect("there");
                        e.play.start_seek = true;
                        self.seek(node, t);
                    } else if complete {
                        // Every byte is in hand: the data is all there.
                        self.become_ready(node);
                    }
                }
            }
        }
        resized
    }
}

impl MediaElements {
    /// One live turn of the host's side (§3.2): drain each player's snapshots and turn
    /// them into the element's state (a failed item is `MEDIA_ERR_DECODE`, a new
    /// presentation size a `resize`), then pull each video's newest frame from its
    /// player's output, here on the engine's thread, and post it for the presenter.
    pub(crate) fn tick_host(&mut self) -> HostTick {
        let mut tick = HostTick::default();
        let nodes: Vec<usize> = self
            .elements
            .iter()
            .filter(|(_, e)| matches!(e.stage, Stage::Playing { .. }))
            .map(|(n, _)| *n)
            .collect();
        for node in nodes {
            let e = self.elements.get_mut(&node).expect("listed");
            let video = e.video;
            let Stage::Playing { player, .. } = &mut e.stage else {
                continue;
            };
            let mut failed = false;
            let mut resized = false;
            let mut last = None;
            for snapshot in player.backend.drain(player.id) {
                last = Some(snapshot.clone());
                player.answered = player.answered.max(snapshot.answered);
                if snapshot.status == ItemStatus::Ready && player.status != ItemStatus::Ready {
                    player.ready_at = Some(std::time::Instant::now());
                }
                player.status = snapshot.status;
                failed |= snapshot.status == ItemStatus::Failed;
                if let (true, Some((w, h))) = (video, snapshot.natural_size) {
                    let (w, h) = (w.round() as u32, h.round() as u32);
                    if w > 0 && h > 0 && (w, h) != (e.state.width, e.state.height) {
                        e.state.width = w;
                        e.state.height = h;
                        resized = true;
                    }
                }
            }
            if failed {
                // The player and its bytes go with the stage.
                self.fail(node, DECODE);
                continue;
            }
            if let Some(key) = &player.key {
                if let Some(frame) = player.frames.pull() {
                    post_frame(key, frame);
                    player.framed = true;
                    tick.new_frames = true;
                }
            }
            let ready = player.status == ItemStatus::Ready;
            if resized {
                tick.resized = true;
                self.queue(node, "resize");
            }
            // The item is ready to play: the data is there (a resource larger than the
            // metadata read reaches HAVE_ENOUGH_DATA here, not at its metadata).
            if ready
                && self.elements[&node].state.ready_state < 4
                && self.elements[&node].play.seek.is_none()
            {
                self.become_ready(node);
            }
            if let Some(snapshot) = last {
                self.playback(node, &snapshot);
            }
        }
        tick
    }

    /// The data is there: HAVE_ENOUGH_DATA, with `loadeddata`, `canplay`, `playing`
    /// (when playing) and `canplaythrough`, then the autoplay (Chrome 148: a muted
    /// autoplay's `play` / `playing` come after `canplaythrough`).
    fn become_ready(&mut self, node: usize) {
        let Some(e) = self.elements.get_mut(&node) else {
            return;
        };
        let before = e.state.ready_state;
        if before >= 4 {
            return;
        }
        e.state.ready_state = 4;
        let playing = !e.state.paused;
        if before < 2 {
            self.queue(node, "loadeddata");
        }
        self.queue(node, "canplay");
        if playing {
            self.queue(node, "playing");
        }
        self.queue(node, "canplaythrough");
        let e = self.elements.get_mut(&node).expect("there");
        if e.play.autoplay && e.state.paused && !e.play.autoplay_tried {
            e.play.autoplay_tried = true;
            // The autoplay policy (web_media.rs): muted, or after a user activation.
            if e.muted() || self.activated {
                self.play(node);
            }
        }
    }

    /// Run the playback calls script made, in order (M1.4). `activated`: the document
    /// has had a user activation (sticky), for `autoplay`.
    pub(crate) fn apply_calls(&mut self, calls: Vec<(usize, MediaCall)>, activated: bool) {
        self.activated = activated;
        for (node, call) in calls {
            let e = self.element(node, false);
            e.state.seq += 1;
            match call {
                MediaCall::Play(muted) => {
                    e.play.muted.get_or_insert(muted);
                    if e.muted() || self.activated {
                        self.play(node);
                    } else {
                        // Script's check let it through but the engine's state says it
                        // would be audible with no activation: it runs as a play() the
                        // policy then pauses, so a pending promise is rejected.
                        self.refuse_play(node);
                    }
                }
                MediaCall::Pause => self.pause(node),
                MediaCall::Seek(t) => self.seek(node, t),
                MediaCall::Rate(rate) => {
                    e.play.rate = Some(rate);
                    if rate.is_finite() {
                        self.send(node, |player| Command::Rate { player, rate });
                    }
                }
                MediaCall::DefaultRate(rate) => e.play.default_rate = Some(rate),
                MediaCall::Volume(volume, muted) => {
                    e.play.muted = Some(muted);
                    if !muted {
                        e.play.volume = Some(volume);
                    }
                    let volume = if muted { 0.0 } else { volume };
                    // An unmute the policy refuses: the player pauses before it hears
                    // the volume, so it is never audible (#1766 R1 nit). The pause steps
                    // (events) follow the `volumechange`.
                    let refused = !muted && !e.state.paused && !self.activated;
                    if refused {
                        self.send(node, |player| Command::Pause { player });
                    }
                    self.send(node, |player| Command::Volume { player, volume });
                }
                MediaCall::Event(kind) => {
                    self.queue(node, kind);
                    // The autoplay policy (desktop Chrome's, as play()'s): unmuting a
                    // playing element with no user activation pauses it, after its
                    // `volumechange`.
                    let e = &self.elements[&node];
                    if kind == "volumechange" && !e.state.paused && !e.muted() && !self.activated {
                        self.pause(node);
                    }
                }
            }
            if let Some(e) = self.elements.get_mut(&node) {
                e.play.dirty = true;
            }
        }
        self.enforce_autoplay();
    }

    /// The autoplay policy, held by the engine (desktop Chrome's: muted, or a sticky
    /// user activation): any element playing audibly without either is paused. Runs
    /// after script's calls and after each sync, so no path (a muted attribute, a
    /// volume, a load) leaves one audible (#1766 R1).
    fn enforce_autoplay(&mut self) {
        if self.activated {
            return;
        }
        let audible: Vec<usize> = self
            .elements
            .iter()
            .filter(|(_, e)| !e.state.paused && !e.muted())
            .map(|(n, _)| *n)
            .collect();
        for node in audible {
            self.pause(node);
        }
    }

    /// A play() the policy refuses in the engine: `play`, then the pause steps
    /// (`timeupdate`, `pause`), with no Play to the host.
    fn refuse_play(&mut self, node: usize) {
        let Some(e) = self.elements.get_mut(&node) else {
            return;
        };
        if !e.state.paused {
            return;
        }
        e.state.paused = false;
        self.queue(node, "play");
        self.pause(node);
    }

    /// `node`'s player, if it has one: send it `command`.
    fn send(&mut self, node: usize, command: impl FnOnce(PlayerId) -> Command) {
        if let Some(MediaElement {
            stage: Stage::Playing { player, .. },
            ..
        }) = self.elements.get_mut(&node)
        {
            let id = player.id;
            player.send(command(id));
        }
    }

    /// HTML §4.8.11.8 `play()`, as Chrome 148 orders its events.
    fn play(&mut self, node: usize) {
        let Some(e) = self.elements.get_mut(&node) else {
            return;
        };
        e.play.wants_data = true;
        // No data yet: the load starts now (`preload=none` waiting, or not started).
        if matches!(e.stage, Stage::Idle) && e.state.network_state < 2 && e.state.error.is_none() {
            e.state.network_state = 2;
            if e.serial > 0 {
                if let Some((url, _)) = e.selected.clone() {
                    self.start_loading(node, &url);
                }
            }
        }
        let e = self.elements.get_mut(&node).expect("there");
        if e.state.ended && !e.play.looping {
            // Played to the end: play() starts over.
            self.seek(node, 0.0);
        }
        let e = self.elements.get_mut(&node).expect("there");
        if !e.state.paused {
            return;
        }
        e.state.paused = false;
        e.state.ended = false;
        let now = self.wall();
        let e = self.elements.get_mut(&node).expect("there");
        e.play.last_update = now;
        let ready = e.state.ready_state >= 3 && e.play.seek.is_none();
        self.queue(node, "play");
        self.queue(node, if ready { "playing" } else { "waiting" });
        self.send(node, |player| Command::Play { player });
    }

    /// The load algorithm's fetch, started by `play()` for an element that waited
    /// (`preload=none`): no new `loadstart` (Chrome 148, play_before_data).
    fn start_loading(&mut self, node: usize, url: &str) {
        let Some(e) = self.elements.get_mut(&node) else {
            return;
        };
        match url::Url::parse(url) {
            Ok(url) => {
                let source = rustkit_media::avf::MediaSource::new();
                e.stage = Stage::Loading {
                    probe: rustkit_media::avf::Probe::start(source.clone()),
                    source,
                    announced: false,
                    url,
                };
            }
            Err(_) => self.fail(node, SRC_NOT_SUPPORTED),
        }
    }

    /// HTML §4.8.11.8 `pause()`: `timeupdate`, then `pause`.
    fn pause(&mut self, node: usize) {
        let Some(e) = self.elements.get_mut(&node) else {
            return;
        };
        e.play.wants_data = true;
        if e.state.paused {
            return;
        }
        e.state.paused = true;
        self.queue(node, "timeupdate");
        self.queue(node, "pause");
        self.send(node, |player| Command::Pause { player });
    }

    /// A `currentTime` write (HTML §4.8.11.9): before metadata nothing seeks; after,
    /// `seeking` at HAVE_METADATA (and `waiting` while playing) now, and the rest when
    /// the host's seek completes.
    fn seek(&mut self, node: usize, time: f64) {
        let Some(e) = self.elements.get_mut(&node) else {
            return;
        };
        if !time.is_finite() {
            return;
        }
        if e.state.ready_state == 0 {
            // Before metadata: the default playback start position (Chrome 148,
            // time_before_metadata), sought once metadata is in.
            let time = time.max(0.0);
            e.play.default_start = Some(time);
            e.state.current_time = time;
            e.play.dirty = true;
            return;
        }
        let mut end = e.state.duration.unwrap_or(f64::INFINITY);
        let mse = matches!(e.stage, Stage::Mse { .. });
        if mse && end.is_infinite() {
            // MSE §2.4.4 seekable: with an infinite duration, [0, the highest buffered
            // end] (Chrome 148 seek: 3.55 is clamped to 2.0201).
            end = e.state.buffered.iter().map(|r| r.1).fold(0.0, f64::max);
        }
        let time = time.clamp(0.0, end.max(0.0));
        if e.play.seek.is_none() {
            e.play.ready_before_seek = e.state.ready_state;
        }
        e.state.seeking = true;
        e.state.ended = false;
        e.state.current_time = time;
        e.state.ready_state = 1;
        e.play.seeks_sent += 1;
        e.play.seek = Some((time, e.play.seeks_sent));
        let playing = !e.state.paused;
        let hosted = matches!(e.stage, Stage::Playing { .. });
        self.queue(node, "seeking");
        if playing {
            self.queue(node, "waiting");
        }
        if hosted {
            self.send(node, |player| Command::Seek { player, time });
        } else if mse {
            // Completed by the MediaSource's status once its target is buffered.
            if let Some(MediaElement {
                stage: Stage::Mse { changed, clock, .. },
                ..
            }) = self.elements.get_mut(&node)
            {
                *changed = true;
                *clock = None;
            }
        } else {
            // No player to seek (metadata only): the position is there at once.
            self.seeked(node);
        }
    }

    /// The seek completed: `timeupdate`, `seeked`, then the data is there again.
    fn seeked(&mut self, node: usize) {
        let Some(e) = self.elements.get_mut(&node) else {
            return;
        };
        e.play.seek = None;
        e.state.seeking = false;
        // The seek to the start position, with the item ready: the data is there with
        // it (Chrome 148, time_before_metadata: `timeupdate` and `seeked` at
        // HAVE_ENOUGH_DATA, then `loadeddata`).
        let start = std::mem::take(&mut e.play.start_seek);
        let ready =
            matches!(&e.stage, Stage::Playing { player, .. } if player.status == ItemStatus::Ready);
        let back = if start && ready {
            4
        } else {
            e.play.ready_before_seek.max(1)
        };
        let playing = !e.state.paused;
        // Chrome 148: `timeupdate` and `seeked` already read the readyState it returns to.
        e.state.ready_state = back;
        let now = self.wall();
        self.elements
            .get_mut(&node)
            .expect("there")
            .play
            .last_update = now;
        self.queue(node, "timeupdate");
        self.queue(node, "seeked");
        if start && ready {
            self.queue(node, "loadeddata");
        }
        if back >= 3 {
            self.queue(node, "canplay");
            if playing {
                self.queue(node, "playing");
            }
        }
        if back >= 4 {
            self.queue(node, "canplaythrough");
        }
    }

    /// One snapshot's worth of playback: a completed seek, the position, `timeupdate`
    /// every 250 ms of media time, a stall, and the end (or the loop).
    fn playback(&mut self, node: usize, snapshot: &rustkit_media::host::Snapshot) {
        let Some(e) = self.elements.get_mut(&node) else {
            return;
        };
        if let Some((_, target)) = e.play.seek {
            if snapshot.seeks >= target {
                self.seeked(node);
            }
            return;
        }
        if e.state.paused {
            return;
        }
        // While playing the position is the player's.
        if (snapshot.current_time - e.state.current_time).abs() > 1e-9 {
            e.state.current_time = snapshot.current_time;
            e.play.dirty = true;
        }
        if snapshot.ended {
            if e.play.looping {
                // Chrome 148 (loop): a seek to 0, and playing on (the player stopped
                // at the end).
                self.seek(node, 0.0);
                self.send(node, |player| Command::Play { player });
                return;
            }
            if let Some(d) = e.state.duration {
                e.state.current_time = d;
            }
            e.state.paused = true;
            e.state.ended = true;
            self.queue(node, "timeupdate");
            self.queue(node, "pause");
            self.queue(node, "ended");
            self.send(node, |player| Command::Pause { player });
            return;
        }
        if snapshot.waiting && !e.play.stalled && e.state.ready_state >= 3 {
            e.play.stalled = true;
            e.state.ready_state = 2;
            self.queue(node, "waiting");
            return;
        }
        if !snapshot.waiting && e.play.stalled {
            e.play.stalled = false;
            e.state.ready_state = 4;
            self.queue(node, "canplay");
            self.queue(node, "playing");
        }
        let now = self.wall();
        let e = self.elements.get_mut(&node).expect("there");
        if now - e.play.last_update >= TIMEUPDATE_EVERY {
            e.play.last_update = now;
            self.queue(node, "timeupdate");
        }
    }

    /// The elements whose state changed with no event this turn: their state, to push
    /// with no event (a playing element's `currentTime`).
    pub(crate) fn take_quiet_states(&mut self) -> Vec<(usize, String)> {
        let fired: std::collections::HashSet<usize> = self.events.iter().map(|e| e.node).collect();
        self.elements
            .iter_mut()
            .filter_map(|(node, e)| {
                let dirty = std::mem::take(&mut e.play.dirty);
                (dirty && !fired.contains(node)).then(|| (*node, e.state.json()))
            })
            .collect()
    }
}

/// `script_net::settle_live` over fetches kept with their element and run: the ones
/// that finished within `slice` (or at once), removed and returned.
pub(crate) async fn settle_keyed<T>(
    in_flight: &mut Vec<(usize, u64, crate::script_net::LiveFuture<T>)>,
    slice: std::time::Duration,
) -> Vec<T> {
    let mut done = Vec::new();
    if in_flight.is_empty() {
        return done;
    }
    let pause = tokio::time::sleep(slice);
    tokio::pin!(pause);
    std::future::poll_fn(|cx| {
        let mut i = 0;
        while i < in_flight.len() {
            match std::future::Future::poll(in_flight[i].2.as_mut(), cx) {
                std::task::Poll::Ready(outcome) => {
                    drop(in_flight.remove(i));
                    done.push(outcome);
                }
                std::task::Poll::Pending => i += 1,
            }
        }
        if !done.is_empty() {
            return std::task::Poll::Ready(());
        }
        std::future::Future::poll(pause.as_mut(), cx)
    })
    .await;
    done
}

/// `canPlayType` (HTML §4.8.11.3) from AVFoundation: `"probably"` for a type with
/// `codecs` AVFoundation plays, `"maybe"` for a container type it plays, `""`
/// otherwise. Chrome 148's answers for the pinned strings are in
/// `docs/diagnostics/2026-11-18/media_codecs_cft148.json`; RustKit differs where
/// AVFoundation does (WebM / VP9), and for HLS (`application/vnd.apple.mpegurl`),
/// which the owner kept out of Milestone 1.
pub(crate) fn can_play_type(mime: &str) -> &'static str {
    let mime = mime.trim();
    let essence = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if essence.is_empty()
        || essence.contains("mpegurl")
        || !rustkit_media::avf::is_playable_extended_mime_type(mime)
    {
        return "";
    }
    if mime.to_ascii_lowercase().contains("codecs=") {
        "probably"
    } else {
        "maybe"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #1344 delta R1: a hostile `Content-Range` near u64::MAX is a bad response, not
    /// an overflow.
    #[test]
    fn a_content_range_that_overflows_is_a_bad_response() {
        let max = u64::MAX;
        let bad = |status, range: &str, len, asked| {
            matches!(
                span_of(status, Some(range), len, asked),
                Err(FetchFailed::BadResponse)
            )
        };
        assert!(
            bad(
                206,
                &format!("bytes {}-{}/{}", max - 2, max, max),
                16,
                max - 2
            ),
            "first + len overflows"
        );
        assert!(
            bad(206, &format!("bytes {}-{}/{}", max, max, max), 1, max),
            "first + len overflows"
        );
        assert!(
            bad(
                206,
                &format!("bytes 0-99/{}", 18_446_744_073_709_551_616u128),
                100,
                0
            ),
            "total past u64"
        );
        assert!(bad(206, "bytes 0-99/50", 100, 0), "past its total");
        assert!(
            bad(206, "bytes 100-199/1000", 100, 0),
            "not where it was asked"
        );
        assert!(bad(206, "bytes x-199/1000", 100, 0), "unreadable");
        assert!(
            matches!(span_of(206, None, 100, 0), Err(FetchFailed::BadResponse)),
            "no Content-Range"
        );
        assert!(matches!(
            span_of(206, Some("bytes 0-99/1000"), 100, 0),
            Ok((0, 1000))
        ));
        assert!(matches!(span_of(200, None, 1234, 0), Ok((0, 1234))));
        assert!(matches!(
            span_of(404, None, 0, 0),
            Err(FetchFailed::NotSupported)
        ));
    }

    #[test]
    fn preload_reads_as_chrome() {
        assert_eq!(Preload::of(None), Preload::Metadata);
        assert_eq!(Preload::of(Some("")), Preload::Auto);
        assert_eq!(Preload::of(Some("AUTO")), Preload::Auto);
        assert_eq!(Preload::of(Some("none")), Preload::None);
        assert_eq!(Preload::of(Some("bogus")), Preload::Metadata);
    }
}
