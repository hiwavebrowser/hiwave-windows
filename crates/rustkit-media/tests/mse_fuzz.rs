//! Junk and truncated MediaSource input never panics or hangs the media path
//! (MEDIA-AVF M2). A page appends whatever bytes it likes; a panic or a hang in the
//! parser or a decoder takes the tab with it.
//!
//! Each case starts from the MSE fixtures (fixtures/media/mse: av muxed H.264 + AAC,
//! v64 and v128 video only, a audio only) and breaks them in a way the network or a
//! page can: segments cut short (alone, then followed by the next whole segment),
//! random bytes overwritten, H.264 slice data replaced with junk (lengths intact),
//! the init segment damaged (avcC, AudioSpecificConfig, box sizes), boxes with
//! impossible sizes, and plain random bytes. Field-aware cases then set the
//! fragments' sample counts, data offsets, sample sizes, durations, composition
//! offsets and decode times to edge values, repeat truns over the same mdat bytes,
//! build segments with random fields (`hostile::segment`), and cross sample counts
//! (1 to 2^20) with sample sizes (1 to 300 bytes) on video and audio. Every case is appended
//! to a `SourceBuffer` (errors are fine; panics are not, nor holding more bytes than
//! were appended, nor more memory with frame records than the quota); on macOS the video frames it
//! accepted then go through VideoToolbox (`vt::VideoDecoder`, a new session after an
//! error, as the engine does) and some of its audio into the AAC output
//! (`audio_sync::AacOutput`, never started).
//!
//! The cases are generated from a fixed seed, so a failure names a case that
//! reproduces. A case that runs longer than [`CASE_LIMIT`] is a hang.
//!
//! Run by `cargo test -p rustkit-media --test mse_fuzz`.

mod hostile;

use rustkit_media::fmp4::Codec;
use rustkit_media::mse::{CodedFrame, SourceBuffer, AUDIO_LIMIT, OVERRUN, VIDEO_LIMIT};
use std::sync::mpsc;
use std::time::Duration;

/// How long one case may take before it counts as a hang (a case is a few appends
/// and at most [`MAX_DECODES`] 64x48 or 128x96 frames: milliseconds when healthy).
const CASE_LIMIT: Duration = Duration::from_secs(20);
/// Video frames decoded per case.
const MAX_DECODES: usize = 24;
/// Audio frames queued per case that feeds audio.
const MAX_AUDIO: usize = 16;

fn fixture(dir: &str, name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/../../fixtures/media/mse/{dir}/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("fixture")
}

/// xorshift64*: deterministic, no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
}

/// One case: the appends, in order.
struct Case {
    name: String,
    appends: Vec<Vec<u8>>,
    /// Whether its audio goes to an AAC output (a renderer per case is slow: some do).
    audio: bool,
}

/// The H.264 NAL units of every `mdat` in `seg` keep their length and header byte;
/// the rest becomes `fill` (the oracle's decode_error corruption).
fn junk_slices(seg: &[u8], fill: u8) -> Vec<u8> {
    let mut out = seg.to_vec();
    let be32 = |b: &[u8], at: usize| u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
    let mut at = 0usize;
    while at + 8 <= out.len() {
        let size = be32(&out, at) as usize;
        if size < 8 || at + size > out.len() {
            break;
        }
        if &out[at + 4..at + 8] == b"mdat" {
            let end = at + size;
            let mut n = at + 8;
            while n + 4 <= end {
                let len = be32(&out, n) as usize;
                for b in out.iter_mut().take((n + 4 + len).min(end)).skip(n + 5) {
                    *b = fill;
                }
                n += 4 + len;
            }
        }
        at += size;
    }
    out
}

