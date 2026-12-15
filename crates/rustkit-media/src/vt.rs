//! VideoToolbox decode of the coded video frames a MediaSource holds (MEDIA-AVF
//! Milestone 2, `docs/design/MEDIA_AVF.md` §4.2): an H.264 `avcC` becomes a
//! `CMVideoFormatDescription`, each frame a `CMSampleBuffer`, and a
//! `VTDecompressionSession` gives back BGRA pixel buffers (§3.3's attributes), read out as
//! [`RgbaFrame`]s. Decoding is synchronous: [`VideoDecoder::decode`] returns the frames
//! the call produced.

use crate::host::{bgra_to_rgba, RgbaFrame};
use crate::mse::CodedFrame;
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_core_foundation::{CFDictionary, CFMutableDictionary, CFRetained, CFString};
use objc2_core_media::{
    kCMBlockBufferAssureMemoryNowFlag, kCMVideoCodecType_H264, CMBlockBuffer, CMFormatDescription,
    CMSampleBuffer, CMSampleTimingInfo, CMTime, CMVideoFormatDescriptionCreate,
    CMVideoFormatDescriptionCreateFromH264ParameterSets, CMVideoFormatDescriptionGetDimensions,
};
use objc2_core_video::{
    kCVImageBufferColorPrimariesKey, kCVImageBufferColorPrimaries_ITU_R_709_2,
    kCVImageBufferTransferFunctionKey, kCVImageBufferTransferFunction_ITU_R_709_2,
    kCVImageBufferYCbCrMatrixKey, kCVImageBufferYCbCrMatrix_ITU_R_709_2,
    kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_32BGRA, CVImageBuffer,
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
    CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString};
use objc2_video_toolbox::{VTDecodeFrameFlags, VTDecodeInfoFlags, VTDecompressionSession};
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};

/// Why a decoder could not be made or a frame not decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VtError {
    /// The `avcC` record is cut short or has no SPS/PPS.
    BadConfig,
    /// An OS call failed with this status.
    Os(&'static str, i32),
}

/// The microsecond timescale sample times are given to VideoToolbox in.
const TIMESCALE: i32 = 1_000_000;

pub(crate) fn cm_time(seconds: f64) -> CMTime {
    // SAFETY: a plain constructor.
    unsafe { CMTime::new((seconds * TIMESCALE as f64).round() as i64, TIMESCALE) }
}

/// An H.264 decoder for one stream configuration.
pub struct VideoDecoder {
    format: CFRetained<CMFormatDescription>,
    session: CFRetained<VTDecompressionSession>,
}

/// The parameter sets and NAL length size of an AVCDecoderConfigurationRecord
/// (ISO 14496-15 §5.3.3.1).
fn avcc_parameter_sets(avcc: &[u8]) -> Option<(Vec<&[u8]>, i32)> {
    let length_size = i32::from(*avcc.get(4)? & 3) + 1;
    let mut at = 5;
    let mut sets = Vec::new();
    for mask in [0x1f, 0xff] {
        let count = usize::from(*avcc.get(at)? & mask);
        at += 1;
        for _ in 0..count {
            let len = usize::from(u16::from_be_bytes([*avcc.get(at)?, *avcc.get(at + 1)?]));
            at += 2;
            sets.push(avcc.get(at..at + len)?);
            at += len;
        }
    }
    (sets.len() >= 2).then_some((sets, length_size))
}

