//! Media segments a page builds field by field to hurt the parser (MEDIA-AVF M2, R1
//! of feat/mse-bindings): every `trun` of a fragment pointing at the same `mdat` bytes
//! (a few hundred kilobytes appended, a hundred megabytes held), and decode times near
//! `i64::MAX` (an add that overflows). Each must be the normal append error or a
//! bounded result, never a panic and never more bytes held than were appended.
//!
//! The segments are built here box by box: `segment` writes
//! `moof { mfhd, traf { tfhd, tfdt, trun* } } mdat`, with the fields under test chosen
//! by the caller. The builders are shared with `mse_fuzz.rs`'s semantic cases.
//!
//! Run by `cargo test -p rustkit-media --test mse_hostile`.

mod hostile;

use hostile::{fixture, segment, track_id, Segment};
use rustkit_media::mse::SourceBuffer;

fn fed_init() -> (SourceBuffer, u32) {
    let init = fixture("v64", "init.mp4");
    let mut sb = SourceBuffer::new();
    sb.append(&init).expect("init");
    (sb, track_id(&init))
}

#[test]
fn truns_over_the_same_mdat_bytes_hold_no_more_than_was_appended() {
    let (mut sb, id) = fed_init();
    let payload = 256 * 1024;
    // 400 truns, each one sample covering the whole mdat (data offset to its start).
    let seg = segment(Segment {
        track: id,
        size: payload as u32,
        truns: 400,
        count: 1,
        payload,
        ..Segment::default()
    });
    let room = sb.evict(0.0, seg.len());
    assert!(
        room,
        "the quota check sees an append of {} bytes",
        seg.len()
    );
    let _ = sb.append(&seg);
    assert!(
        sb.held_bytes() <= seg.len(),
        "held {} bytes after a {}-byte append",
        sb.held_bytes(),
        seg.len()
    );
}

#[test]
fn a_sample_count_past_the_mdat_is_an_error_not_a_loop() {
    let (mut sb, id) = fed_init();
    // One trun claiming 2^32 - 1 one-byte samples over 64 bytes.
    let seg = segment(Segment {
        track: id,
        size: 1,
        truns: 1,
        count: u32::MAX,
        payload: 64,
        ..Segment::default()
    });
    assert!(sb.append(&seg).is_err());
    assert_eq!(sb.held_bytes(), 0, "nothing of a refused segment is kept");
}

#[test]
fn a_decode_time_near_i64_max_is_an_append_error() {
    let (mut sb, id) = fed_init();
    let seg = segment(Segment {
        track: id,
        t0: i64::MAX as u64,
        size: 16,
        truns: 1,
        count: 2,
        payload: 64,
        ..Segment::default()
    });
    assert!(sb.append(&seg).is_err());
}

#[test]
fn a_composition_offset_past_i64_is_an_append_error() {
    let (mut sb, id) = fed_init();
    let seg = segment(Segment {
        track: id,
        t0: i64::MAX as u64 - 10,
        size: 16,
        truns: 1,
        count: 1,
        payload: 64,
        cto: Some(i32::MAX),
        ..Segment::default()
    });
    assert!(sb.append(&seg).is_err());
}

#[test]
fn a_decode_time_past_i64_is_an_append_error() {
    let (mut sb, id) = fed_init();
    // tfdt v1 is unsigned: u64::MAX does not fit a signed media time.
    let seg = segment(Segment {
        track: id,
        t0: u64::MAX,
        size: 16,
        truns: 1,
        count: 1,
        payload: 64,
        ..Segment::default()
    });
    assert!(sb.append(&seg).is_err());
}

#[test]
fn a_moof_followed_by_a_moof_is_an_append_error() {
    let (mut sb, id) = fed_init();
    let seg = segment(Segment {
        track: id,
        size: 16,
        truns: 1,
        count: 1,
        payload: 64,
        ..Segment::default()
    });
    // moof, moof, mdat: the first moof's data does not follow it.
    let moof_len = u32::from_be_bytes([seg[0], seg[1], seg[2], seg[3]]) as usize;
    let mut bad = seg[..moof_len].to_vec();
    bad.extend_from_slice(&seg);
    assert!(sb.append(&bad).is_err());
}

