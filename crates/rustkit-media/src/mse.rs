//! MediaSource's coded-frame state machine (MEDIA-AVF Milestone 2, `docs/design/MEDIA_AVF.md`
//! §4.2): what a SourceBuffer holds after appends and removes, and the `buffered` ranges
//! script reads. Pure: no OS calls and no clock, so every rule is unit-tested against
//! Chrome 148's receipt (`docs/diagnostics/2026-12-07/media_mse_cft148.json`).
//!
//! The rules Chrome's numbers show, and this follows:
//! - A media segment (one `moof` and its `mdat`) is a coded frame group. Every track's
//!   range for the group starts at the group's earliest frame, so a track whose first
//!   frame comes a little later (H.264 behind its AAC priming) still starts at the
//!   group start.
//! - Times are `(sample time - first edit) / timescale + timestampOffset`. Frames
//!   outside the append window are dropped. An audio frame straddling its start is
//!   trimmed to it.
//! - `remove(start, end)` drops each track's frames that start in `[start, end)`, and
//!   for video the frames after them up to the next random access point.
//! - A buffer's `buffered` is the intersection of its tracks' ranges. A MediaSource's is
//!   the intersection of its buffers'. Once ended, each last range runs to the highest
//!   end time.

use crate::fmp4::{self, Codec, TrackKind};
use std::ops::Range;

/// A time range, in seconds.
pub type Span = (f64, f64);

/// One coded frame held by a SourceBuffer.
#[derive(Debug, Clone, PartialEq)]
pub struct CodedFrame {
    pub pts: f64,
    pub dts: f64,
    pub duration: f64,
    pub sync: bool,
    /// Which of its track's decoder configurations the frame was coded with: an index
    /// into the configurations its init segments brought (a quality switch adds one).
    pub config: u32,
    /// The frame's bytes (boxed: a frame record is 48 bytes, within
    /// [`FRAME_OVERHEAD`] with its allocation).
    pub data: Box<[u8]>,
}

/// What an append changed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Appended {
    /// An initialization segment was read.
    pub init: Option<InitInfo>,
    /// Coded frames added.
    pub frames: usize,
}

/// What an initialization segment tells the element.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InitInfo {
    /// The `mehd` duration; None when the stream does not say.
    pub duration: Option<f64>,
    /// The video size, when it has video.
    pub video: Option<(u16, u16)>,
}

/// One SourceBuffer's bytes, tracks and frames.
#[derive(Debug, Default)]
pub struct SourceBuffer {
    pub timestamp_offset: f64,
    pub append_window: Range<f64>,
    pending: Vec<u8>,
    init: Option<fmp4::Init>,
    tracks: Vec<TrackBuffer>,
    /// `mode` is `sequence`.
    sequence: bool,
    /// The highest frame end of the last coded frame group (MSE's group end timestamp).
    group_end: f64,
    /// Where the next group starts in sequence mode, when script set it.
    group_start: Option<f64>,
}

#[derive(Debug)]
struct TrackBuffer {
    video: bool,
    /// The current init segment's codec and decoder configuration.
    codec: Codec,
    /// Every distinct configuration this track's frames were coded with.
    configs: Vec<Codec>,
    /// The current init segment's configuration: its index in `configs`.
    config: u32,
    /// The current init segment's id, timescale and first edit for this track.
    id: u32,
    timescale: u32,
    edit_start: i64,
    /// Until a random access point arrives (at the start and after a dropped frame),
    /// video frames that depend on others are dropped.
    need_sync: bool,
    ranges: Vec<Span>,
    frames: Vec<CodedFrame>,
}

/// Ranges this close are one range: rounding of frame times, not a gap.
const JOIN: f64 = 1e-3;

impl SourceBuffer {
    pub fn new() -> Self {
        SourceBuffer {
            append_window: 0.0..f64::INFINITY,
            ..Default::default()
        }
    }

    /// Appends bytes: parses every complete box, keeps the rest for the next append.
    /// An error drops the unparsed bytes (the spec's reset parser state); what was
    /// buffered before stays.
    pub fn append(&mut self, bytes: &[u8]) -> Result<Appended, fmp4::Error> {
        let mut pending = std::mem::take(&mut self.pending);
        pending.extend_from_slice(bytes);
        match self.parse(&pending) {
            Ok((out, used)) => {
                pending.drain(..used);
                self.pending = pending;
                Ok(out)
            }
            Err(e) => Err(e),
        }
    }

    /// abort() and an append error: the spec's reset parser state. Bytes of a box not yet
    /// complete are dropped, and each track waits for a random access point again.
    pub fn reset_parser(&mut self) {
        self.pending.clear();
        for t in &mut self.tracks {
            t.need_sync = true;
        }
    }