impl VideoDecoder {
    /// A decoder for the H.264 stream `avcc` (the `avcC` box's payload) configures.
    pub fn h264(avcc: &[u8]) -> Result<VideoDecoder, VtError> {
        let (sets, length_size) = avcc_parameter_sets(avcc).ok_or(VtError::BadConfig)?;
        let pointers: Vec<NonNull<u8>> = sets.iter().map(|s| NonNull::from(*s).cast()).collect();
        let sizes: Vec<usize> = sets.iter().map(|s| s.len()).collect();
        let mut format: *const CMFormatDescription = ptr::null();
        // SAFETY: `pointers` and `sizes` hold `sets.len()` entries, each pointing at that many
        // bytes alive for the call; the out-pointer is a local.
        let status = unsafe {
            CMVideoFormatDescriptionCreateFromH264ParameterSets(
                None,
                sets.len(),
                NonNull::new_unchecked(pointers.as_ptr() as *mut NonNull<u8>),
                NonNull::new_unchecked(sizes.as_ptr() as *mut usize),
                length_size,
                NonNull::from(&mut format),
            )
        };
        let format = NonNull::new(format as *mut CMFormatDescription)
            .filter(|_| status == 0)
            .ok_or(VtError::Os(
                "CMVideoFormatDescriptionCreateFromH264ParameterSets",
                status,
            ))?;
        // SAFETY: a Create call's result is ours to release.
        let format = with_default_colour(unsafe { CFRetained::from_raw(format) })?;
        let attributes = bgra_attributes();
        // SAFETY: NSDictionary and CFDictionary are toll-free bridged.
        let attributes = unsafe { &*(&*attributes as *const _ as *const CFDictionary) };
        let mut session: *mut VTDecompressionSession = ptr::null_mut();
        // SAFETY: the format and attributes live for the call; no callback record, since
        // frames are decoded with an output handler.
        let status = unsafe {
            VTDecompressionSession::create(
                None,
                &format,
                None,
                Some(attributes),
                ptr::null(),
                NonNull::from(&mut session),
            )
        };
        let session = NonNull::new(session)
            .filter(|_| status == 0)
            .ok_or(VtError::Os("VTDecompressionSessionCreate", status))?;
        // SAFETY: as above.
        let session = unsafe { CFRetained::from_raw(session) };
        Ok(VideoDecoder { format, session })
    }

    /// Decodes `frame` (length-prefixed NAL units, as MP4 stores them) and returns the
    /// pictures it produced, with their presentation times in seconds. Data that does
    /// not decode (the call or a picture fails) is an error.
    pub fn decode(&mut self, frame: &CodedFrame) -> Result<Vec<(f64, RgbaFrame)>, VtError> {
        let sample = self.sample(frame)?;
        // Shared with the output handler through thread-safe cells: VideoToolbox runs it
        // on this thread today (no asynchronous flag), but may release it on its own.
        let out: Arc<Mutex<Vec<(f64, RgbaFrame)>>> = Arc::default();
        let sink = out.clone();
        // A picture that did not decode (bad data: kVTVideoDecoderBadDataErr) reports
        // its status here, not from the call.
        let failed: Arc<AtomicI32> = Arc::default();
        let failure = failed.clone();
        let handler = RcBlock::new(
            move |status: i32,
                  _info: VTDecodeInfoFlags,
                  image: *mut CVImageBuffer,
                  pts: CMTime,
                  _duration: CMTime| {
                if status != 0 {
                    failure.store(status, Ordering::Relaxed);
                    return;
                }
                if image.is_null() {
                    return;
                }
                // SAFETY: VideoToolbox hands a valid image buffer for the handler's duration.
                if let Some(picture) = unsafe { read_bgra(&*image) } {
                    sink.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push((pts.value as f64 / f64::from(pts.timescale), picture));
                }
            },
        );
        // SAFETY: the sample buffer lives for the call; without the asynchronous flag the
        // handler runs before the call returns, on this thread.
        let status = unsafe {
            self.session.decode_frame_with_output_handler(
                &sample,
                VTDecodeFrameFlags(0),
                ptr::null_mut(),
                RcBlock::as_ptr(&handler),
            )
        };
        if status != 0 {
            return Err(VtError::Os("VTDecompressionSessionDecodeFrame", status));
        }
        // SAFETY: plain call on a live session.
        unsafe { self.session.wait_for_asynchronous_frames() };
        let failure = failed.load(Ordering::Relaxed);
        if failure != 0 {
            return Err(VtError::Os("VTDecompressionOutputHandler", failure));
        }
        let frames = std::mem::take(&mut *out.lock().unwrap_or_else(|e| e.into_inner()));
        Ok(frames)
    }

