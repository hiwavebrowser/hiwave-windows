//! The fragmented-MP4 (ISO BMFF) demuxer behind MediaSource (MEDIA-AVF Milestone 2,
//! `docs/design/MEDIA_AVF.md` §4.2).
//!
//! What a SourceBuffer is fed is page input, so this parser:
//! - is safe Rust, with every read bounds-checked;
//! - never recurses on the input: each nesting level it understands (moov > trak > mdia >
//!   minf > stbl > stsd > sample entry > codec box; moof > traf > trun) is its own loop,
//!   so the depth is fixed by this code;
//! - copies nothing: coded frames name their bytes as ranges of the buffer given.
//!
//! [`split_boxes`] cuts the complete top-level boxes off an append buffer. [`parse_init`]
//! reads an initialization segment's `moov`. [`parse_fragment`] reads one `moof` with
//! the bytes after it (its `mdat`) into coded frames, with times in the track's timescale.

use std::ops::Range;

/// Why a buffer did not parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// A box or field runs past the end of the bytes given.
    Truncated,
    /// A box that must be there is missing, or a field holds a value no stream has.
    Malformed(&'static str),
    /// The frames would hold more than the stream's quota has room for
    /// ([`Budget`]): refused before they are made.
    OverQuota,
}

/// What a fragment's frames may cost, charged as each sample is read (so a fragment
/// of tiny samples is refused before its frames are made): each frame costs its bytes
/// and `per_frame`, against its track's room (`rooms`, by track id; a track not
/// listed charges `other`).
#[derive(Debug, Clone)]
pub struct Budget {
    pub rooms: Vec<(u32, usize)>,
    pub other: usize,
    pub per_frame: usize,
}

impl Budget {
    /// Room enough for anything (tests and tools that hold what they parse briefly).
    pub fn unlimited() -> Budget {
        Budget {
            rooms: Vec::new(),
            other: usize::MAX,
            per_frame: 0,
        }
    }

    fn charge(&mut self, track: u32, bytes: usize) -> Result<(), Error> {
        let cost = bytes.saturating_add(self.per_frame);
        let room = match self.rooms.iter_mut().find(|(id, _)| *id == track) {
            Some((_, room)) => room,
            None => &mut self.other,
        };
        *room = room.checked_sub(cost).ok_or(Error::OverQuota)?;
        Ok(())
    }
}

/// Whether `sample` is H.264 as MP4 stores it: NAL units, each after a big-endian
/// length of `size` bytes, at least one byte long, filling the sample exactly
/// (Chrome 148 refuses anything else at append: media_mse_cft148 tiny_samples).
fn is_length_prefixed(sample: &[u8], size: usize) -> bool {
    let mut at = 0;
    while at < sample.len() {
        let Some(head) = sample.get(at..at + size) else {
            return false;
        };
        let len = head.iter().fold(0usize, |n, &b| (n << 8) | b as usize);
        if len == 0 || len > sample.len() - at - size {
            return false;
        }
        at += size + len;
    }
    !sample.is_empty()
}

/// A complete top-level box: its four-character type and its whole extent (header
/// included) in the buffer given to [`split_boxes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoxRef {
    pub kind: [u8; 4],
    pub range: Range<usize>,
}

/// A track's codec and the configuration its decoder needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Codec {
    /// H.264: the `avcC` box's payload (AVCDecoderConfigurationRecord).
    Avc(Vec<u8>),
    /// HEVC: the `hvcC` box's payload (HEVCDecoderConfigurationRecord).
    Hevc(Vec<u8>),
    /// AAC: the AudioSpecificConfig from the `esds` box.
    Aac(Vec<u8>),
    /// A sample entry this demuxer does not decode (its four-character code).
    Other([u8; 4]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackKind {
    Video { width: u16, height: u16 },
    Audio { channels: u16, sample_rate: u32 },
    Other,
}

/// One track of an initialization segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    pub id: u32,
    pub kind: TrackKind,
    pub codec: Codec,
    /// Units per second of this track's sample times.
    pub timescale: u32,
    /// The first edit's media time (`elst`), in `timescale` units: presentation time is
    /// a sample's time minus this. 0 without an edit list.
    pub edit_start: i64,
    /// `trex` defaults.
    pub default_duration: u32,
    pub default_size: u32,
    pub default_flags: u32,
}

