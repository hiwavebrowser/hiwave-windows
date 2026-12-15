//! The host side of HTMLMediaElement (MEDIA-AVF M1.2, `docs/design/MEDIA_AVF.md` §3.5).
//!
//! The element's state lives in the engine, which pushes it with each event it fires
//! ([`crate::DomBindings::fire_media_event`]; the getters are in dom.rs). Script reaches
//! the engine through one host function, `__rk.mediaCall(gen, id, op, ...)`:
//! - `load`: the element asks to run its load algorithm again; the engine takes the
//!   requests with [`crate::DomBindings::take_media_loads`].
//! - `canPlayType`: answered by the engine's [`MediaCanPlay`] (AVFoundation's), `""`
//!   without one.
//! - `mseType`: `MediaSource.isTypeSupported` (web_mse.js), yes only to what RustKit
//!   demuxes and decodes ([`mse_type_supported`]).
//! - `mseNew`, `mseAdd`, `mseDrop`, `mseEvict`, `mseOffset`, `mseMode`, `mseAppend`,
//!   `mseRemove`, `mseReset`, `mseBuffered`:
//!   a MediaSource's SourceBuffers ([`rustkit_media::mse::SourceBuffer`]) for web_mse.js.
//!   A MediaSource's buffers live while script holds the native handle
//!   `__rustkit_mse_handle(id)` made for it ([`SourceGuard`]).
//! - `defaultMuted`: whether the element was made with a `muted` attribute (its `muted`
//!   starts true; rustkit-dom `Document::default_muted`).
//! - M1.4: `play` (answers `"ok"`, `"blocked"` by the autoplay policy, or `"none"` when
//!   the engine has no player host), `pause`, `seek`, `rate`, `volume` and `event`
//!   (`volumechange` / `ratechange`, fired at the engine's turn): queued in
//!   call order for the engine ([`crate::DomBindings::take_media_calls`]), which runs
//!   them at its next turn and fires their events.
//!
//! The autoplay policy is desktop Chrome's (`document-user-activation-required`): a
//! muted element plays, an unmuted one only once the document has had a user
//! activation (sticky: [`MediaStore::activated`]).

use crate::dom::{DomHost, SharedDomHost};
use rustkit_js::{JsError, JsRuntime, JsValue};
use rustkit_media::mse;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

/// `canPlayType`'s answer for a MIME type: `""`, `"maybe"` or `"probably"`.
pub type MediaCanPlay = Box<dyn Fn(&str) -> &'static str>;

/// A playback call script made on a media element (M1.4).
#[derive(Clone, Debug, PartialEq)]
pub enum MediaCall {
    /// `play()`, with whether the element is muted as script reads it: the engine
    /// holds the autoplay policy too (#1766 R1).
    Play(bool),
    Pause,
    /// `currentTime = t`.
    Seek(f64),
    /// `playbackRate = r`.
    Rate(f64),
    /// `defaultPlaybackRate = r`: what the load algorithm sets `playbackRate` back to.
    DefaultRate(f64),
    /// The output volume: `volume`, or 0 when muted; and `muted`.
    Volume(f64, bool),
    /// Fire `volumechange` or `ratechange` at the engine's next turn (after the
    /// script, as Chrome does).
    Event(&'static str),
}

#[derive(Default)]
pub(crate) struct MediaStore {
    /// Elements (raw NodeIds) whose `load()` script called, in call order.
    pub(crate) loads: Vec<usize>,
    pub(crate) can_play: Option<MediaCanPlay>,
    /// Each live MediaSource's SourceBuffers, by the id `mseNew` gave it; a removed buffer
    /// leaves `None` so the others keep their index.
    sources: HashMap<u32, Vec<Option<mse::SourceBuffer>>>,
    next_source: u32,
    /// Playback calls, in call order, by element.
    pub(crate) calls: Vec<(usize, MediaCall)>,
    /// The engine has a player host: media can play.
    pub(crate) playback: bool,
    /// The document has had a user activation (sticky activation, HTML §6.4.1).
    pub(crate) activated: bool,
}

impl MediaStore {
    /// The bytes every live MediaSource's buffers hold, and how many MediaSources there are.
    #[cfg(test)]
    pub(crate) fn mse_held(&self) -> (usize, usize) {
        let bytes = self
            .sources
            .values()
            .flatten()
            .flatten()
            .map(mse::SourceBuffer::held_bytes)
            .sum();
        (bytes, self.sources.len())
    }