/// What a buffer holds in memory: its bytes (frames' and unparsed) and a frame record
/// per coded frame.
fn memory_held(sb: &SourceBuffer) -> usize {
    let frames = sb.frames(true).len() + sb.frames(false).len();
    sb.held_bytes() + frames * std::mem::size_of::<rustkit_media::mse::CodedFrame>()
}

fn fed(dir: &str) -> (SourceBuffer, u32) {
    let init = fixture(dir, "init.mp4");
    let mut sb = SourceBuffer::new();
    sb.append(&init).expect("init");
    (sb, track_id(&init))
}

/// One trun of `count` samples of `size` zero bytes each, `duration` apart.
fn tiny(id: u32, count: u32, size: u32, duration: u32) -> Vec<u8> {
    segment(Segment {
        track: id,
        duration,
        size,
        truns: 1,
        count,
        payload: (count * size) as usize,
        ..Segment::default()
    })
}

const RECEIPT: &str = include_str!("../../../docs/diagnostics/2026-12-07/media_mse_cft148.json");

fn chrome(case: &str) -> serde_json::Value {
    let v: serde_json::Value = serde_json::from_str(RECEIPT).unwrap();
    assert_eq!(v["chrome"], "148.0.7778.216");
    v["cases"]["tiny_samples"][case].clone()
}

/// R1 H3 (delta at 0c859b1a5): a trun of one-byte samples made a frame record per
/// input byte (1 MiB in, ~274 MB held). H.264 samples are length-prefixed NAL units,
/// and Chrome 148 refuses one shorter than its length (tiny_samples video_1B, and
/// video_5B: a zero length): the append errors, nothing is held.
#[test]
fn a_mib_of_one_byte_video_samples_holds_at_most_twice_its_size() {
    assert!(chrome("video_1B")["buffered"]
        .as_array()
        .unwrap()
        .is_empty());
    let (mut sb, id) = fed("v64");
    let seg = tiny(id, 1 << 20, 1, 1000);
    let result = sb.append(&seg);
    assert!(result.is_err(), "Chrome refuses it: {result:?}");
    assert!(
        memory_held(&sb) <= 2 * seg.len(),
        "{} bytes held from a {}-byte append",
        memory_held(&sb),
        seg.len()
    );
}

#[test]
fn zero_length_nal_units_are_refused() {
    assert!(chrome("video_5B")["buffered"]
        .as_array()
        .unwrap()
        .is_empty());
    let (mut sb, id) = fed("v64");
    assert!(sb.append(&tiny(id, 64, 5, 1000)).is_err());
}

/// AAC samples are not length-prefixed: Chrome 148 takes 100,000 one-byte samples
/// (tiny_samples audio_1B_many, buffered to 2321.9476 s). Each frame is charged its
/// bytes and its record against the stream's quota as it is parsed, so a MiB of them
/// (a frame record each, past the 12 MiB audio quota) is refused before it is held.
#[test]
fn a_mib_of_one_byte_audio_samples_is_refused_before_it_is_held() {
    let (mut sb, id) = fed("a");
    let seg = tiny(id, 1 << 20, 1, 1024);
    let _ = sb.append(&seg);
    assert!(
        memory_held(&sb) <= 2 * seg.len(),
        "{} bytes held from a {}-byte append",
        memory_held(&sb),
        seg.len()
    );
}

#[test]
fn a_hundred_thousand_one_byte_audio_samples_buffer_as_in_chrome() {
    let want = chrome("audio_1B_many");
    let (mut sb, id) = fed("a");
    sb.append(&tiny(id, 100_000, 1, 1024))
        .expect("Chrome takes it");
    let end = sb.buffered(false).last().map(|r| r.1).unwrap_or(0.0);
    let want_end = want["buffered"][0][1].as_f64().unwrap();
    assert!((end - want_end).abs() < 1e-3, "{end} vs Chrome {want_end}");
}