fn cases() -> Vec<Case> {
    let mut rng = Rng(0x4D53_455F_4655_5A5A);
    let mut out = Vec::new();
    for dir in ["av", "v64", "v128", "a"] {
        let init = fixture(dir, "init.mp4");
        let segs: Vec<Vec<u8>> = (1..=4)
            .map(|n| fixture(dir, &format!("seg{n}.m4s")))
            .collect();
        let video = dir != "a";
        // Cut short: at 16 points through each of the first two segments, alone and
        // then followed by the next whole segment.
        for (i, seg) in segs.iter().take(2).enumerate() {
            for k in 0..16 {
                let cut = seg.len() * k / 16 + rng.below(seg.len() / 16);
                out.push(Case {
                    name: format!("{dir} seg{} cut at {cut}", i + 1),
                    appends: vec![init.clone(), seg[..cut].to_vec()],
                    audio: false,
                });
                out.push(Case {
                    name: format!("{dir} seg{} cut at {cut} then seg{}", i + 1, i + 2),
                    appends: vec![init.clone(), seg[..cut].to_vec(), segs[i + 1].clone()],
                    audio: k % 8 == 0,
                });
            }
        }
        // The init segment cut short, then a whole segment.
        for k in 1..8 {
            let cut = init.len() * k / 8;
            out.push(Case {
                name: format!("{dir} init cut at {cut}"),
                appends: vec![init[..cut].to_vec(), segs[0].clone()],
                audio: false,
            });
        }
        // Random bytes overwritten in a segment (1 to 64 of them).
        for n in 0..40 {
            let mut seg = segs[n % 4].clone();
            for _ in 0..1 + rng.below(64) {
                let at = rng.below(seg.len());
                seg[at] = rng.next() as u8;
            }
            out.push(Case {
                name: format!("{dir} seg{} flipped #{n}", n % 4 + 1),
                appends: vec![init.clone(), seg, segs[(n + 1) % 4].clone()],
                audio: n % 10 == 0,
            });
        }
        // Random bytes overwritten in the init segment (avcC, esds, box sizes).
        for n in 0..30 {
            let mut bad = init.clone();
            for _ in 0..1 + rng.below(8) {
                let at = rng.below(bad.len());
                bad[at] = rng.next() as u8;
            }
            out.push(Case {
                name: format!("{dir} init flipped #{n}"),
                appends: vec![bad, segs[0].clone(), segs[1].clone()],
                audio: n % 10 == 0,
            });
        }
        if video {
            // H.264 slice data replaced (lengths intact): decodes fail, parsing does not.
            for (n, fill) in [0x00u8, 0xff, 0x55].into_iter().enumerate() {
                out.push(Case {
                    name: format!("{dir} junk slices {fill:#04x}"),
                    appends: vec![
                        init.clone(),
                        junk_slices(&segs[n], fill),
                        segs[n + 1].clone(),
                    ],
                    audio: false,
                });
            }
        }
        // Boxes whose sizes cannot be: 0 (to the end), 1 (a 64-bit size that is huge),
        // under 8, and past the data.
        for (n, size) in [0u32, 1, 4, 7, 0xffff_ffff, 0x7fff_ffff]
            .into_iter()
            .enumerate()
        {
            let mut boxed = size.to_be_bytes().to_vec();
            boxed.extend_from_slice(if n % 2 == 0 { b"moof" } else { b"mdat" });
            if size == 1 {
                boxed.extend_from_slice(&u64::MAX.to_be_bytes());
            }
            boxed.extend(rng.bytes(64));
            out.push(Case {
                name: format!("{dir} box size {size:#x}"),
                appends: vec![init.clone(), boxed, segs[0].clone()],
                audio: false,
            });
        }
        // Plain random bytes, before and after the init segment.
        for n in 0..10 {
            let len = rng.below(4096);
            let junk = rng.bytes(len);
            let appends = if n % 2 == 0 {
                vec![junk, init.clone(), segs[0].clone()]
            } else {
                vec![init.clone(), junk, segs[0].clone()]
            };
            out.push(Case {
                name: format!("{dir} random {len} bytes #{n}"),
                appends,
                audio: false,
            });
        }
    }
    out.extend(semantic_cases(&mut rng));
    out
}

/// A box in a fixture segment: its type and where it is.
#[derive(Clone, Copy)]
struct At {
    kind: [u8; 4],
    start: usize,
    end: usize,
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_be_bytes());
}

/// The boxes directly in `b[from..to]` (32-bit sizes: the fixtures use no others).
fn boxes_in(b: &[u8], from: usize, to: usize) -> Vec<At> {
    let mut out = Vec::new();
    let mut at = from;
    while at + 8 <= to {
        let size = be32(b, at) as usize;
        if size < 8 || at + size > to {
            break;
        }
        let mut kind = [0; 4];
        kind.copy_from_slice(&b[at + 4..at + 8]);
        out.push(At {
            kind,
            start: at,
            end: at + size,
        });
        at += size;
    }
    out
}