    /// `f` over MediaSource `id`'s audio: the codec the frames were coded with and the
    /// coded frames starting in [from, to), up to an audio quality switch
    /// ([`mse::SourceBuffer::audio_run`]), from its first buffer with an audio track.
    pub(crate) fn with_mse_audio<R>(
        &self,
        id: u32,
        from: f64,
        to: f64,
        f: impl FnOnce(&rustkit_media::fmp4::Codec, &[&mse::CodedFrame]) -> R,
    ) -> Option<R> {
        let buffer = self
            .sources
            .get(&id)?
            .iter()
            .flatten()
            .find(|b| b.codec(false).is_some())?;
        let (codec, frames) = buffer.audio_run(from, to)?;
        Some(f(codec, &frames))
    }

    /// `f` over MediaSource `id`'s video at `t`: the shown frame's codec, the coded frames to decode
    /// (decode order) and the shown frame's presentation time
    /// ([`mse::SourceBuffer::video_run`]), from its first buffer with a video track.
    pub(crate) fn with_mse_video<R>(
        &self,
        id: u32,
        t: f64,
        f: impl FnOnce(&rustkit_media::fmp4::Codec, &[&mse::CodedFrame], f64) -> R,
    ) -> Option<R> {
        let buffer = self
            .sources
            .get(&id)?
            .iter()
            .flatten()
            .find(|b| b.codec(true).is_some())?;
        // The shown frame's own configuration, not the latest init segment's (a frame
        // buffered before a quality switch decodes with the configuration it was coded with).
        let (codec, frames, shown) = buffer.video_run(t)?;
        Some(f(codec, &frames, shown))
    }