    fn parse(&mut self, buf: &[u8]) -> Result<(Appended, usize), fmp4::Error> {
        let (boxes, _) = fmp4::split_boxes(buf)?;
        let mut out = Appended::default();
        let mut used = 0;
        let mut i = 0;
        while i < boxes.len() {
            let b = &boxes[i];
            match &b.kind {
                b"moov" => {
                    let init = fmp4::parse_init(buf, b.range.clone())?;
                    let size = init.tracks.iter().find_map(|t| match t.kind {
                        TrackKind::Video { width, height } => Some((width, height)),
                        _ => None,
                    });
                    out.init = Some(InitInfo {
                        duration: init.duration,
                        video: size,
                    });
                    self.take_init(init)?;
                }
                b"moof" => {
                    // Its mdat follows; wait for it.
                    let Some(mdat) = boxes.get(i + 1) else { break };
                    let init = self.init.as_ref().ok_or(fmp4::Error::Malformed(
                        "media segment before an init segment",
                    ))?;
                    // Each frame is charged to its stream's quota as it is read, so a
                    // fragment of tiny samples cannot outgrow it (eviction made room
                    // for the append's bytes; [`OVERRUN`] covers its frame records).
                    let mut budget = fmp4::Budget {
                        rooms: self
                            .tracks
                            .iter()
                            .map(|t| (t.id, (limit(t) + OVERRUN).saturating_sub(memory(t))))
                            .collect(),
                        other: AUDIO_LIMIT,
                        per_frame: FRAME_OVERHEAD,
                    };
                    let frames = fmp4::parse_fragment(
                        &buf[..mdat.range.end],
                        b.range.clone(),
                        mdat,
                        init,
                        &mut budget,
                    )?;
                    out.frames += self.add_group(buf, frames)?;
                    i += 1;
                }
                // ftyp, styp, sidx, emsg, free: nothing to keep.
                _ => {}
            }
            used = boxes[i].range.end;
            i += 1;
        }
        Ok((out, used))
    }

    /// A new initialization segment: the first one makes the track buffers, a later
    /// one (a quality switch) must have the same tracks of each kind and takes over
    /// their ids, timescales and codecs.
    fn take_init(&mut self, init: fmp4::Init) -> Result<(), fmp4::Error> {
        let media: Vec<&fmp4::Track> = init
            .tracks
            .iter()
            .filter(|t| t.kind != TrackKind::Other)
            .collect();
        if media.is_empty() {
            return Err(fmp4::Error::Malformed(
                "init segment without audio or video",
            ));
        }
        if self.tracks.is_empty() {
            self.tracks = media
                .iter()
                .map(|t| TrackBuffer {
                    video: matches!(t.kind, TrackKind::Video { .. }),
                    codec: t.codec.clone(),
                    configs: vec![t.codec.clone()],
                    config: 0,
                    id: t.id,
                    timescale: t.timescale,
                    edit_start: t.edit_start,
                    need_sync: true,
                    ranges: Vec::new(),
                    frames: Vec::new(),
                })
                .collect();
        } else {
            let kinds = |video: bool| {
                media
                    .iter()
                    .filter(move |t| matches!(t.kind, TrackKind::Video { .. }) == video)
            };
            for video in [true, false] {
                let held = self.tracks.iter().filter(|t| t.video == video).count();
                if kinds(video).count() != held {
                    return Err(fmp4::Error::Malformed("init segment changes the tracks"));
                }
                for (buffer, t) in self
                    .tracks
                    .iter_mut()
                    .filter(|t| t.video == video)
                    .zip(kinds(video))
                {
                    (buffer.id, buffer.timescale, buffer.edit_start) =
                        (t.id, t.timescale, t.edit_start);
                    // Back to an earlier rendition: its configuration again.
                    let at = match buffer.configs.iter().position(|c| *c == t.codec) {
                        Some(at) => at,
                        None => {
                            buffer.configs.push(t.codec.clone());
                            buffer.configs.len() - 1
                        }
                    };
                    buffer.config = at as u32;
                    buffer.codec = t.codec.clone();
                }
            }
        }
        self.init = Some(init);
        Ok(())
    }

    /// One media segment's frames: a coded frame group. A time before the track's
    /// edit that does not fit an i64 is an error, and nothing of the group is kept.
    fn add_group(&mut self, buf: &[u8], frames: Vec<fmp4::Frame>) -> Result<usize, fmp4::Error> {
        let window = self.append_window.clone();
        let edited = |t: i64, start: i64| {
            t.checked_sub(start)
                .ok_or(fmp4::Error::Malformed("media time overflow"))
        };
        for f in &frames {
            if let Some(t) = self.tracks.iter().find(|t| t.id == f.track) {
                edited(f.pts, t.edit_start)?;
                edited(f.dts, t.edit_start)?;
            }
        }
        if self.sequence {
            // Sequence mode: the group goes where the last one ended (or where script
            // put timestampOffset), placed by its earliest frame.
            let earliest = frames
                .iter()
                .filter_map(|f| {
                    let t = self.tracks.iter().find(|t| t.id == f.track)?;
                    Some(edited(f.pts, t.edit_start).ok()? as f64 / t.timescale as f64)
                })
                .reduce(f64::min);
            if let Some(earliest) = earliest {
                let start = self.group_start.take().unwrap_or(self.group_end);
                self.timestamp_offset = start - earliest;
            }
        }
        // The group's frames by track, moved (not copied) into the track buffers.
        let mut kept: Vec<Vec<CodedFrame>> = self.tracks.iter().map(|_| Vec::new()).collect();
        for f in frames {
            let Some(at) = self.tracks.iter().position(|t| t.id == f.track) else {
                continue;
            };
            let t = &mut self.tracks[at];
            let scale = t.timescale as f64;
            let mut pts = edited(f.pts, t.edit_start)? as f64 / scale + self.timestamp_offset;
            let dts = edited(f.dts, t.edit_start)? as f64 / scale + self.timestamp_offset;
            let mut duration = f.duration as f64 / scale;
            let end = pts + duration;
            if end <= window.start || pts >= window.end || (t.video && pts < window.start) {
                t.need_sync = true;
                continue;
            }
            if pts < window.start {
                // An audio frame across the window start plays from it.
                duration = end - window.start;
                pts = window.start;
            }
            if t.need_sync && !f.sync {
                continue;
            }
            t.need_sync = false;
            let config = t.config;
            kept[at].push(CodedFrame {
                pts,
                dts,
                duration,
                sync: f.sync,
                config,
                data: buf[f.data].into(),
            });
        }
        let all = || kept.iter().flatten();
        let Some(group_start) = all().map(|f| f.pts).reduce(f64::min) else {
            return Ok(0);
        };
        let count = all().count();
        self.group_end = all()
            .map(|f| f.pts + f.duration)
            .fold(f64::NEG_INFINITY, f64::max);
        for (t, mine) in self.tracks.iter_mut().zip(kept) {
            // The group's presentation interval: with frames reordered (B-frames) the last
            // in decode order is not the last shown (MSE §3.5.8 adds each frame's interval).
            let Some(from) = mine.iter().map(|f| f.pts).reduce(f64::min) else {
                continue;
            };
            let to = mine
                .iter()
                .map(|f| f.pts + f.duration)
                .fold(f64::NEG_INFINITY, f64::max);
            // New frames replace the ones they overlap, and the old frames that depended
            // on those go up to the next sync frame (MSE §3.5.8 step 14).
            remove_frames(t, from, to);
            add_span(&mut t.ranges, (group_start.min(from), to));
            t.frames.extend(mine);
            t.frames.sort_by(|a, b| a.pts.total_cmp(&b.pts));
        }
        Ok(count)
    }