/// Each traf of `seg`'s moof with its tfdt and truns, as (traf, tfdt, truns).
fn trafs(seg: &[u8]) -> Vec<(At, Option<At>, Vec<At>)> {
    let mut out = Vec::new();
    for moof in boxes_in(seg, 0, seg.len())
        .into_iter()
        .filter(|b| &b.kind == b"moof")
    {
        for traf in boxes_in(seg, moof.start + 8, moof.end)
            .into_iter()
            .filter(|b| &b.kind == b"traf")
        {
            let parts = boxes_in(seg, traf.start + 8, traf.end);
            let tfdt = parts.iter().copied().find(|b| &b.kind == b"tfdt");
            let truns = parts.into_iter().filter(|b| &b.kind == b"trun").collect();
            out.push((traf, tfdt, truns));
        }
    }
    out
}

/// A trun's fields: (flags, sample count offset, data offset field, first sample entry,
/// entry size, offsets in an entry of duration / size / composition offset).
struct TrunLayout {
    count_at: usize,
    offset_at: Option<usize>,
    first: usize,
    entry: usize,
    duration: Option<usize>,
    size: Option<usize>,
    cto: Option<usize>,
    samples: usize,
}

fn trun_layout(b: &[u8], trun: At) -> TrunLayout {
    let flags = be32(b, trun.start + 8) & 0xff_ffff;
    let count_at = trun.start + 12;
    let mut at = count_at + 4;
    let offset_at = (flags & 0x1 != 0).then(|| {
        at += 4;
        at - 4
    });
    if flags & 0x4 != 0 {
        at += 4;
    }
    let mut entry = 0;
    let mut field = |bit: u32| {
        (flags & bit != 0).then(|| {
            entry += 4;
            entry - 4
        })
    };
    let duration = field(0x100);
    let size = field(0x200);
    field(0x400);
    let cto = field(0x800);
    let samples = if entry == 0 {
        0
    } else {
        (trun.end - at) / entry
    };
    TrunLayout {
        count_at,
        offset_at,
        first: at,
        entry,
        duration,
        size,
        cto,
        samples,
    }
}

/// `seg` with the box `dup` inside the traf `traf` (inside the moof at 0) repeated
/// `times` times more, the traf's and moof's sizes made to match, and every trun
/// data offset moved by the bytes added (so the copies point at the same mdat bytes).
fn with_copies(seg: &[u8], traf: At, dup: At, times: usize) -> Vec<u8> {
    let added = (dup.end - dup.start) * times;
    let mut out = seg[..dup.end].to_vec();
    for _ in 0..times {
        out.extend_from_slice(&seg[dup.start..dup.end]);
    }
    out.extend_from_slice(&seg[dup.end..]);
    let grow = |b: &mut Vec<u8>, at: usize| {
        let v = be32(b, at) as usize + added;
        put32(b, at, v as u32);
    };
    grow(&mut out, 0);
    grow(&mut out, traf.start);
    for (_, _, truns) in trafs(&out) {
        for t in truns {
            if let Some(at) = trun_layout(&out, t).offset_at {
                let v = be32(&out, at).wrapping_add(added as u32);
                put32(&mut out, at, v);
            }
        }
    }
    out
}