    fn buffer(&mut self, args: &[JsValue]) -> Option<&mut mse::SourceBuffer> {
        let id = num(args, 3)? as u32;
        let i = num(args, 4)? as usize;
        self.sources.get_mut(&id)?.get_mut(i)?.as_mut()
    }
}

/// Frees a MediaSource's buffers when script lets go of it.
struct SourceGuard(Weak<RefCell<MediaStore>>, u32);

impl Drop for SourceGuard {
    fn drop(&mut self) {
        if let Some(store) = self.0.upgrade() {
            if let Ok(mut store) = store.try_borrow_mut() {
                store.sources.remove(&self.1);
            }
        }
    }
}

fn num(args: &[JsValue], i: usize) -> Option<f64> {
    match args.get(i) {
        Some(JsValue::Number(n)) => Some(*n),
        _ => None,
    }
}

/// `[[start, end], ...]` as JSON; an infinite end is `null`.
fn spans_json(spans: &[mse::Span]) -> String {
    let f = |x: f64| {
        if x.is_finite() {
            x.to_string()
        } else {
            "null".into()
        }
    };
    let parts: Vec<String> = spans
        .iter()
        .map(|(a, b)| format!("[{},{}]", f(*a), f(*b)))
        .collect();
    format!("[{}]", parts.join(","))
}

/// The MediaSource ops of `__rk.mediaCall` (arguments from index 3).
fn mse_call(store: &mut MediaStore, op: &str, args: &[JsValue]) -> JsValue {
    match op {
        "mseNew" => {
            store.next_source += 1;
            let id = store.next_source;
            store.sources.insert(id, Vec::new());
            JsValue::Number(id as f64)
        }
        // `(id)`: the new buffer's index.
        "mseAdd" => {
            let Some(list) = num(args, 3).and_then(|id| store.sources.get_mut(&(id as u32))) else {
                return JsValue::Undefined;
            };
            list.push(Some(mse::SourceBuffer::new()));
            JsValue::Number((list.len() - 1) as f64)
        }
        // `(id, index)`.
        "mseDrop" => {
            if let (Some(id), Some(i)) = (num(args, 3), num(args, 4)) {
                if let Some(slot) = store
                    .sources
                    .get_mut(&(id as u32))
                    .and_then(|l| l.get_mut(i as usize))
                {
                    *slot = None;
                }
            }
            JsValue::Undefined
        }
        // `(id, index, offset)`: script set timestampOffset (in sequence mode, also
        // where the next media segment starts).
        "mseOffset" => {
            let offset = num(args, 5).unwrap_or(0.0);
            if let Some(sb) = store.buffer(args) {
                sb.set_timestamp_offset(offset);
            }
            JsValue::Undefined
        }
        // `(id, index, sequence)`: script set `mode`.
        "mseMode" => {
            let sequence = matches!(args.get(5), Some(JsValue::Boolean(true)));
            if let Some(sb) = store.buffer(args) {
                sb.set_mode(sequence);
            }
            JsValue::Undefined
        }
        // `(id, index, windowStart, windowEnd, bytes)`, the bytes as a binary string
        // (`__rk.binaryDecode`): `{"init": bool, "duration": n|null, "offset": n}` as
        // JSON (the offset now, which sequence mode moves), or `null` when the bytes do
        // not parse (the append error algorithm).
        "mseAppend" => {
            let (start, end) = (
                num(args, 5).unwrap_or(0.0),
                num(args, 6).unwrap_or(f64::INFINITY),
            );
            let bytes: Vec<u8> = match args.get(7) {
                Some(JsValue::String(s)) => s.chars().map(|c| c as u32 as u8).collect(),
                _ => Vec::new(),
            };
            let Some(sb) = store.buffer(args) else {
                return JsValue::Null;
            };
            sb.append_window = start..end;
            let result = sb.append(&bytes);
            // MEDIA trace (RUST_LOG=media_trace=debug): what each append brought.
            tracing::debug!(
                target: "media_trace",
                source = num(args, 3).unwrap_or(-1.0),
                buffer = num(args, 4).unwrap_or(-1.0),
                bytes = bytes.len(),
                ok = result.is_ok(),
                init = result.as_ref().is_ok_and(|d| d.init.is_some()),
                frames = result.as_ref().map_or(0, |d| d.frames),
                buffered = ?sb.buffered(false),
                "mse append"
            );
            match result {
                Ok(done) => {
                    let duration = done.init.and_then(|i| i.duration).filter(|d| d.is_finite());
                    // The video size an init segment gives (the element's `resize`).
                    let video = done.init.and_then(|i| i.video);
                    JsValue::String(format!(
                        "{{\"init\":{},\"duration\":{},\"offset\":{},\"video\":{}}}",
                        done.init.is_some(),
                        duration.map_or("null".into(), |d| d.to_string()),
                        sb.timestamp_offset,
                        video.map_or("null".into(), |(w, h)| format!("[{w},{h}]"))
                    ))
                }
                Err(_) => {
                    sb.reset_parser();
                    JsValue::Null
                }
            }
        }
        // `(id, index, now, bytes)`: coded frame eviction before an append of `bytes`
        // bytes with the element at `now`; false when there is no room.
        "mseEvict" => {
            let (now, bytes) = (num(args, 5).unwrap_or(0.0), num(args, 6).unwrap_or(0.0));
            match store.buffer(args) {
                Some(sb) => JsValue::Boolean(sb.evict(now, bytes as usize)),
                None => JsValue::Boolean(true),
            }
        }
        // `(id, index, start, end)`.
        "mseRemove" => {
            let (start, end) = (num(args, 5).unwrap_or(0.0), num(args, 6).unwrap_or(0.0));
            if let Some(sb) = store.buffer(args) {
                sb.remove(start, end);
            }
            JsValue::Undefined
        }
        // `(id, index)`: abort()'s reset parser state.
        "mseReset" => {
            if let Some(sb) = store.buffer(args) {
                sb.reset_parser();
            }
            JsValue::Undefined
        }
        // `(id, index, ended)`: one buffer's ranges; index -1 for the MediaSource's
        // (the intersection of its buffers'), which also answers the highest end as the
        // last element's end when `ended`.
        // `(id)`: the highest presentation timestamp held across its buffers.
        "mseHighestPts" => {
            let Some(list) = num(args, 3).and_then(|id| store.sources.get(&(id as u32))) else {
                return JsValue::Number(0.0);
            };
            JsValue::Number(
                list.iter()
                    .flatten()
                    .map(|sb| sb.highest_pts())
                    .fold(0.0, f64::max),
            )
        }
        "mseBuffered" => {
            let ended = matches!(args.get(5), Some(JsValue::Boolean(true)));
            let Some(id) = num(args, 3) else {
                return JsValue::Undefined;
            };
            let Some(list) = store.sources.get(&(id as u32)) else {
                return JsValue::Undefined;
            };
            let i = num(args, 4).unwrap_or(-1.0);
            let spans = if i < 0.0 {
                let all: Vec<&mse::SourceBuffer> = list.iter().flatten().collect();
                mse::buffered(&all, ended)
            } else {
                match list.get(i as usize) {
                    Some(Some(sb)) => sb.buffered(ended),
                    _ => Vec::new(),
                }
            };
            JsValue::String(spans_json(&spans))
        }
        _ => JsValue::Undefined,
    }
}

pub(crate) type SharedMedia = Rc<RefCell<MediaStore>>;

pub(crate) fn install(
    runtime: &mut JsRuntime,
    store: &SharedMedia,
    host: &SharedDomHost,
) -> Result<(), JsError> {
    let (s, h) = (store.clone(), host.clone());
    runtime.register_host_function_by_op(
        "__rustkit_media",
        4,
        2,
        Box::new(move |args| {
            let op = match args.get(2) {
                Some(JsValue::String(op)) => op.as_str(),
                _ => return JsValue::Undefined,
            };
            match op {
                "load" => {
                    if let Some(node) = DomHost::node_of(&h, args) {
                        s.borrow_mut().loads.push(node);
                    }
                    JsValue::Undefined
                }
                "play" | "pause" | "seek" | "rate" | "defaultRate" | "volume" | "event" => {
                    let Some(node) = DomHost::node_of(&h, args) else {
                        return JsValue::Undefined;
                    };
                    let num = |i: usize| match args.get(i) {
                        Some(JsValue::Number(n)) => *n,
                        _ => f64::NAN,
                    };
                    let flag = |i: usize| matches!(args.get(i), Some(JsValue::Boolean(true)));
                    let mut store = s.borrow_mut();
                    let call = match op {
                        "play" => {
                            // args[4]: attached to a MediaSource (played on the engine's
                            // own clock, no player host needed).
                            if !store.playback && !flag(4) {
                                return JsValue::String("none".into());
                            }
                            // args[3]: the element is muted.
                            if !flag(3) && !store.activated {
                                return JsValue::String("blocked".into());
                            }
                            MediaCall::Play(flag(3))
                        }
                        "pause" => MediaCall::Pause,
                        "seek" => MediaCall::Seek(num(3)),
                        "rate" => MediaCall::Rate(num(3)),
                        "defaultRate" => MediaCall::DefaultRate(num(3)),
                        "volume" => MediaCall::Volume(num(3), flag(4)),
                        _ => match args.get(3) {
                            Some(JsValue::String(e)) if e.as_str() == "volumechange" => {
                                MediaCall::Event("volumechange")
                            }
                            Some(JsValue::String(e)) if e.as_str() == "ratechange" => {
                                MediaCall::Event("ratechange")
                            }
                            _ => return JsValue::Undefined,
                        },
                    };
                    store.calls.push((node, call));
                    JsValue::String("ok".into())
                }
                "defaultMuted" => JsValue::Boolean(
                    DomHost::node_of(&h, args).is_some_and(|node| h.borrow().default_muted(node)),
                ),
                "canPlayType" => {
                    let mime = match args.get(3) {
                        Some(JsValue::String(t)) => t.as_str(),
                        _ => "",
                    };
                    let answer = s.borrow().can_play.as_ref().map_or("", |f| f(mime));
                    JsValue::String(answer.into())
                }
                "mseType" => {
                    let mime = match args.get(3) {
                        Some(JsValue::String(t)) => t.as_str(),
                        _ => "",
                    };
                    let store = s.borrow();
                    let yes = store
                        .can_play
                        .as_ref()
                        .is_some_and(|f| mse_type_supported(mime, f));
                    tracing::debug!(target: "media_trace", mime, yes, "isTypeSupported");
                    JsValue::Boolean(yes)
                }
                op if op.starts_with("mse") => mse_call(&mut s.borrow_mut(), op, args),
                _ => JsValue::Undefined,
            }
        }),
    )?;
    // `__rustkit_mse_handle(id)`: the native handle a MediaSource keeps (web_mse.js takes
    // it off the global before any page script runs).
    let weak = Rc::downgrade(store);
    runtime.register_handle_function(
        "__rustkit_mse_handle",
        1,
        Box::new(move |args| {
            let id = num(args, 0)? as u32;
            Some(Box::new(SourceGuard(weak.clone(), id)))
        }),
    )?;
    runtime.evaluate_with_host(
        "__rk.mediaCall = globalThis.__rustkit_media; delete globalThis.__rustkit_media;",
    )?;
    // MediaSource, SourceBuffer, SourceBufferList, navigator.mediaCapabilities.
    runtime.install_with_host(include_str!("web_mse.js"))?;
    Ok(())
}

/// `MediaSource.isTypeSupported(mime)`: fragmented MP4 whose every codec RustKit
/// demuxes (rustkit_media::fmp4) and decodes: H.264 (`avc1` / `avc3`), AAC-LC and HE-AAC
/// (`mp4a.40.2` / `.5` / `.29`), and HEVC (`hvc1` / `hev1`) when the engine's decoder
/// plays it. A type without codecs is not supported (as in Chrome). Other parameters
/// (width, framerate, channels) do not change the answer (as in Chrome).
pub(crate) fn mse_type_supported(mime: &str, can_play: &MediaCanPlay) -> bool {
    let lower = mime.trim().to_ascii_lowercase();
    let mut parts = lower.split(';');
    let container = parts.next().unwrap_or("").trim();
    if container != "video/mp4" && container != "audio/mp4" {
        return false;
    }
    let Some(codecs) = parts.find_map(|p| p.trim().strip_prefix("codecs=").map(str::to_owned))
    else {
        return false;
    };
    let codecs: Vec<&str> = codecs
        .trim_matches('"')
        .split(',')
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .collect();
    if codecs.is_empty() {
        return false;
    }
    let one = |c: &str| !can_play(&format!("{container}; codecs=\"{c}\"")).is_empty();
    let ours = codecs.iter().all(|c| {
        if let Some(p) = c.strip_prefix("avc1.").or_else(|| c.strip_prefix("avc3.")) {
            p.len() == 6 && p.bytes().all(|b| b.is_ascii_hexdigit())
        } else if c.starts_with("hvc1.") || c.starts_with("hev1.") {
            one(c)
        } else {
            matches!(
                *c,
                "mp4a.40.2" | "mp4a.40.02" | "mp4a.40.5" | "mp4a.40.05" | "mp4a.40.29"
            )
        }
    });
    ours && !can_play(&format!("{container}; codecs=\"{}\"", codecs.join(","))).is_empty()
}