    /// The remove algorithm over `[start, end)`: each track drops the frames that start
    /// in it (video also those after, up to the next random access point). The ranges
    /// lose the span from the end of the last frame kept before `start` to the first
    /// frame kept after.
    pub fn remove(&mut self, start: f64, end: f64) {
        for t in &mut self.tracks {
            remove_frames(t, start, end);
            if t.video {
                t.need_sync = true;
            }
        }
    }

    /// `buffered`; `ended` is whether the MediaSource is ended.
    pub fn buffered(&self, ended: bool) -> Vec<Span> {
        intersect_all(
            self.tracks.iter().map(|t| t.ranges.clone()).collect(),
            ended.then(|| self.highest_end()),
        )
    }

    /// The highest end time of any frame held.
    pub fn highest_end(&self) -> f64 {
        self.tracks
            .iter()
            .filter_map(|t| t.ranges.last().map(|r| r.1))
            .fold(0.0, f64::max)
    }

    /// The highest presentation timestamp of any coded frame held (0 with none): the
    /// floor of a new duration (MSE §2.4.6 duration change).
    pub fn highest_pts(&self) -> f64 {
        self.tracks
            .iter()
            .flat_map(|t| &t.frames)
            .map(|f| f.pts)
            .fold(0.0, f64::max)
    }

    /// Whether an initialization segment has been read.
    pub fn has_init(&self) -> bool {
        self.init.is_some()
    }

    /// The frames of the first track of a kind, in presentation order.
    /// Coded frame eviction (MSE §3.5.13) before an append of `new_bytes` bytes, with the
    /// element at `now`: false when there is no room (QuotaExceededError).
    ///
    /// Each stream is charged its share of `new_bytes` and the bytes still unparsed (by
    /// its share of what the buffer holds). A stream over its limit drops whole GOPs from its front that end by `now`,
    /// as few as make room; frames at or after the playback position stay.
    pub fn evict(&mut self, now: f64, new_bytes: usize) -> bool {
        // The unparsed rest of earlier appends (a box still arriving) is charged too:
        // a header claiming gigabytes cannot grow it without limit.
        let new_bytes = new_bytes.saturating_add(self.pending.len());
        let held: Vec<usize> = self.tracks.iter().map(memory).collect();
        let total: usize = held.iter().sum();
        let count = self.tracks.len().max(1);
        let mut room = true;
        for (t, held) in self.tracks.iter_mut().zip(held) {
            let share = if total > 0 {
                (new_bytes as f64 * held as f64 / total as f64) as usize
            } else {
                new_bytes / count
            };
            let limit = limit(t);
            if held + share <= limit {
                continue;
            }
            let need = held + share - limit;
            // GOP starts in presentation order, then how far to cut.
            let mut order: Vec<&CodedFrame> = t.frames.iter().collect();
            order.sort_by(|a, b| a.pts.total_cmp(&b.pts));
            let mut freed = 0;
            let mut cut = None;
            let mut i = 0;
            while i < order.len() && freed < need {
                let mut j = i + 1;
                while j < order.len() && !order[j].sync {
                    j += 1;
                }
                let end = order
                    .get(j)
                    .map_or(order[j - 1].pts + order[j - 1].duration, |f| f.pts);
                if end > now {
                    break;
                }
                freed += order[i..j]
                    .iter()
                    .map(|f| f.data.len() + FRAME_OVERHEAD)
                    .sum::<usize>();
                cut = Some(order.get(j).map_or(f64::INFINITY, |f| f.pts));
                i = j;
            }
            if let Some(cut) = cut {
                remove_frames(t, f64::NEG_INFINITY, cut);
            }
            if freed < need {
                room = false;
            }
        }
        room
    }

    /// `mode`: `sequence` (true) lays each media segment right after the last one,
    /// whatever its own times; `segments` (false) keeps them.
    pub fn set_mode(&mut self, sequence: bool) {
        self.sequence = sequence;
        if sequence {
            self.group_start = Some(self.group_end);
        }
    }

    /// Sets `timestampOffset` (in sequence mode, also where the next segment starts).
    pub fn set_timestamp_offset(&mut self, offset: f64) {
        self.timestamp_offset = offset;
        if self.sequence {
            self.group_start = Some(offset);
        }
    }