/// Field-aware damage to the fixtures' media segments: sample counts, data offsets,
/// sample sizes, durations, composition offsets and decode times set to edge values,
/// and truns repeated over the same mdat bytes (R1 of feat/mse-bindings: byte flips
/// never reach these). Then page-built segments (`hostile::segment`) with random
/// fields.
fn semantic_cases(rng: &mut Rng) -> Vec<Case> {
    let mut out = Vec::new();
    for dir in ["av", "v64", "a"] {
        let init = fixture(dir, "init.mp4");
        let seg = fixture(dir, "seg1.m4s");
        let next = fixture(dir, "seg2.m4s");
        let mut push = |name: String, bad: Vec<u8>| {
            out.push(Case {
                name: format!("{dir} {name}"),
                appends: vec![init.clone(), bad, next.clone()],
                audio: false,
            });
        };
        let mdat_len = boxes_in(&seg, 0, seg.len())
            .iter()
            .find(|b| &b.kind == b"mdat")
            .map_or(0, |b| b.end - b.start - 8) as u32;
        for (ti, (traf, tfdt, truns)) in trafs(&seg).into_iter().enumerate() {
            if let Some(tfdt) = tfdt {
                let v1 = seg[tfdt.start + 8] == 1;
                for t in [i64::MAX as u64, u64::MAX, i64::MAX as u64 - 1000, 1 << 63] {
                    let mut bad = seg.clone();
                    if v1 {
                        bad[tfdt.start + 12..tfdt.start + 20].copy_from_slice(&t.to_be_bytes());
                    } else {
                        put32(&mut bad, tfdt.start + 12, t as u32);
                    }
                    push(format!("traf{ti} tfdt {t:#x}"), bad);
                }
            }
            for (ri, &trun) in truns.iter().enumerate() {
                let l = trun_layout(&seg, trun);
                let orig = be32(&seg, l.count_at);
                for c in [0, 1, orig + 1, orig * 2, 0x8000_0000, u32::MAX] {
                    let mut bad = seg.clone();
                    put32(&mut bad, l.count_at, c);
                    push(format!("traf{ti} trun{ri} count {c}"), bad);
                }
                if let Some(at) = l.offset_at {
                    for o in [0i32, 8, -8, i32::MIN, i32::MAX, -(trun.start as i32)] {
                        let mut bad = seg.clone();
                        put32(&mut bad, at, o as u32);
                        push(format!("traf{ti} trun{ri} data offset {o}"), bad);
                    }
                }
                let each = |bad: &mut Vec<u8>, field: Option<usize>, v: u32| {
                    if let Some(f) = field {
                        for n in 0..l.samples {
                            put32(bad, l.first + n * l.entry + f, v);
                        }
                    }
                };
                for (what, field, values) in [
                    ("size", l.size, vec![0, 1, mdat_len, 0x7fff_ffff, u32::MAX]),
                    ("duration", l.duration, vec![0, u32::MAX]),
                    ("cto", l.cto, vec![i32::MIN as u32, i32::MAX as u32]),
                ] {
                    if field.is_none() {
                        continue;
                    }
                    for v in values {
                        let mut bad = seg.clone();
                        each(&mut bad, field, v);
                        push(format!("traf{ti} trun{ri} every {what} {v:#x}"), bad);
                    }
                }
                // The same trun again and again over the same bytes.
                for times in [1, 50] {
                    push(
                        format!("traf{ti} trun{ri} repeated {times}x"),
                        with_copies(&seg, traf, trun, times),
                    );
                }
            }
        }
    }
    // Sample counts against sample sizes (R1 H3: a record per byte), on video and
    // audio: one trun of `count` samples of `size` bytes, as one append.
    for dir in ["v64", "a"] {
        let init = fixture(dir, "init.mp4");
        let id = hostile::track_id(&init);
        for count in [1u32, 2, 7, 1000, 65_536, 300_000, 1 << 20] {
            for size in [1u32, 2, 5, 17, 300] {
                let payload = count as usize * size as usize;
                if payload > 8 << 20 {
                    continue;
                }
                let seg = hostile::segment(hostile::Segment {
                    track: id,
                    duration: 1024,
                    size,
                    truns: 1,
                    count,
                    payload,
                    ..hostile::Segment::default()
                });
                out.push(Case {
                    name: format!("{dir} {count} samples of {size} B"),
                    appends: vec![init.clone(), seg],
                    audio: false,
                });
            }
        }
    }
    // Page-built segments with random fields over the v64 init.
    let init = fixture("v64", "init.mp4");
    let id = hostile::track_id(&init);
    for n in 0..120 {
        let pick = |rng: &mut Rng, v: &[u64]| v[rng.below(v.len())];
        let t0 = pick(rng, &[0, 1, i64::MAX as u64, u64::MAX, i64::MAX as u64 - 5]);
        let seg = hostile::segment(hostile::Segment {
            track: id,
            t0,
            duration: pick(rng, &[0, 1, 1000, u32::MAX as u64]) as u32,
            size: pick(rng, &[0, 1, 16, 4096, u32::MAX as u64]) as u32,
            truns: 1 + rng.below(300),
            count: pick(rng, &[0, 1, 7, 1000, u32::MAX as u64]) as u32,
            offset: [None, Some(0), Some(-16), Some(i32::MAX)][rng.below(4)],
            cto: [None, Some(0), Some(i32::MIN), Some(i32::MAX)][rng.below(4)],
            payload: rng.below(64 * 1024),
        });
        out.push(Case {
            name: format!("page-built #{n} (tfdt {t0:#x})"),
            appends: vec![init.clone(), seg],
            audio: false,
        });
    }
    out
}

/// Appends a case's bytes the way web_mse.js does: an append error resets the parser
/// (MSE §3.5.3) and later appends go on.
fn append_all(case: &Case) -> SourceBuffer {
    let mut sb = SourceBuffer::new();
    for bytes in &case.appends {
        if sb.append(bytes).is_err() {
            sb.reset_parser();
        }
    }
    sb
}

