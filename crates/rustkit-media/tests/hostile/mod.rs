//! Builders for hand-made fragmented-MP4 media segments (shared by `mse_hostile.rs`
//! and `mse_fuzz.rs`).

#![allow(dead_code)]

use rustkit_media::fmp4;

pub fn fixture(dir: &str, name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/../../fixtures/media/mse/{dir}/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("fixture")
}

pub fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    v.extend_from_slice(kind);
    v.extend_from_slice(body);
    v
}

pub fn full(kind: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut b = (((version as u32) << 24) | flags).to_be_bytes().to_vec();
    b.extend_from_slice(body);
    bx(kind, &b)
}

/// The first track's id in an init segment.
pub fn track_id(init: &[u8]) -> u32 {
    let (boxes, _) = fmp4::split_boxes(init).expect("boxes");
    let moov = boxes.iter().find(|b| &b.kind == b"moov").expect("moov");
    fmp4::parse_init(init, moov.range.clone())
        .expect("init")
        .tracks[0]
        .id
}

/// What [`segment`] writes.
#[derive(Clone, Copy)]
pub struct Segment {
    pub track: u32,
    /// `tfdt` (version 1).
    pub t0: u64,
    /// The default sample duration (`tfhd`).
    pub duration: u32,
    /// The default sample size (`tfhd`).
    pub size: u32,
    /// How many `trun`s, each with `count` samples.
    pub truns: usize,
    pub count: u32,
    /// Each trun's data offset from the moof; None: the mdat payload's start.
    pub offset: Option<i32>,
    /// Each sample's composition offset (`trun` flag 0x800); None: none written.
    pub cto: Option<i32>,
    /// The mdat's payload length (zeros).
    pub payload: usize,
}

impl Default for Segment {
    fn default() -> Self {
        Segment {
            track: 1,
            t0: 0,
            duration: 1000,
            size: 16,
            truns: 1,
            count: 1,
            offset: None,
            cto: None,
            payload: 64,
        }
    }
}

/// `moof { mfhd, traf { tfhd (base is the moof; default duration and size), tfdt v1,
/// trun* (data offset; composition offsets if asked) } } mdat`.
pub fn segment(s: Segment) -> Vec<u8> {
    let build = |off: i32| {
        let mut tfhd = s.track.to_be_bytes().to_vec();
        tfhd.extend_from_slice(&s.duration.to_be_bytes());
        tfhd.extend_from_slice(&s.size.to_be_bytes());
        let mut traf = full(b"tfhd", 0, 0x2_0000 | 0x8 | 0x10, &tfhd);
        traf.extend(full(b"tfdt", 1, 0, &s.t0.to_be_bytes()));
        for _ in 0..s.truns {
            let mut t = s.count.to_be_bytes().to_vec();
            t.extend_from_slice(&s.offset.unwrap_or(off).to_be_bytes());
            let mut flags = 0x1;
            if let Some(cto) = s.cto {
                flags |= 0x800;
                // One composition offset per sample (bounded: a huge count writes 16).
                for _ in 0..s.count.min(16) {
                    t.extend_from_slice(&cto.to_be_bytes());
                }
            }
            traf.extend(full(b"trun", 0, flags, &t));
        }
        let mut moof = full(b"mfhd", 0, 0, &1u32.to_be_bytes());
        moof.extend(bx(b"traf", &traf));
        bx(b"moof", &moof)
    };
    let moof_len = build(0).len();
    let mut out = build((moof_len + 8) as i32);
    out.extend(bx(b"mdat", &vec![0u8; s.payload]));
    out
}