    fn sample(&self, frame: &CodedFrame) -> Result<CFRetained<CMSampleBuffer>, VtError> {
        let len = frame.data.len();
        let block = block_buffer(&frame.data)?;
        let timing = CMSampleTimingInfo {
            duration: cm_time(frame.duration),
            presentationTimeStamp: cm_time(frame.pts),
            decodeTimeStamp: cm_time(frame.dts),
        };
        let mut sample: *mut CMSampleBuffer = ptr::null_mut();
        // SAFETY: one sample, one timing entry, one size entry, all locals alive for the call.
        let status = unsafe {
            CMSampleBuffer::create_ready(
                None,
                Some(&block),
                Some(&self.format),
                1,
                1,
                &timing,
                1,
                &len,
                NonNull::from(&mut sample),
            )
        };
        let sample = NonNull::new(sample)
            .filter(|_| status == 0)
            .ok_or(VtError::Os("CMSampleBufferCreateReady", status))?;
        // SAFETY: as above.
        Ok(unsafe { CFRetained::from_raw(sample) })
    }
}

/// A CoreMedia block buffer holding a copy of `data` (not empty).
pub(crate) fn block_buffer(data: &[u8]) -> Result<CFRetained<CMBlockBuffer>, VtError> {
    let len = data.len();
    if len == 0 {
        return Err(VtError::Os("CMBlockBufferCreateWithMemoryBlock", 0));
    }
    let mut block: *mut CMBlockBuffer = ptr::null_mut();
    // SAFETY: CoreMedia allocates `len` bytes itself (null memory block, assure now); the
    // out-pointer is a local.
    let status = unsafe {
        CMBlockBuffer::create_with_memory_block(
            None,
            ptr::null_mut(),
            len,
            None,
            ptr::null(),
            0,
            len,
            kCMBlockBufferAssureMemoryNowFlag,
            NonNull::from(&mut block),
        )
    };
    // SAFETY: a Create call's result is ours to release (taken before the status is
    // looked at, so a block made with a failing status is released too).
    let block = NonNull::new(block).map(|b| unsafe { CFRetained::from_raw(b) });
    let block = block
        .filter(|_| status == 0)
        .ok_or(VtError::Os("CMBlockBufferCreateWithMemoryBlock", status))?;
    // SAFETY: the block holds `len` bytes; the source is `len` bytes long.
    let status = unsafe {
        CMBlockBuffer::replace_data_bytes(
            NonNull::new_unchecked(data.as_ptr() as *mut c_void),
            &block,
            0,
            len,
        )
    };
    if status != 0 {
        return Err(VtError::Os("CMBlockBufferReplaceDataBytes", status));
    }
    Ok(block)
}

impl Drop for VideoDecoder {
    fn drop(&mut self) {
        // SAFETY: the session is ours; invalidate before the last release, as VideoToolbox asks.
        unsafe { self.session.invalidate() };
    }
}

/// `format`, or when the stream does not say its YCbCr matrix (no VUI colour description;
/// CoreMedia reads it from the SPS), a copy saying BT.709. VideoToolbox would otherwise
/// convert a small picture with BT.601, and Chrome 148 takes an unsaid colour space as
/// BT.709: the receipt's magenta frame reads (255, 0, 254), where BT.601 gives red 233
/// for 255 (`docs/diagnostics/2026-12-07/media_mse_cft148.json`, `seek.pixel_at_155`).
fn with_default_colour(
    format: CFRetained<CMFormatDescription>,
) -> Result<CFRetained<CMFormatDescription>, VtError> {
    // SAFETY: the statics are CoreVideo's constant strings; the dictionary is ours, and the
    // values set in it are CFStrings it retains.
    unsafe {
        if format.extension(kCVImageBufferYCbCrMatrixKey).is_some() {
            return Ok(format);
        }
        let extensions = format.extensions();
        let dict = CFMutableDictionary::new_copy(None, 0, extensions.as_deref())
            .ok_or(VtError::Os("CFDictionaryCreateMutableCopy", 0))?;
        for (key, value) in [
            (
                kCVImageBufferYCbCrMatrixKey,
                kCVImageBufferYCbCrMatrix_ITU_R_709_2,
            ),
            (
                kCVImageBufferColorPrimariesKey,
                kCVImageBufferColorPrimaries_ITU_R_709_2,
            ),
            (
                kCVImageBufferTransferFunctionKey,
                kCVImageBufferTransferFunction_ITU_R_709_2,
            ),
        ] {
            CFMutableDictionary::set_value(
                Some(&dict),
                key as *const CFString as *const c_void,
                value as *const CFString as *const c_void,
            );
        }
        let size = CMVideoFormatDescriptionGetDimensions(&format);
        let mut out: *const CMFormatDescription = ptr::null();
        let status = CMVideoFormatDescriptionCreate(
            None,
            kCMVideoCodecType_H264,
            size.width,
            size.height,
            Some(&dict),
            NonNull::from(&mut out),
        );
        let out = NonNull::new(out as *mut CMFormatDescription)
            .filter(|_| status == 0)
            .ok_or(VtError::Os("CMVideoFormatDescriptionCreate", status))?;
        Ok(CFRetained::from_raw(out))
    }
}