/// An initialization segment.
#[derive(Debug, Clone, PartialEq)]
pub struct Init {
    pub tracks: Vec<Track>,
    /// `mehd`'s fragment duration in seconds, when the stream gives one.
    pub duration: Option<f64>,
}

/// One coded frame of a fragment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub track: u32,
    /// Decode and presentation time, in the track's timescale, before the edit list.
    pub dts: i64,
    pub pts: i64,
    pub duration: u32,
    /// A random access point.
    pub sync: bool,
    /// The frame's bytes, in the buffer given to [`parse_fragment`].
    pub data: Range<usize>,
}

/// Cuts the complete top-level boxes off the front of `buf`. Returns them and the
/// number of bytes they cover; the rest is an incomplete box waiting for more bytes.
pub fn split_boxes(buf: &[u8]) -> Result<(Vec<BoxRef>, usize), Error> {
    let mut boxes = Vec::new();
    let mut at = 0;
    while buf.len() - at >= 8 {
        let mut r = Reader::new(buf, at..buf.len());
        let size = r.u32()? as u64;
        let kind = r.kind()?;
        let size = match size {
            0 => return Err(Error::Malformed("top-level box without a size")),
            1 if buf.len() - at < 16 => break,
            1 => r.u64()?,
            n => n,
        };
        let header = if r.at - at == 16 { 16 } else { 8 };
        if size < header {
            return Err(Error::Malformed("box smaller than its header"));
        }
        let Some(end) = usize::try_from(size).ok().and_then(|n| at.checked_add(n)) else {
            break;
        };
        if end > buf.len() {
            break;
        }
        boxes.push(BoxRef {
            kind,
            range: at..end,
        });
        at = end;
    }
    Ok((boxes, at))
}