    /// The bytes this buffer holds: its coded frames and the unparsed rest of the
    /// last append.
    pub fn held_bytes(&self) -> usize {
        self.pending.len()
            + self
                .tracks
                .iter()
                .flat_map(|t| &t.frames)
                .map(|f| f.data.len())
                .sum::<usize>()
    }

    /// The video (or audio) track's codec and decoder configuration.
    pub fn codec(&self, video: bool) -> Option<&Codec> {
        self.tracks
            .iter()
            .find(|t| t.video == video)
            .map(|t| &t.codec)
    }

    pub fn frames(&self, video: bool) -> &[CodedFrame] {
        self.tracks
            .iter()
            .find(|t| t.video == video)
            .map_or(&[], |t| &t.frames)
    }

    /// What to feed the audio for [from, to): the configuration the first frame starting
    /// there was coded with (the current one when none does), and the frames starting in
    /// [from, to) in presentation order, up to the first coded with another configuration
    /// (an audio quality switch: the next feed starts there, with the new one). None
    /// without an audio track.
    pub fn audio_run(&self, from: f64, to: f64) -> Option<(&Codec, Vec<&CodedFrame>)> {
        let track = self.tracks.iter().find(|t| !t.video)?;
        let mut frames = track.frames.iter().filter(|f| f.pts >= from && f.pts < to);
        let Some(first) = frames.next() else {
            return Some((&track.codec, Vec::new()));
        };
        let run = std::iter::once(first)
            .chain(frames.take_while(|f| f.config == first.config))
            .collect();
        Some((track.configs.get(first.config as usize)?, run))
    }

    /// What shows the video frame at `t`: the decoder configuration the frame was coded
    /// with (from its own init segment, not the latest), and the coded frames to decode,
    /// from the last sync frame at or before it through it, and its presentation time.
    /// The frame shown is the last one starting at or before `t`; before the first frame
    /// of a buffered range (a range starts with its media segment's earliest frame of any
    /// track: the fixture's video starts 48 ms after its audio), the range's first frame,
    /// as Chrome 148 shows frame 0 at 0 s (media_mse_frame_cft148 seg1). None when no
    /// buffered range holds `t`.
    pub fn video_run(&self, t: f64) -> Option<(&Codec, Vec<&CodedFrame>, f64)> {
        const EPS: f64 = 1e-6;
        let track = self.tracks.iter().find(|t| t.video)?;
        let frames = &track.frames;
        let range = track.ranges.iter().find(|&&(s, e)| s <= t + EPS && t < e)?;
        // Sorted by presentation time.
        let shown = frames
            .iter()
            .rev()
            .find(|f| f.pts <= t + EPS && t < f.pts + f.duration.max(EPS) + EPS)
            .or_else(|| frames.iter().find(|f| f.pts > t && f.pts < range.1))?;
        // The frames coded with the shown frame's configuration (a quality switch's
        // frames are never a reference for another rendition's).
        let mut order: Vec<&CodedFrame> =
            frames.iter().filter(|f| f.config == shown.config).collect();
        order.sort_by(|a, b| a.dts.total_cmp(&b.dts));
        let at = order.iter().position(|f| std::ptr::eq(*f, shown))?;
        let start = order[..=at].iter().rposition(|f| f.sync)?;
        let codec = track.configs.get(shown.config as usize)?;
        Some((codec, order[start..=at].to_vec(), shown.pts))
    }
}

/// A MediaSource's `buffered`: the intersection of its buffers' ranges. Once ended,
/// each last range runs to the highest end time of any buffer.
pub fn buffered(buffers: &[&SourceBuffer], ended: bool) -> Vec<Span> {
    let highest = buffers.iter().map(|b| b.highest_end()).fold(0.0, f64::max);
    let lists = buffers
        .iter()
        .flat_map(|b| b.tracks.iter().map(|t| t.ranges.clone()))
        .collect();
    intersect_all(lists, ended.then_some(highest))
}

fn intersect_all(mut lists: Vec<Vec<Span>>, extend_to: Option<f64>) -> Vec<Span> {
    if let Some(h) = extend_to {
        for l in &mut lists {
            if let Some(last) = l.last_mut() {
                last.1 = last.1.max(h);
            }
        }
    }
    let mut lists = lists.into_iter();
    let Some(mut out) = lists.next() else {
        return Vec::new();
    };
    for l in lists {
        let mut next = Vec::new();
        let (mut i, mut j) = (0, 0);
        while i < out.len() && j < l.len() {
            let (a, b) = (out[i], l[j]);
            let (s, e) = (a.0.max(b.0), a.1.min(b.1));
            if s < e {
                next.push((s, e));
            }
            if a.1 < b.1 {
                i += 1;
            } else {
                j += 1;
            }
        }
        out = next;
    }
    out
}

/// Adds a span to sorted, disjoint ranges, joining what touches it.
fn add_span(ranges: &mut Vec<Span>, (mut s, mut e): Span) {
    let mut out = Vec::with_capacity(ranges.len() + 1);
    for &(a, b) in ranges.iter() {
        if b + JOIN < s || e + JOIN < a {
            out.push((a, b));
        } else {
            (s, e) = (s.min(a), e.max(b));
        }
    }
    out.push((s, e));
    out.sort_by(|x, y| x.0.total_cmp(&y.0));
    *ranges = out;
}