/// What a case's decoding came to: pictures out, and frames that did not decode.
#[derive(Default, Clone, Copy)]
struct Decoded {
    pictures: usize,
    errors: usize,
}

#[cfg(target_os = "macos")]
fn decode_all(sb: &SourceBuffer, audio: bool) -> Decoded {
    use rustkit_media::vt::VideoDecoder;
    let mut got = Decoded::default();
    if let Some(Codec::Avc(avcc)) = sb.codec(true) {
        let mut decoder = VideoDecoder::h264(avcc).ok();
        for frame in sb.frames(true).iter().take(MAX_DECODES) {
            let Some(d) = decoder.as_mut() else {
                break;
            };
            match d.decode(frame) {
                Ok(pictures) => got.pictures += pictures.len(),
                Err(_) => {
                    got.errors += 1;
                    // The engine's way: a new session after an error.
                    decoder = VideoDecoder::h264(avcc).ok();
                }
            }
        }
    }
    if audio {
        if let Some(Codec::Aac(asc)) = sb.codec(false) {
            if let Ok(out) = rustkit_media::audio_sync::AacOutput::new(asc) {
                for frame in sb.frames(false).iter().take(MAX_AUDIO) {
                    let _ = out.enqueue(frame);
                }
                out.set_rate(0.0);
            }
        }
    }
    got
}

#[cfg(not(target_os = "macos"))]
fn decode_all(_: &SourceBuffer, _: bool) -> Decoded {
    Decoded::default()
}

#[test]
fn junk_and_truncated_segments_never_panic_or_hang() {
    let cases = cases();
    let total = cases.len();
    assert!(total > 400, "{total} cases");
    let (tx, rx) = mpsc::channel::<(usize, Result<Decoded, String>)>();
    let names: Vec<String> = cases.iter().map(|c| c.name.clone()).collect();
    // The cases run on their own thread so a hang is seen here as silence.
    let worker = std::thread::spawn(move || {
        for (n, case) in cases.into_iter().enumerate() {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let sb = append_all(&case);
                // Never more held than was appended (each frame copies its bytes once).
                let appended: usize = case.appends.iter().map(Vec::len).sum();
                assert!(
                    sb.held_bytes() <= appended,
                    "held {} bytes of {appended} appended",
                    sb.held_bytes()
                );
                // And never more in memory than the quota (frame records included):
                // the streams' limits, each with one append's overrun.
                let frames = sb.frames(true).len() + sb.frames(false).len();
                let memory = sb.held_bytes() + frames * std::mem::size_of::<CodedFrame>();
                let bound = VIDEO_LIMIT + AUDIO_LIMIT + 2 * OVERRUN;
                assert!(memory <= bound, "{memory} bytes in memory");
                // What an element reads of it, too.
                let _ = sb.buffered(false);
                let _ = sb.buffered(true);
                let _ = sb.video_run(0.5);
                decode_all(&sb, case.audio)
            }))
            .map_err(|e| {
                e.downcast_ref::<String>()
                    .cloned()
                    .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_default()
            });
            if tx.send((n, result)).is_err() {
                return;
            }
        }
    });
    let mut panics = Vec::new();
    let mut pictures = 0;
    let mut junk_decoded = Vec::new();
    for n in 0..total {
        match rx.recv_timeout(CASE_LIMIT) {
            Ok((done, Ok(got))) => {
                pictures += got.pictures;
                // Junk slice data is a decode error, never a picture. (In the muxed
                // av set the walk over the mdat crosses audio samples and breaks the
                // NAL lengths: that is an append error, nothing reaches the decoder.)
                let name = &names[done];
                if name.contains("junk slices") && !name.starts_with("av ") && got.errors == 0 {
                    junk_decoded.push(names[done].clone());
                }
            }
            Ok((done, Err(message))) => panics.push(format!("{}: {message}", names[done])),
            Err(_) => panic!(
                "case {n} ({}) ran past {CASE_LIMIT:?}: a hang; panicked before it: {panics:#?}",
                names[n]
            ),
        }
    }
    worker.join().expect("worker");
    assert!(
        panics.is_empty(),
        "{} of {total} cases panicked: {panics:#?}",
        panics.len()
    );
    if cfg!(target_os = "macos") {
        // The damage left most frames whole: the decoder really ran.
        assert!(pictures > 1000, "{pictures} pictures decoded");
        assert!(
            junk_decoded.is_empty(),
            "junk slices decoded without an error: {junk_decoded:?}"
        );
    }
}