/// Reads an initialization segment's `moov` box (`moov` is `buf[range]` as
/// [`split_boxes`] found it).
pub fn parse_init(buf: &[u8], moov: Range<usize>) -> Result<Init, Error> {
    let mut tracks = Vec::new();
    let mut movie_timescale = 0u32;
    let mut fragment_duration = None;
    let mut trex = Vec::new();
    for b in children(buf, moov)? {
        match &b.kind {
            b"mvhd" => {
                let mut r = full_box(buf, &b)?;
                r.skip(if r.version == 1 { 16 } else { 8 })?;
                movie_timescale = r.u32()?;
            }
            b"trak" => tracks.push(parse_trak(buf, b.range)?),
            b"mvex" => {
                for m in children(buf, b.range)? {
                    let mut r = full_box(buf, &m)?;
                    match &m.kind {
                        b"mehd" => {
                            fragment_duration = Some(if r.version == 1 {
                                r.u64()?
                            } else {
                                r.u32()? as u64
                            })
                        }
                        b"trex" => trex.push((
                            r.u32()?,
                            r.skip(4).and_then(|_| r.u32())?,
                            r.u32()?,
                            r.u32()?,
                        )),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    if tracks.is_empty() {
        return Err(Error::Malformed("moov without a track"));
    }
    for (id, duration, size, flags) in trex {
        if let Some(t) = tracks.iter_mut().find(|t| t.id == id) {
            (t.default_duration, t.default_size, t.default_flags) = (duration, size, flags);
        }
    }
    let duration = match (fragment_duration, movie_timescale) {
        (Some(d), ts) if d > 0 && ts > 0 => Some(d as f64 / ts as f64),
        _ => None,
    };
    Ok(Init { tracks, duration })
}

fn parse_trak(buf: &[u8], trak: Range<usize>) -> Result<Track, Error> {
    let mut id = None;
    let mut edit_start = 0i64;
    let mut timescale = 0u32;
    let mut handler = [0u8; 4];
    let mut entry = None;
    for b in children(buf, trak)? {
        match &b.kind {
            b"tkhd" => {
                let mut r = full_box(buf, &b)?;
                r.skip(if r.version == 1 { 16 } else { 8 })?;
                id = Some(r.u32()?);
            }
            b"edts" => {
                for e in children(buf, b.range)? {
                    if &e.kind != b"elst" {
                        continue;
                    }
                    let mut r = full_box(buf, &e)?;
                    let count = r.u32()?;
                    for _ in 0..count {
                        let media_time = if r.version == 1 {
                            r.skip(8)?;
                            r.u64()? as i64
                        } else {
                            r.skip(4)?;
                            r.u32()? as i32 as i64
                        };
                        r.skip(4)?;
                        if media_time >= 0 {
                            edit_start = media_time;
                            break;
                        }
                    }
                }
            }
            b"mdia" => {
                for m in children(buf, b.range)? {
                    match &m.kind {
                        b"mdhd" => {
                            let mut r = full_box(buf, &m)?;
                            r.skip(if r.version == 1 { 16 } else { 8 })?;
                            timescale = r.u32()?;
                        }
                        b"hdlr" => {
                            let mut r = full_box(buf, &m)?;
                            r.skip(4)?;
                            handler = r.kind()?;
                        }
                        b"minf" => entry = sample_entry(buf, m.range)?.or(entry),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    let id = id.ok_or(Error::Malformed("trak without tkhd"))?;
    if timescale == 0 {
        return Err(Error::Malformed("track timescale 0"));
    }
    let (kind, codec) = entry.ok_or(Error::Malformed("trak without a sample entry"))?;
    let kind = match (&handler, kind) {
        (b"vide", k @ TrackKind::Video { .. }) | (b"soun", k @ TrackKind::Audio { .. }) => k,
        _ => TrackKind::Other,
    };
    Ok(Track {
        id,
        kind,
        codec,
        timescale,
        edit_start,
        default_duration: 0,
        default_size: 0,
        default_flags: 0,
    })
}

/// minf > stbl > stsd > the first sample entry: its kind and codec configuration.
fn sample_entry(buf: &[u8], minf: Range<usize>) -> Result<Option<(TrackKind, Codec)>, Error> {
    let Some(stbl) = children(buf, minf)?
        .into_iter()
        .find(|b| &b.kind == b"stbl")
    else {
        return Ok(None);
    };
    let Some(stsd) = children(buf, stbl.range)?
        .into_iter()
        .find(|b| &b.kind == b"stsd")
    else {
        return Ok(None);
    };
    let mut r = full_box(buf, &stsd)?;
    if r.u32()? == 0 {
        return Ok(None);
    }
    let (entry, _) = split_boxes(&buf[r.at..stsd.range.end])?;
    let Some(entry) = entry.into_iter().next() else {
        return Err(Error::Truncated);
    };
    let entry = BoxRef {
        kind: entry.kind,
        range: r.at + entry.range.start..r.at + entry.range.end,
    };
    let mut r = Reader::new(buf, entry.range.clone());
    r.skip(8)?;
    let body = r.at;
    match &entry.kind {
        b"avc1" | b"avc3" | b"hvc1" | b"hev1" => {
            r.skip(24)?;
            let (width, height) = (r.u16()?, r.u16()?);
            let config = body + 78..entry.range.end;
            let want: &[u8; 4] = if entry.kind[0] == b'a' {
                b"avcC"
            } else {
                b"hvcC"
            };
            let payload = children_from(buf, config)?
                .into_iter()
                .find(|b| &b.kind == want)
                .ok_or(Error::Malformed(
                    "video sample entry without its configuration",
                ))?;
            let bytes = buf[payload.range.start + 8..payload.range.end].to_vec();
            let codec = if entry.kind[0] == b'a' {
                Codec::Avc(bytes)
            } else {
                Codec::Hevc(bytes)
            };
            Ok(Some((TrackKind::Video { width, height }, codec)))
        }
        b"mp4a" => {
            // reserved, data_reference_index, then version, revision and vendor.
            r.skip(16)?;
            let channels = r.u16()?;
            r.skip(6)?;
            let sample_rate = r.u32()? >> 16;
            let esds = children_from(buf, body + 28..entry.range.end)?
                .into_iter()
                .find(|b| &b.kind == b"esds")
                .ok_or(Error::Malformed("mp4a without esds"))?;
            let asc = audio_specific_config(buf, &esds)?;
            // ISO fixes a v0 entry's channelcount at 2; the AudioSpecificConfig says.
            let channels = asc_channels(&asc).unwrap_or(channels);
            Ok(Some((
                TrackKind::Audio {
                    channels,
                    sample_rate,
                },
                Codec::Aac(asc),
            )))
        }
        other => Ok(Some((TrackKind::Other, Codec::Other(*other)))),
    }
}

/// The channel configuration of an AudioSpecificConfig (ISO 14496-3 1.6.2.1): 5 bits
/// of object type (31 escapes 6 more), 4 of frequency index (15 escapes a 24-bit rate),
/// then 4 of channel configuration. 0 (defined in the stream) gives `None`.
fn asc_channels(asc: &[u8]) -> Option<u16> {
    if asc.len() < 2 {
        return None;
    }
    let bits = asc
        .iter()
        .take(6)
        .fold(0u64, |acc, &b| (acc << 8) | b as u64)
        << (8 * (8 - asc.len().min(6)));
    let mut at = 0u32;
    let mut take = |n: u32| {
        let v = (bits << at) >> (64 - n);
        at += n;
        v
    };
    if take(5) == 31 {
        take(6);
    }
    if take(4) == 15 {
        take(24);
    }
    match take(4) {
        0 => None,
        7 => Some(8),
        c @ 1..=6 => Some(c as u16),
        _ => None,
    }
}

/// The DecoderSpecificInfo of an `esds`: ES_Descriptor (3) > DecoderConfigDescriptor
/// (4) > DecoderSpecificInfo (5).
/// The longest AudioSpecificConfig taken (AAC's are 2 to 7 bytes).
pub const MAX_ASC: usize = 64;

fn audio_specific_config(buf: &[u8], esds: &BoxRef) -> Result<Vec<u8>, Error> {
    let mut r = full_box(buf, esds)?;
    for want in [3u8, 4, 5] {
        loop {
            let tag = r.u8()?;
            let mut len = 0usize;
            for _ in 0..4 {
                let b = r.u8()?;
                len = (len << 7) | (b & 0x7f) as usize;
                if b & 0x80 == 0 {
                    break;
                }
            }
            if tag == want {
                match want {
                    3 => {
                        r.skip(2)?;
                        let flags = r.u8()?;
                        if flags & 0x80 != 0 {
                            r.skip(2)?;
                        }
                        if flags & 0x40 != 0 {
                            let n = r.u8()? as usize;
                            r.skip(n)?;
                        }
                        if flags & 0x20 != 0 {
                            r.skip(2)?;
                        }
                    }
                    4 => r.skip(13)?,
                    // An AudioSpecificConfig is a few bytes; a long one cannot be
                    // written into the descriptor a decoder is given (1-byte lengths).
                    _ if len > MAX_ASC => {
                        return Err(Error::Malformed("AudioSpecificConfig too long"))
                    }
                    _ => return Ok(r.bytes(len)?.to_vec()),
                }
                break;
            }
            r.skip(len)?;
        }
    }
    Err(Error::Malformed("esds without an AudioSpecificConfig"))
}

/// The payload of the box `b` (after its header: 8 bytes, or 16 with a 64-bit size).
pub fn payload(buf: &[u8], b: &BoxRef) -> Result<Range<usize>, Error> {
    let mut r = Reader::new(buf, b.range.clone());
    let size = r.u32()?;
    r.kind()?;
    if size == 1 {
        r.u64()?;
    }
    Ok(r.at..b.range.end)
}

/// Reads the `moof` at `buf[moof]` into coded frames. Sample bytes are looked up in
/// `buf`, which holds the moof and its `mdat`. Every sample lies in the mdat's payload
/// and no two share a byte, so a fragment's frames never hold more than its mdat (a
/// page could otherwise point every `trun` at the same bytes); media times that do not
/// fit an i64 are an error. Each frame is charged to `budget` before it is made, and
/// an H.264 sample must be length-prefixed NAL units.
pub fn parse_fragment(
    buf: &[u8],
    moof: Range<usize>,
    mdat: &BoxRef,
    init: &Init,
    budget: &mut Budget,
) -> Result<Vec<Frame>, Error> {
    if &mdat.kind != b"mdat" {
        return Err(Error::Malformed("moof without its mdat"));
    }
    let data = payload(buf, mdat)?;
    // Sample bytes taken so far: at most the payload (each sample is at least a byte,
    // so the frame count is bounded too).
    let mut taken = 0usize;
    let moof_start = moof.start;
    let mut frames: Vec<Frame> = Vec::new();
    // Without an explicit base, a traf's data starts where the previous traf's ended.
    let mut next_base = moof_start;
    for traf in children(buf, moof)?
        .into_iter()
        .filter(|b| &b.kind == b"traf")
    {
        let parts = children(buf, traf.range)?;
        let tfhd = parts
            .iter()
            .find(|b| &b.kind == b"tfhd")
            .ok_or(Error::Malformed("traf without tfhd"))?;
        let mut r = full_box(buf, tfhd)?;
        let flags = r.flags;
        let id = r.u32()?;
        let track = init
            .tracks
            .iter()
            .find(|t| t.id == id)
            .ok_or(Error::Malformed("traf for an unknown track"))?;
        let mut base = next_base;
        if flags & 0x1 != 0 {
            base = usize::try_from(r.u64()?).map_err(|_| Error::Truncated)?;
        } else if flags & 0x2_0000 != 0 {
            base = moof_start;
        }
        if flags & 0x2 != 0 {
            r.skip(4)?;
        }
        let duration = if flags & 0x8 != 0 {
            r.u32()?
        } else {
            track.default_duration
        };
        let size = if flags & 0x10 != 0 {
            r.u32()?
        } else {
            track.default_size
        };
        let sample_flags = if flags & 0x20 != 0 {
            r.u32()?
        } else {
            track.default_flags
        };
        let mut dts = match parts.iter().find(|b| &b.kind == b"tfdt") {
            Some(b) => {
                let mut r = full_box(buf, b)?;
                let t = if r.version == 1 {
                    r.u64()?
                } else {
                    r.u32()? as u64
                };
                i64::try_from(t).map_err(|_| OVERFLOW)?
            }
            None => 0,
        };
        let audio = matches!(track.kind, TrackKind::Audio { .. });
        // avcC's lengthSizeMinusOne.
        let nal_length = match &track.codec {
            Codec::Avc(avcc) => avcc.get(4).map(|b| (b & 3) as usize + 1),
            _ => None,
        };
        let mut cursor = base;
        for trun in parts.iter().filter(|b| &b.kind == b"trun") {
            let mut r = full_box(buf, trun)?;
            let tf = r.flags;
            let count = r.u32()?;
            if tf & 0x1 != 0 {
                let offset = r.u32()? as i32 as i64;
                cursor = usize::try_from(base as i64 + offset)
                    .map_err(|_| Error::Malformed("data offset"))?;
            }
            let first_flags = if tf & 0x4 != 0 { Some(r.u32()?) } else { None };
            for n in 0..count {
                let d = if tf & 0x100 != 0 { r.u32()? } else { duration };
                let s = if tf & 0x200 != 0 { r.u32()? } else { size };
                let f = if tf & 0x400 != 0 {
                    r.u32()?
                } else if n == 0 {
                    first_flags.unwrap_or(sample_flags)
                } else {
                    sample_flags
                };
                let cto = if tf & 0x800 != 0 {
                    r.u32()? as i32 as i64
                } else {
                    0
                };
                if s == 0 {
                    return Err(Error::Malformed("empty sample"));
                }
                let end = cursor
                    .checked_add(s as usize)
                    .filter(|&e| e <= buf.len())
                    .ok_or(Error::Truncated)?;
                if cursor < data.start || end > data.end {
                    return Err(Error::Malformed("sample data outside the mdat"));
                }
                taken += s as usize;
                if taken > data.len() {
                    return Err(Error::Malformed("sample data overlaps"));
                }
                if let Some(size) = nal_length {
                    if !is_length_prefixed(&buf[cursor..end], size) {
                        return Err(Error::Malformed("H.264 sample is not NAL units"));
                    }
                }
                budget.charge(id, s as usize)?;
                frames.push(Frame {
                    track: id,
                    dts,
                    pts: dts.checked_add(cto).ok_or(OVERFLOW)?,
                    duration: d,
                    sync: audio || f & 0x1_0000 == 0,
                    data: cursor..end,
                });
                cursor = end;
                dts = dts.checked_add(d as i64).ok_or(OVERFLOW)?;
            }
        }
        next_base = cursor;
    }
    // No byte in two samples.
    let mut spans: Vec<Range<usize>> = frames.iter().map(|f| f.data.clone()).collect();
    spans.sort_by_key(|r| r.start);
    if spans.windows(2).any(|w| w[1].start < w[0].end) {
        return Err(Error::Malformed("sample data overlaps"));
    }
    Ok(frames)
}

/// A media time that does not fit an i64.
const OVERFLOW: Error = Error::Malformed("media time overflow");

/// The child boxes of the box at `buf[parent]` (its header skipped).
fn children(buf: &[u8], parent: Range<usize>) -> Result<Vec<BoxRef>, Error> {
    let mut r = Reader::new(buf, parent.clone());
    let size = r.u32()?;
    r.kind()?;
    if size == 1 {
        r.u64()?;
    }
    children_from(buf, r.at..parent.end)
}

/// The boxes that fill `buf[range]` exactly.
fn children_from(buf: &[u8], range: Range<usize>) -> Result<Vec<BoxRef>, Error> {
    let bytes = buf.get(range.clone()).ok_or(Error::Truncated)?;
    let (boxes, used) = split_boxes(bytes)?;
    if used != bytes.len() {
        return Err(Error::Truncated);
    }
    Ok(boxes
        .into_iter()
        .map(|b| BoxRef {
            kind: b.kind,
            range: range.start + b.range.start..range.start + b.range.end,
        })
        .collect())
}

/// A reader past a full box's header, version and flags.
fn full_box<'a>(buf: &'a [u8], b: &BoxRef) -> Result<Reader<'a>, Error> {
    let mut r = Reader::new(buf, b.range.clone());
    let size = r.u32()?;
    r.kind()?;
    if size == 1 {
        r.u64()?;
    }
    let vf = r.u32()?;
    r.version = (vf >> 24) as u8;
    r.flags = vf & 0xff_ffff;
    Ok(r)
}

/// Bounds-checked big-endian reads inside one box.
struct Reader<'a> {
    buf: &'a [u8],
    at: usize,
    end: usize,
    version: u8,
    flags: u32,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8], range: Range<usize>) -> Self {
        Reader {
            buf,
            at: range.start,
            end: range.end.min(buf.len()),
            version: 0,
            flags: 0,
        }
    }
    fn bytes(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let end = self
            .at
            .checked_add(n)
            .filter(|&e| e <= self.end)
            .ok_or(Error::Truncated)?;
        let out = &self.buf[self.at..end];
        self.at = end;
        Ok(out)
    }
    fn skip(&mut self, n: usize) -> Result<(), Error> {
        self.bytes(n).map(|_| ())
    }
    fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.bytes(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, Error> {
        Ok(u16::from_be_bytes(self.bytes(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_be_bytes(self.bytes(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, Error> {
        Ok(u64::from_be_bytes(self.bytes(8)?.try_into().unwrap()))
    }
    fn kind(&mut self) -> Result<[u8; 4], Error> {
        Ok(self.bytes(4)?.try_into().unwrap())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The fixtures of tools/media_fixtures/make_mse_fixtures.swift.
    const AV_INIT: &[u8] = include_bytes!("../../../fixtures/media/mse/av/init.mp4");
    const AV_SEG1: &[u8] = include_bytes!("../../../fixtures/media/mse/av/seg1.m4s");
    const AV_SEG2: &[u8] = include_bytes!("../../../fixtures/media/mse/av/seg2.m4s");
    const A_INIT: &[u8] = include_bytes!("../../../fixtures/media/mse/a/init.mp4");
    const A_SEG5: &[u8] = include_bytes!("../../../fixtures/media/mse/a/seg5.m4s");
    const V64_INIT: &[u8] = include_bytes!("../../../fixtures/media/mse/v64/init.mp4");
    const V64_SEG1: &[u8] = include_bytes!("../../../fixtures/media/mse/v64/seg1.m4s");
    const V128_INIT: &[u8] = include_bytes!("../../../fixtures/media/mse/v128/init.mp4");

    fn init(bytes: &[u8]) -> Init {
        let (boxes, used) = split_boxes(bytes).unwrap();
        assert_eq!(used, bytes.len());
        let moov = boxes.iter().find(|b| &b.kind == b"moov").expect("moov");
        parse_init(bytes, moov.range.clone()).unwrap()
    }

    fn frames(bytes: &[u8], init: &Init) -> Vec<Frame> {
        let (boxes, used) = split_boxes(bytes).unwrap();
        assert_eq!(used, bytes.len());
        let kinds: Vec<&[u8; 4]> = boxes.iter().map(|b| &b.kind).collect();
        assert_eq!(kinds, [b"moof", b"mdat"]);
        parse_fragment(
            bytes,
            boxes[0].range.clone(),
            &boxes[1],
            init,
            &mut Budget::unlimited(),
        )
        .unwrap()
    }

    #[test]
    fn split_keeps_an_incomplete_box_for_later() {
        let mut buf = AV_INIT.to_vec();
        buf.extend_from_slice(&AV_SEG1[..100]);
        let (boxes, used) = split_boxes(&buf).unwrap();
        let kinds: Vec<&[u8; 4]> = boxes.iter().map(|b| &b.kind).collect();
        assert_eq!(kinds, [b"ftyp", b"moov"]);
        assert_eq!(used, AV_INIT.len());
        assert_eq!(boxes[1].range, 28..AV_INIT.len());
        assert_eq!(split_boxes(&AV_INIT[..7]).unwrap(), (vec![], 0));
    }

    #[test]
    fn muxed_init_has_h264_and_aac() {
        let i = init(AV_INIT);
        assert_eq!(i.tracks.len(), 2);
        let v = &i.tracks[0];
        assert_eq!(
            (v.id, v.timescale, v.kind),
            (
                1,
                600,
                TrackKind::Video {
                    width: 64,
                    height: 48
                }
            )
        );
        match &v.codec {
            // configurationVersion 1, Baseline (66).
            Codec::Avc(c) => assert_eq!(&c[..2], &[1, 66]),
            c => panic!("video codec {c:?}"),
        }
        let a = &i.tracks[1];
        assert_eq!(
            (a.id, a.timescale, a.kind),
            (
                2,
                44100,
                TrackKind::Audio {
                    channels: 1,
                    sample_rate: 44100
                }
            )
        );
        // AAC-LC (2), 44.1 kHz (index 4), mono.
        assert_eq!(a.codec, Codec::Aac(vec![0x12, 0x08]));
        assert_eq!((v.edit_start, a.edit_start), (0, 0));
        assert_eq!(i.duration, None);
    }

    #[test]
    fn audio_init_carries_the_priming_edit() {
        let i = init(A_INIT);
        assert_eq!(i.tracks.len(), 1);
        assert_eq!(i.tracks[0].edit_start, 2112);
        assert_eq!(i.tracks[0].codec, Codec::Aac(vec![0x12, 0x08]));
    }

    #[test]
    fn short_or_escaped_audio_configs_do_not_panic() {
        assert_eq!(asc_channels(&[]), None);
        assert_eq!(asc_channels(&[0x12]), None);
        assert_eq!(asc_channels(&[0x12, 0x10]), Some(2));
        assert_eq!(asc_channels(&[0xff; 6]), None);
    }

    #[test]
    fn renditions_have_their_sizes() {
        assert_eq!(
            init(V64_INIT).tracks[0].kind,
            TrackKind::Video {
                width: 64,
                height: 48
            }
        );
        assert_eq!(
            init(V128_INIT).tracks[0].kind,
            TrackKind::Video {
                width: 128,
                height: 96
            }
        );
    }

    #[test]
    fn muxed_fragment_has_both_tracks_frames() {
        let i = init(AV_INIT);
        let f = frames(AV_SEG2, &i);
        let video: Vec<&Frame> = f.iter().filter(|f| f.track == 1).collect();
        let audio: Vec<&Frame> = f.iter().filter(|f| f.track == 2).collect();
        assert_eq!(video.len(), 10);
        assert_eq!(audio.len(), 43);
        for (n, v) in video.iter().enumerate() {
            assert_eq!(
                (v.dts, v.pts, v.duration, v.sync),
                (629 + 60 * n as i64, 629 + 60 * n as i64, 60, true)
            );
        }
        for (n, a) in audio.iter().enumerate() {
            assert_eq!(
                (a.dts, a.duration, a.sync),
                (45056 + 1024 * n as i64, 1024, true)
            );
        }
        // Every frame's bytes are inside the mdat payload, and together they fill it.
        let mdat = 482 + 8..AV_SEG2.len();
        let mut ranges: Vec<Range<usize>> = f.iter().map(|f| f.data.clone()).collect();
        ranges.sort_by_key(|r| r.start);
        assert_eq!(ranges.first().unwrap().start, mdat.start);
        assert_eq!(ranges.last().unwrap().end, mdat.end);
        for w in ranges.windows(2) {
            assert_eq!(w[0].end, w[1].start);
        }
    }

    #[test]
    fn video_only_fragment_starts_at_zero() {
        let f = frames(V64_SEG1, &init(V64_INIT));
        assert_eq!(f.len(), 10);
        assert_eq!((f[0].pts, f[9].pts + f[9].duration as i64), (0, 600));
        // The first frame is a whole H.264 access unit: a 4-byte length, then a NAL.
        let first = &V64_SEG1[f[0].data.clone()];
        let len = u32::from_be_bytes(first[..4].try_into().unwrap()) as usize;
        assert!(len + 4 <= first.len());
    }

    #[test]
    fn tail_fragment_is_the_last_audio_frames() {
        let f = frames(A_SEG5, &init(A_INIT));
        assert_eq!(f.len(), 2);
        assert_eq!(f[0].dts, 177152);
    }

    /// Page input can be anything: every prefix and every one-byte corruption of a real
    /// init and fragment parses or fails, and never panics or reads out of bounds.
    #[test]
    fn damaged_input_fails_without_panicking() {
        let i = init(AV_INIT);
        for bytes in [AV_INIT, AV_SEG1] {
            for end in 0..bytes.len() {
                exercise(&bytes[..end], &i);
            }
            let mut copy = bytes.to_vec();
            for at in 0..copy.len().min(700) {
                for v in [0x00, 0x7f, 0xff] {
                    let old = copy[at];
                    copy[at] = v;
                    exercise(&copy, &i);
                    copy[at] = old;
                }
            }
        }
    }

    /// The demuxer's fuzz pass, in the crate suite so every gate runs it: 20,000
    /// seeded random mutations (bit flips, byte writes, size fields set to extremes,
    /// truncations, splices of one file into another) of the init and fragment
    /// fixtures. Each mutant parses or fails without a panic and with every frame inside
    /// the buffer. Seeded, so a failure replays.
    #[test]
    fn seeded_mutations_never_panic() {
        let sources: [&[u8]; 6] = [AV_INIT, AV_SEG1, AV_SEG2, A_INIT, A_SEG5, V64_SEG1];
        let inits = [init(AV_INIT), init(A_INIT), init(V64_INIT)];
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..20_000 {
            let src = sources[(next() % 6) as usize];
            let mut m = src.to_vec();
            for _ in 0..1 + next() % 4 {
                if m.is_empty() {
                    break;
                }
                let at = (next() as usize) % m.len();
                match next() % 6 {
                    0 => m[at] ^= 1 << (next() % 8),
                    1 => m[at] = next() as u8,
                    2 if at + 4 <= m.len() => {
                        m[at..at + 4].copy_from_slice(&[0xff, 0xff, 0xff, 0xff])
                    }
                    3 if at + 4 <= m.len() => m[at..at + 4].copy_from_slice(&[0, 0, 0, 1]),
                    4 => m.truncate(at),
                    _ => {
                        let other = sources[(next() % 6) as usize];
                        let from = (next() as usize) % other.len();
                        m.splice(at..at, other[from..].iter().take(64).copied());
                    }
                }
            }
            for i in &inits {
                exercise(&m, i);
            }
        }
    }

    fn exercise(bytes: &[u8], i: &Init) {
        let Ok((boxes, _)) = split_boxes(bytes) else {
            return;
        };
        for (n, b) in boxes.iter().enumerate() {
            if &b.kind == b"moov" {
                let _ = parse_init(bytes, b.range.clone());
            }
            if let (b"moof", Some(mdat)) = (&b.kind, boxes.get(n + 1)) {
                if let Ok(frames) =
                    parse_fragment(bytes, b.range.clone(), mdat, i, &mut Budget::unlimited())
                {
                    for f in frames {
                        assert!(f.data.start <= f.data.end && f.data.end <= bytes.len());
                    }
                }
            }
        }
    }
}