/// Drops `t`'s frames starting in `[start, end)` (and, for video, the frames after them up
/// to the next random access point), and cuts its ranges to match.
fn remove_frames(t: &mut TrackBuffer, start: f64, end: f64) {
    let mut cut_to = end;
    let mut dropping = false;
    let video = t.video;
    let mut removal_end = f64::INFINITY;
    t.frames.retain(|f| {
        if f.pts < start {
            return true;
        }
        if f.pts < cut_to {
            dropping = true;
            return false;
        }
        if video && dropping && !f.sync && removal_end.is_infinite() {
            cut_to = f.pts + f.duration;
            return false;
        }
        if removal_end.is_infinite() {
            removal_end = f.pts;
        }
        true
    });
    let kept_end = t
        .frames
        .iter()
        .filter(|f| f.pts < start)
        .map(|f| f.pts + f.duration)
        .fold(start, f64::max);
    // Without a frame after, the cut runs to the end of the range it is in.
    let cut_end = t
        .ranges
        .iter()
        .find(|r| r.0 <= kept_end + JOIN && kept_end < r.1)
        .map_or(removal_end, |r| removal_end.min(r.1));
    subtract_span(&mut t.ranges, (kept_end, cut_end));
}

/// Chrome 148's SourceBuffer memory limits per stream: a stream holds at most this many
/// bytes, counted as each frame's bytes plus [`FRAME_OVERHEAD`] (receipt case `quota`).
pub const AUDIO_LIMIT: usize = 12 << 20;
pub const VIDEO_LIMIT: usize = 150 << 20;
/// What Chrome counts for a frame beyond its bytes. Fitted to Chrome 148, not from the
/// MSE spec (which leaves quota to the browser): the one value that gives both the
/// receipt's 1425 appends before QuotaExceededError and its 15-frame eviction. The two
/// limits are Chrome's too, not the spec's.
pub const FRAME_OVERHEAD: usize = 111;

/// How far past its quota one admitted append may take a stream. Eviction makes room
/// for an append's bytes (as Chrome does); its frames also cost a record each
/// ([`FRAME_OVERHEAD`]), which this covers for real streams, while a fragment of tiny
/// samples (a record per byte) runs out of it and is refused as it is parsed.
pub const OVERRUN: usize = 1 << 20;

fn limit(t: &TrackBuffer) -> usize {
    if t.video {
        VIDEO_LIMIT
    } else {
        AUDIO_LIMIT
    }
}

fn memory(t: &TrackBuffer) -> usize {
    t.frames.iter().map(|f| f.data.len() + FRAME_OVERHEAD).sum()
}