/// Pixel buffers in BGRA, the format the frame path reads (§3.3).
fn bgra_attributes() -> Retained<NSDictionary<NSString, AnyObject>> {
    // SAFETY: CFString and NSString are toll-free bridged; the key is static.
    let key = unsafe { &*(kCVPixelBufferPixelFormatTypeKey as *const CFString as *const NSString) };
    let format = NSNumber::new_u32(kCVPixelFormatType_32BGRA);
    NSDictionary::from_slices(&[key], &[&*format as &AnyObject])
}

/// A BGRA pixel buffer's pixels as RGBA.
unsafe fn read_bgra(buffer: &CVImageBuffer) -> Option<RgbaFrame> {
    unsafe {
        if CVPixelBufferGetPixelFormatType(buffer) != kCVPixelFormatType_32BGRA {
            return None;
        }
        if CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly) != 0 {
            return None;
        }
        let width = CVPixelBufferGetWidth(buffer);
        let height = CVPixelBufferGetHeight(buffer);
        let stride = CVPixelBufferGetBytesPerRow(buffer);
        let base = CVPixelBufferGetBaseAddress(buffer) as *const u8;
        let frame =
            (!base.is_null() && width > 0 && height > 0 && stride >= width * 4).then(|| {
                // SAFETY: the buffer is locked, and holds `height` rows of `stride` bytes.
                let bytes = std::slice::from_raw_parts(base, stride * height);
                RgbaFrame {
                    width: width as u32,
                    height: height as u32,
                    rgba: bgra_to_rgba(bytes, width, height, stride),
                }
            });
        CVPixelBufferUnlockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly);
        frame
    }
}

#[cfg(test)]
mod tests {
    //! Run by `cargo test -p rustkit-media --lib` on macOS: the MSE fixtures' video
    //! decoded through VideoToolbox, each frame checked against the colour the fixture
    //! generator drew (tools/media_fixtures/make_mse_fixtures.swift, COLOURS).
    use super::*;
    use crate::fmp4::Codec;
    use crate::mse::SourceBuffer;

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