fn subtract_span(ranges: &mut Vec<Span>, (s, e): Span) {
    if s >= e {
        return;
    }
    let mut out = Vec::with_capacity(ranges.len() + 1);
    for &(a, b) in ranges.iter() {
        if b <= s || a >= e {
            out.push((a, b));
            continue;
        }
        if a < s {
            out.push((a, s));
        }
        if b > e {
            out.push((e, b));
        }
    }
    *ranges = out;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const RECEIPT: &str =
        include_str!("../../../docs/diagnostics/2026-12-07/media_mse_cft148.json");

    fn fixture(path: &str) -> Vec<u8> {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/media/mse/");
        std::fs::read(format!("{root}{path}")).unwrap()
    }

    /// The receipt's value at a path of keys and indices.
    fn chrome(path: &[&str]) -> Value {
        let mut v: Value = serde_json::from_str(RECEIPT).unwrap();
        v = v["cases"].clone();
        for p in path {
            v = match p.parse::<usize>() {
                Ok(i) => v[i].clone(),
                Err(_) => v[*p].clone(),
            };
        }
        v
    }

    fn spans(v: &Value) -> Vec<Span> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|r| (r[0].as_f64().unwrap(), r[1].as_f64().unwrap()))
            .collect()
    }

    /// Chrome's receipt rounds to 4 places.
    fn round(r: Vec<Span>) -> Vec<Span> {
        let f = |x: f64| (x * 1e4).round() / 1e4;
        r.into_iter().map(|(a, b)| (f(a), f(b))).collect()
    }

    fn fed(dir: &str, segs: &[u32]) -> SourceBuffer {
        let mut sb = SourceBuffer::new();
        sb.append(&fixture(&format!("{dir}/init.mp4"))).unwrap();
        for n in segs {
            sb.append(&fixture(&format!("{dir}/seg{n}.m4s"))).unwrap();
        }
        sb
    }

    #[test]
    fn init_then_segments_buffer_as_chrome() {
        let mut sb = SourceBuffer::new();
        let a = sb.append(&fixture("av/init.mp4")).unwrap();
        assert_eq!(
            a,
            Appended {
                init: Some(InitInfo {
                    duration: None,
                    video: Some((64, 48))
                }),
                frames: 0
            }
        );
        assert_eq!(
            round(sb.buffered(false)),
            spans(&chrome(&["append", "steps", "init", "sb", "0"]))
        );
        for (n, step) in [(1, "seg1"), (2, "seg2"), (3, "seg3")] {
            sb.append(&fixture(&format!("av/seg{n}.m4s"))).unwrap();
            assert_eq!(
                round(sb.buffered(false)),
                spans(&chrome(&["append", "steps", step, "sb", "0"])),
                "{step}"
            );
        }
    }

    #[test]
    fn bytes_split_anywhere_append_the_same() {
        let whole = fed("av", &[1, 2]);
        let mut bytes = fixture("av/init.mp4");
        bytes.extend(fixture("av/seg1.m4s"));
        bytes.extend(fixture("av/seg2.m4s"));
        let mut sb = SourceBuffer::new();
        for chunk in bytes.chunks(777) {
            sb.append(chunk).unwrap();
        }
        assert_eq!(sb.buffered(false), whole.buffered(false));
        assert_eq!(sb.frames(true).len(), 20);
    }

    #[test]
    fn split_buffers_intersect_as_chrome() {
        let video = fed("v64", &[1, 2]);
        let audio = fed("a", &[1]);
        assert_eq!(
            round(video.buffered(false)),
            spans(&chrome(&["split", "steps", "a1", "sb", "0"]))
        );
        // The audio's priming edit moves it 2112/44100 s earlier; the window trims at 0.
        assert_eq!(
            round(audio.buffered(false)),
            spans(&chrome(&["split", "steps", "a1", "sb", "1"]))
        );
        assert_eq!(
            round(buffered(&[&video, &audio], false)),
            spans(&chrome(&["split", "steps", "a1", "v"]))
        );
    }

    #[test]
    fn a_skipped_segment_leaves_a_gap() {
        let sb = fed("av", &[1, 3]);
        assert_eq!(
            round(sb.buffered(false)),
            spans(&chrome(&["gap", "state", "sb", "0"]))
        );
    }

    #[test]
    fn timestamp_offset_moves_the_frames() {
        let mut sb = fed("av", &[]);
        sb.timestamp_offset = 10.0;
        sb.append(&fixture("av/seg1.m4s")).unwrap();
        assert_eq!(
            round(sb.buffered(false)),
            spans(&chrome(&["offset", "state", "sb", "0"]))
        );
        assert!((sb.frames(true)[0].pts - 10.0483).abs() < 1e-3);
    }

    #[test]
    fn remove_cuts_to_frames_and_keyframes_as_chrome() {
        let mut sb = fed("av", &[1, 2, 3]);
        sb.remove(0.5, 1.5);
        assert_eq!(
            round(sb.buffered(false)),
            spans(&chrome(&["remove", "state", "sb", "0"]))
        );
    }

    #[test]
    fn ended_runs_to_the_highest_end() {
        let mut sb = fed("av", &[1, 2, 3, 4, 5]);
        let duration = chrome(&["end", "after_end_of_stream", "ms_duration"])
            .as_f64()
            .unwrap();
        assert!(
            (sb.highest_end() - duration).abs() < 1e-4,
            "{}",
            sb.highest_end()
        );
        assert_eq!(
            round(sb.buffered(true)),
            spans(&chrome(&["end", "after_end_of_stream", "sb", "0"]))
        );
        // Reopened by an append: back to the intersection.
        sb.append(&[0, 0, 0, 0]).unwrap();
        assert_eq!(
            round(sb.buffered(false)),
            spans(&chrome(&["end", "final", "sb", "0"]))
        );
    }

    #[test]
    fn a_new_init_switches_the_size_and_keeps_the_ranges() {
        let mut sb = fed("v64", &[1, 2]);
        assert_eq!(
            round(sb.buffered(false)),
            spans(&chrome(&["switch", "steps", "small", "sb", "0"]))
        );
        let a = sb.append(&fixture("v128/init.mp4")).unwrap();
        assert_eq!(
            a.init,
            Some(InitInfo {
                duration: None,
                video: Some((128, 96))
            })
        );
        sb.append(&fixture("v128/seg3.m4s")).unwrap();
        sb.append(&fixture("v128/seg4.m4s")).unwrap();
        assert_eq!(
            round(sb.buffered(false)),
            spans(&chrome(&["switch", "steps", "big", "sb", "0"]))
        );
        assert_eq!(sb.frames(true).len(), 40);
    }

    /// ABR going back and forth (v64, v128, v64, v128, the same init again): one
    /// configuration per distinct init, and the frames after each switch point at the
    /// one they were coded with.
    #[test]
    fn switching_back_reuses_a_configuration() {
        let mut sb = fed("v64", &[1]);
        for (dir, seg) in [("v128", 2), ("v64", 3), ("v128", 4), ("v128", 5)] {
            sb.append(&fixture(&format!("{dir}/init.mp4"))).unwrap();
            if seg < 5 {
                sb.append(&fixture(&format!("{dir}/seg{seg}.m4s"))).unwrap();
            }
        }
        let track = &sb.tracks[0];
        assert_eq!(track.configs.len(), 2, "one per distinct init");
        let per_second: Vec<u32> = (0..4)
            .map(|s| track.frames.iter().find(|f| f.pts >= f64::from(s)).unwrap().config)
            .collect();
        assert_eq!(per_second, [0, 1, 0, 1]);
    }

    #[test]
    fn a_corrupt_segment_is_an_error() {
        let mut sb = fed("av", &[]);
        let mut bad = fixture("av/seg1.m4s");
        for b in &mut bad[8..64] {
            *b = 0xff;
        }
        assert!(sb.append(&bad).is_err());
        assert_eq!(chrome(&["error", "error"]).as_u64(), Some(3));
    }

    /// Chrome 148's sequence mode (receipt case `sequence`): segments 3, 1 and 4 land end to
    /// end from 0, each at the last group's highest frame end, timestampOffset reading the
    /// offset applied; an offset set by script is where the next segment starts.
    #[test]
    fn sequence_mode_lays_segments_end_to_end_as_chrome() {
        let q = chrome(&["sequence"]);
        let steps = q["steps"].as_array().unwrap();
        let r4 = |x: f64| (x * 1e4).round() / 1e4;
        let mut sb = fed("av", &[]);
        sb.set_mode(true);
        for (step, n) in steps.iter().zip([3, 1, 4]) {
            sb.append(&fixture(&format!("av/seg{n}.m4s"))).unwrap();
            assert_eq!(round(sb.buffered(false)), spans(&step["sb"]), "segment {n}");
            assert_eq!(
                r4(sb.timestamp_offset),
                step["offset"].as_f64().unwrap(),
                "segment {n}"
            );
        }
        sb.set_timestamp_offset(10.0);
        sb.append(&fixture("av/seg2.m4s")).unwrap();
        assert_eq!(round(sb.buffered(false)), spans(&steps[3]["sb"]));
        assert_eq!(
            r4(sb.timestamp_offset),
            steps[3]["offset"].as_f64().unwrap()
        );
        sb.append(&fixture("av/seg1.m4s")).unwrap();
        assert_eq!(r4(sb.timestamp_offset), q["final_offset"].as_f64().unwrap());
    }

    /// The oracle's `quota` case: av segments 1 to 4 round after round (timestampOffset
    /// +4 s a round), each append preceded by coded frame eviction at the playback
    /// position, until eviction cannot make room.
    fn fill(sb: &mut SourceBuffer, segs: &[Vec<u8>], now: f64, from: usize, limit: usize) -> usize {
        let mut appends = 0;
        for i in from.. {
            if appends == limit {
                break;
            }
            let seg = &segs[i % 4];
            if !sb.evict(now, seg.len()) {
                break;
            }
            sb.append(seg).unwrap();
            appends += 1;
            if i % 4 == 3 {
                sb.timestamp_offset += 4.0;
            }
        }
        appends
    }

    /// Chrome 148's quota (receipt case `quota`): paused at 0 nothing can go, and the
    /// append after 1425 throws; seeked to 712 s, eviction frees the front of the audio
    /// (15 frames, to 0.3483) for the next append, and filling again stops 713 appends
    /// later with everything before 712 gone.
    #[test]
    fn quota_and_eviction_as_chrome() {
        let q = chrome(&["quota"]);
        let segs: Vec<Vec<u8>> = (1..=4)
            .map(|n| fixture(&format!("av/seg{n}.m4s")))
            .collect();
        let mut sb = fed("av", &[]);
        let full = fill(&mut sb, &segs, 0.0, 0, usize::MAX);
        assert_eq!(full as u64, q["full"]["appends"].as_u64().unwrap());
        assert_eq!(round(sb.buffered(false)), spans(&q["full"]["buffered"]));
        assert_eq!(sb.timestamp_offset, q["full"]["offset"].as_f64().unwrap());
        // Seeked to 712: segment 1 again at the same offset.
        let seek = q["after_seek"]["seek_to"].as_f64().unwrap();
        assert!(sb.evict(seek, segs[0].len()));
        sb.append(&segs[0]).unwrap();
        assert_eq!(
            round(sb.buffered(false)),
            spans(&q["after_seek"]["buffered"])
        );
        let more = fill(&mut sb, &segs, seek, 0, usize::MAX);
        assert_eq!(more as u64, q["more"]["appends"].as_u64().unwrap());
        assert_eq!(round(sb.buffered(false)), spans(&q["more"]["buffered"]));
        assert_eq!(sb.timestamp_offset, q["more"]["offset"].as_f64().unwrap());
    }

    /// abort() (the reset parser state): half a segment's bytes are dropped, so the
    /// whole segment appended next buffers as Chrome's `abort` case does.
    #[test]
    fn reset_parser_drops_a_partial_segment() {
        let mut sb = fed("av", &[]);
        let seg = fixture("av/seg1.m4s");
        sb.append(&seg[..seg.len() / 2]).unwrap();
        sb.reset_parser();
        sb.append(&seg).unwrap();
        assert_eq!(
            round(sb.buffered(false)),
            spans(&chrome(&["abort", "after", "sb", "0"]))
        );
    }

    /// Every fixture frame is a sync frame, so this builds a GOP by hand: frames that
    /// depend on a removed frame go with it, up to the next random access point.
    #[test]
    fn remove_takes_dependent_video_frames_to_the_next_keyframe() {
        let frame = |pts: f64, sync: bool| CodedFrame {
            pts,
            dts: pts,
            duration: 1.0,
            sync,
            config: 0,
            data: Box::default(),
        };
        let mut sb = SourceBuffer::new();
        sb.tracks.push(TrackBuffer {
            video: true,
            codec: Codec::Avc(vec![]),
            configs: vec![Codec::Avc(vec![])],
            config: 0,
            id: 1,
            timescale: 1,
            edit_start: 0,
            need_sync: false,
            ranges: vec![(0.0, 5.0)],
            frames: vec![
                frame(0.0, true),
                frame(1.0, false),
                frame(2.0, false),
                frame(3.0, true),
                frame(4.0, false),
            ],
        });
        sb.remove(0.5, 1.5);
        assert_eq!(sb.buffered(false), vec![(0.0, 1.0), (3.0, 5.0)]);
        let left: Vec<f64> = sb.frames(true).iter().map(|f| f.pts).collect();
        assert_eq!(left, [0.0, 3.0, 4.0]);
    }

    /// The run to decode for a time: from the last sync frame in decode order through
    /// the frame shown, none in a gap or before the first sync frame.
    #[test]
    fn the_video_run_starts_at_the_last_sync_frame() {
        let mut sb = SourceBuffer::new();
        let frame = |pts: f64, dts: f64, sync: bool| CodedFrame {
            pts,
            dts,
            duration: 1.0,
            sync,
            config: 0,
            data: vec![pts as u8].into(),
        };
        sb.tracks.push(TrackBuffer {
            video: true,
            codec: Codec::Avc(vec![]),
            configs: vec![Codec::Avc(vec![])],
            config: 0,
            id: 1,
            timescale: 1,
            edit_start: 0,
            need_sync: false,
            ranges: vec![(0.0, 4.0), (6.0, 7.0)],
            // I0 B1 P2 (decode order I0 P2 B1), then I3, a gap, then P6 (from I3).
            frames: vec![
                frame(0.0, 0.0, true),
                frame(1.0, 2.0, false),
                frame(2.0, 1.0, false),
                frame(3.0, 3.0, true),
                frame(6.0, 6.0, false),
            ],
        });
        let pts = |run: Option<(&Codec, Vec<&CodedFrame>, f64)>| {
            run.map(|(_, frames, shown)| (frames.iter().map(|f| f.pts).collect::<Vec<_>>(), shown))
        };
        assert_eq!(pts(sb.video_run(0.5)), Some((vec![0.0], 0.0)));
        assert_eq!(pts(sb.video_run(1.5)), Some((vec![0.0, 2.0, 1.0], 1.0)));
        assert_eq!(pts(sb.video_run(2.0)), Some((vec![0.0, 2.0], 2.0)));
        assert_eq!(pts(sb.video_run(3.2)), Some((vec![3.0], 3.0)));
        assert_eq!(pts(sb.video_run(4.5)), None);
        assert_eq!(pts(sb.video_run(6.5)), Some((vec![3.0, 6.0], 6.0)));
    }

    /// MSE §3.5.8: each coded frame's presentation interval is added to the track's ranges,
    /// so a group whose frames are reordered (B-frames: the last frame in decode order is
    /// not the last shown) is buffered to its latest frame end, and the next group follows
    /// with no gap. YouTube's H.264 (12-08 /watch replay) had a one-frame gap at every
    /// segment boundary, where the player waited and then seeked over it.
    #[test]
    fn a_reordered_group_is_buffered_to_its_latest_frame_end() {
        let mut sb = SourceBuffer::new();
        sb.tracks.push(TrackBuffer {
            video: true,
            codec: Codec::Avc(vec![]),
            configs: vec![Codec::Avc(vec![])],
            config: 0,
            id: 1,
            timescale: 30,
            edit_start: 0,
            need_sync: false,
            ranges: vec![],
            frames: vec![],
        });
        // Two groups of I P B B (decode order), 30 fps: shown I0 B1 B2 P3, then I4 B5 B6 P7.
        let group = |base: i64| -> Vec<fmp4::Frame> {
            [(0, 0, true), (1, 3, false), (2, 1, false), (3, 2, false)]
                .iter()
                .map(|&(d, p, sync)| fmp4::Frame {
                    track: 1,
                    dts: base + d,
                    pts: base + p,
                    duration: 1,
                    sync,
                    data: 0..1,
                })
                .collect()
        };
        sb.add_group(&[0], group(0)).unwrap();
        sb.add_group(&[0], group(4)).unwrap();
        let r = round(sb.buffered(false));
        assert_eq!(r, vec![(0.0, 0.2667)], "{r:?}");
    }

    /// MSE §3.5.8 step 14: a new group overlapping the middle of an old GOP removes the
    /// frames it overlaps and the old frames that depended on them, up to the next sync
    /// frame (a quality switch mid-GOP: those frames would decode against the wrong
    /// references). Review N8 on cf0f66293.
    #[test]
    fn an_overlap_mid_gop_drops_the_old_frames_that_depended_on_it() {
        let mut sb = SourceBuffer::new();
        sb.tracks.push(TrackBuffer {
            video: true,
            codec: Codec::Avc(vec![]),
            configs: vec![Codec::Avc(vec![])],
            config: 0,
            id: 1,
            timescale: 10,
            edit_start: 0,
            need_sync: false,
            ranges: vec![],
            frames: vec![],
        });
        let frame = |t: i64, sync: bool| fmp4::Frame {
            track: 1,
            dts: t,
            pts: t,
            duration: 1,
            sync,
            data: 0..1,
        };
        // Old: I0 P1 P2 P3 P4 I5 P6. New: I2 (one frame at 0.2 s).
        let old: Vec<_> = (0..7).map(|t| frame(t, t == 0 || t == 5)).collect();
        sb.add_group(&[0], old).unwrap();
        sb.add_group(&[0], vec![frame(2, true)]).unwrap();
        let held: Vec<f64> = sb
            .frames(true)
            .iter()
            .map(|f| (f.pts * 10.0).round())
            .collect();
        assert_eq!(
            held,
            vec![0.0, 1.0, 2.0, 5.0, 6.0],
            "P3 and P4 went with P2"
        );
        let r = round(sb.buffered(false));
        assert_eq!(r, vec![(0.0, 0.3), (0.5, 0.7)], "{r:?}");
    }

    /// The fixture's frame 0 is shown at 0 s, and frame 15 (10 fps, every frame a sync
    /// frame) at 1.55 s, from itself alone.
    #[test]
    fn the_fixtures_video_run_is_one_frame() {
        let sb = fed("av", &[1, 2]);
        // Frame 0 starts at 48 ms, the range at 0 (the audio's start).
        let (_, _, first) = sb.video_run(0.0).expect("frame 0");
        assert!((first - 0.0483).abs() < 0.001, "{first}");
        let (_, frames, shown) = sb.video_run(1.55).expect("covered");
        assert_eq!(frames.len(), 1);
        assert!((shown - 1.5483).abs() < 0.001, "{shown}");
    }

    #[test]
    fn a_media_segment_before_any_init_is_an_error() {
        let mut sb = SourceBuffer::new();
        assert!(sb.append(&fixture("av/seg1.m4s")).is_err());
    }
}