    fn fixture(path: &str) -> Vec<u8> {
        std::fs::read(format!(
            "{}/../../fixtures/media/mse/{path}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    fn fed(dir: &str) -> SourceBuffer {
        let mut sb = SourceBuffer::new();
        sb.append(&fixture(&format!("{dir}/init.mp4"))).unwrap();
        for n in 1..=4 {
            sb.append(&fixture(&format!("{dir}/seg{n}.m4s"))).unwrap();
        }
        sb
    }

    fn centre(f: &RgbaFrame) -> [u8; 3] {
        let at = ((f.height / 2 * f.width + f.width / 2) * 4) as usize;
        [f.rgba[at], f.rgba[at + 1], f.rgba[at + 2]]
    }

    /// Decodes every video frame of `dir` and checks size, order and colour. H.264 at 4:2:0
    /// moves a solid colour by a few levels, so each channel gets a tolerance.
    fn decodes(dir: &str, size: (u32, u32)) {
        let sb = fed(dir);
        let Some(Codec::Avc(avcc)) = sb.codec(true) else {
            panic!("{dir}: no H.264 track")
        };
        let mut decoder = VideoDecoder::h264(avcc).unwrap();
        let frames = sb.frames(true);
        assert_eq!(frames.len(), 40, "{dir}: 4 s at 10 fps");
        let mut last = f64::NEG_INFINITY;
        for (n, frame) in frames.iter().enumerate() {
            let out = decoder.decode(frame).unwrap();
            assert_eq!(
                out.len(),
                1,
                "{dir} frame {n}: one picture per frame (all sync, no reordering)"
            );
            let (pts, picture) = &out[0];
            assert!(
                (pts - frame.pts).abs() < 1e-5 && *pts > last,
                "{dir} frame {n}: pts {pts}"
            );
            last = *pts;
            assert_eq!((picture.width, picture.height), size, "{dir} frame {n}");
            let got = centre(picture);
            let want = COLOURS[n % COLOURS.len()];
            assert!(
                got.iter()
                    .zip(want)
                    .all(|(g, w)| (i32::from(*g) - i32::from(w)).abs() <= 4),
                "{dir} frame {n}: centre {got:?}, drawn {want:?}"
            );
        }
    }

    #[test]
    fn the_muxed_fixture_decodes_to_its_colours() {
        decodes("av", (64, 48));
    }

    /// The picture a time shows, decoded as the engine decodes it (`decode_shown`): the
    /// run from its sync frame, with the configuration `video_run` gives for that run.
    fn shown_size(sb: &SourceBuffer, t: f64) -> Result<(u32, u32), String> {
        let (codec, frames, shown) = sb.video_run(t).ok_or("no run")?;
        let Codec::Avc(avcc) = codec else {
            return Err("no H.264 track".into());
        };
        let mut decoder = VideoDecoder::h264(avcc).map_err(|e| format!("{e:?}"))?;
        let mut last = None;
        for frame in frames {
            for (pts, picture) in decoder.decode(frame).map_err(|e| format!("{e:?}"))? {
                if (pts - shown).abs() < 1e-3 {
                    last = Some((picture.width, picture.height));
                }
            }
        }
        last.ok_or_else(|| "no picture".into())
    }

    /// A quality switch (YouTube, real window 12-08: 480p, then a 1080p init segment
    /// while the position was still in the 480p frames, then MEDIA_ERR_DECODE at the
    /// next frame shown). The frames buffered before a new init segment were coded with
    /// the old configuration and must decode with it, and the new ones with the new one.
    #[test]
    fn frames_from_before_a_quality_switch_decode_with_their_own_configuration() {
        let mut sb = SourceBuffer::new();
        sb.append(&fixture("v64/init.mp4")).unwrap();
        sb.append(&fixture("v64/seg1.m4s")).unwrap();
        sb.append(&fixture("v64/seg2.m4s")).unwrap();
        sb.append(&fixture("v128/init.mp4")).unwrap();
        sb.append(&fixture("v128/seg3.m4s")).unwrap();
        sb.append(&fixture("v128/seg4.m4s")).unwrap();
        assert_eq!(
            shown_size(&sb, 0.55),
            Ok((64, 48)),
            "a v64 frame, before the switch"
        );
        assert_eq!(
            shown_size(&sb, 1.55),
            Ok((64, 48)),
            "a v64 frame, before the switch"
        );
        assert_eq!(
            shown_size(&sb, 2.55),
            Ok((128, 96)),
            "a v128 frame, after the switch"
        );
        assert_eq!(
            shown_size(&sb, 3.55),
            Ok((128, 96)),
            "a v128 frame, after the switch"
        );
    }

    #[test]
    fn both_video_renditions_decode_at_their_sizes() {
        decodes("v64", (64, 48));
        decodes("v128", (128, 96));
    }

    #[test]
    fn a_short_avcc_is_a_config_error() {
        assert_eq!(
            VideoDecoder::h264(&[1, 0x42, 0xc0, 0x0a, 0xff, 0xe1]).err(),
            Some(VtError::BadConfig)
        );
    }
}
