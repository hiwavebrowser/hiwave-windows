//! AAC output for MediaSource (MEDIA-AVF Milestone 2, `docs/design/MEDIA_AVF.md` §4.2):
//! coded AAC frames go to an `AVSampleBufferAudioRenderer`, which decodes and plays them,
//! under an `AVSampleBufferRenderSynchronizer`, whose clock is the media clock video
//! follows. Start, pause, rate and seek are the synchronizer's; a seek flushes the
//! renderer and enqueues again from the new time.

use crate::mse::CodedFrame;
use crate::vt::{block_buffer, cm_time, VtError};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_audio_toolbox::{
    kAudioConverterDecompressionMagicCookie, AudioConverterDispose,
    AudioConverterFillComplexBuffer, AudioConverterNew, AudioConverterRef,
    AudioConverterSetProperty,
};
use objc2_av_foundation::{
    AVQueuedSampleBufferRendering, AVQueuedSampleBufferRenderingStatus,
    AVSampleBufferAudioRenderer, AVSampleBufferRenderSynchronizer,
};
use objc2_core_audio_types::{
    kAudioFormatFlagIsFloat, kAudioFormatFlagIsPacked, kAudioFormatLinearPCM, kAudioFormatMPEG4AAC,
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, AudioStreamPacketDescription,
};
use objc2_core_foundation::CFRetained;
use objc2_core_media::{
    CMAudioFormatDescriptionCreate, CMAudioSampleBufferCreateReadyWithPacketDescriptions,
    CMFormatDescription, CMSampleBuffer,
};
use std::ffi::c_void;
use std::ptr::{self, NonNull};

/// The sampling frequencies an AudioSpecificConfig indexes (ISO 14496-3 1.6.3.4).
const RATES: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

/// An AudioSpecificConfig's sample rate and channel count (explicit rates and channel
/// configuration 0 are not handled: `None`).
fn asc_format(asc: &[u8]) -> Option<(u32, u32)> {
    let bits = u16::from_be_bytes([*asc.first()?, *asc.get(1)?]);
    let rate = *RATES.get(usize::from((bits >> 7) & 0xf))?;
    let channels = u32::from((bits >> 3) & 0xf);
    (channels > 0).then_some((rate, channels))
}

/// The `esds` ES_Descriptor around `asc` (ISO 14496-1 7.2.6.5): the magic cookie
/// CoreAudio's AAC decoder reads.
fn esds_cookie(asc: &[u8]) -> Vec<u8> {
    let mut dsi = vec![0x05, asc.len() as u8];
    dsi.extend_from_slice(asc);
    // objectTypeIndication 0x40 (MPEG-4 audio), streamType 5 (audio) << 2 | 1, buffer
    // size and bitrates 0.
    let mut dcd = vec![
        0x04,
        (13 + dsi.len()) as u8,
        0x40,
        0x15,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
    ];
    dcd.extend_from_slice(&dsi);
    let mut es = vec![0x03, (3 + dcd.len() + 3) as u8, 0, 0, 0];
    es.extend_from_slice(&dcd);
    es.extend_from_slice(&[0x06, 0x01, 0x02]);
    es
}

/// The AAC stream format `asc` describes (1024 samples a packet).
fn aac_asbd(asc: &[u8]) -> Result<AudioStreamBasicDescription, VtError> {
    if asc.len() > crate::fmp4::MAX_ASC {
        // esds_cookie writes its length in one byte.
        return Err(VtError::BadConfig);
    }
    let (rate, channels) = asc_format(asc).ok_or(VtError::BadConfig)?;
    Ok(AudioStreamBasicDescription {
        mSampleRate: f64::from(rate),
        mFormatID: kAudioFormatMPEG4AAC,
        mFormatFlags: 0,
        mBytesPerPacket: 0,
        mFramesPerPacket: 1024,
        mBytesPerFrame: 0,
        mChannelsPerFrame: channels,
        mBitsPerChannel: 0,
        mReserved: 0,
    })
}

/// The AAC packets an input callback hands AudioConverter, one a call.
struct Packets<'a> {
    packets: &'a [&'a [u8]],
    next: usize,
    desc: AudioStreamPacketDescription,
}

unsafe extern "C-unwind" fn next_packet(
    _converter: AudioConverterRef,
    count: NonNull<u32>,
    data: NonNull<AudioBufferList>,
    descs: *mut *mut AudioStreamPacketDescription,
    user: *mut c_void,
) -> i32 {
    // SAFETY: `user` is the `Packets` decode_aac passed, alive for the fill call; the
    // other pointers are AudioConverter's own for this call.
    unsafe {
        let feed = &mut *(user as *mut Packets<'_>);
        let Some(packet) = feed.packets.get(feed.next) else {
            *count.as_ptr() = 0;
            return 0;
        };
        feed.next += 1;
        let list = &mut *data.as_ptr();
        list.mNumberBuffers = 1;
        list.mBuffers[0].mData = packet.as_ptr() as *mut c_void;
        list.mBuffers[0].mDataByteSize = packet.len() as u32;
        feed.desc = AudioStreamPacketDescription {
            mStartOffset: 0,
            mVariableFramesInPacket: 0,
            mDataByteSize: packet.len() as u32,
        };
        if !descs.is_null() {
            *descs = &mut feed.desc;
        }
        *count.as_ptr() = 1;
        0
    }
}

/// Decodes AAC `packets` of the stream `asc` describes to interleaved 32-bit float PCM
/// through AudioConverter, with the format and magic cookie [`AacOutput`] gives the
/// renderer: what the renderer is handed decodes, and to what.
pub fn decode_aac(asc: &[u8], packets: &[&[u8]]) -> Result<Vec<f32>, VtError> {
    let source = aac_asbd(asc)?;
    let channels = source.mChannelsPerFrame;
    let pcm = AudioStreamBasicDescription {
        mSampleRate: source.mSampleRate,
        mFormatID: kAudioFormatLinearPCM,
        mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
        mBytesPerPacket: 4 * channels,
        mFramesPerPacket: 1,
        mBytesPerFrame: 4 * channels,
        mChannelsPerFrame: channels,
        mBitsPerChannel: 32,
        mReserved: 0,
    };
    let mut converter: AudioConverterRef = ptr::null_mut();
    // SAFETY: both descriptions are locals; the out-pointer is a local.
    let status = unsafe {
        AudioConverterNew(
            NonNull::from(&source),
            NonNull::from(&pcm),
            NonNull::from(&mut converter),
        )
    };
    if status != 0 || converter.is_null() {
        return Err(VtError::Os("AudioConverterNew", status));
    }
    let cookie = esds_cookie(asc);
    let mut feed = Packets {
        packets,
        next: 0,
        desc: AudioStreamPacketDescription {
            mStartOffset: 0,
            mVariableFramesInPacket: 0,
            mDataByteSize: 0,
        },
    };
    let mut out = Vec::new();
    let mut chunk = vec![0f32; 4096 * channels as usize];
    // SAFETY: the converter is ours until disposed below; the cookie, feed and chunk are
    // locals alive for every call that sees them.
    let result = unsafe {
        let status = AudioConverterSetProperty(
            converter,
            kAudioConverterDecompressionMagicCookie,
            cookie.len() as u32,
            NonNull::new_unchecked(cookie.as_ptr() as *mut c_void),
        );
        if status != 0 {
            Err(VtError::Os("AudioConverterSetProperty", status))
        } else {
            loop {
                let mut frames = 4096u32;
                let mut list = AudioBufferList {
                    mNumberBuffers: 1,
                    mBuffers: [AudioBuffer {
                        mNumberChannels: channels,
                        mDataByteSize: (chunk.len() * 4) as u32,
                        mData: chunk.as_mut_ptr() as *mut c_void,
                    }],
                };
                let status = AudioConverterFillComplexBuffer(
                    converter,
                    Some(next_packet),
                    &mut feed as *mut Packets<'_> as *mut c_void,
                    NonNull::from(&mut frames),
                    NonNull::from(&mut list),
                    ptr::null_mut(),
                );
                if status != 0 {
                    break Err(VtError::Os("AudioConverterFillComplexBuffer", status));
                }
                if frames == 0 {
                    break Ok(());
                }
                out.extend_from_slice(&chunk[..(frames * channels) as usize]);
            }
        }
    };
    // SAFETY: made above, not used after.
    unsafe { AudioConverterDispose(converter) };
    result.map(|()| out)
}

/// One AAC stream's renderer and the synchronizer that clocks it.
pub struct AacOutput {
    format: CFRetained<CMFormatDescription>,
    renderer: Retained<AVSampleBufferAudioRenderer>,
    sync: Retained<AVSampleBufferRenderSynchronizer>,
}

impl AacOutput {
    /// An output for the AAC stream `asc` (the AudioSpecificConfig) describes, paused at 0.
    pub fn new(asc: &[u8]) -> Result<AacOutput, VtError> {
        let asbd = aac_asbd(asc)?;
        let cookie = esds_cookie(asc);
        let mut format: *const CMFormatDescription = ptr::null();
        // SAFETY: the description and cookie are locals alive for the call.
        let status = unsafe {
            CMAudioFormatDescriptionCreate(
                None,
                NonNull::from(&asbd),
                0,
                ptr::null(),
                cookie.len(),
                cookie.as_ptr() as *const c_void,
                None,
                NonNull::from(&mut format),
            )
        };
        let format = NonNull::new(format as *mut CMFormatDescription)
            .filter(|_| status == 0)
            .ok_or(VtError::Os("CMAudioFormatDescriptionCreate", status))?;
        // SAFETY: a Create call's result is ours to release.
        let format = unsafe { CFRetained::from_raw(format) };
        // SAFETY: plain constructors and setters; the renderer conforms to the protocol.
        let (renderer, sync) = unsafe {
            let renderer = AVSampleBufferAudioRenderer::new();
            let sync = AVSampleBufferRenderSynchronizer::new();
            sync.addRenderer(ProtocolObject::from_ref(&*renderer));
            (renderer, sync)
        };
        Ok(AacOutput {
            format,
            renderer,
            sync,
        })
    }

    /// Silences the output (the element's `muted`); the clock runs the same.
    pub fn set_muted(&self, muted: bool) {
        // SAFETY: plain setter.
        unsafe { self.renderer.setMuted(muted) };
    }

    /// The output volume, 0 to 1 (the element's `volume`).
    pub fn set_volume(&self, volume: f32) {
        // SAFETY: plain setter.
        unsafe { self.renderer.setVolume(volume) };
    }

    /// Queues one AAC frame (one packet of 1024 samples).
    pub fn enqueue(&self, frame: &CodedFrame) -> Result<(), VtError> {
        let block = block_buffer(&frame.data)?;
        let packet = AudioStreamPacketDescription {
            mStartOffset: 0,
            mVariableFramesInPacket: 0,
            mDataByteSize: frame.data.len() as u32,
        };
        let mut sample: *mut CMSampleBuffer = ptr::null_mut();
        // SAFETY: one packet, described by a local alive for the call.
        let status = unsafe {
            CMAudioSampleBufferCreateReadyWithPacketDescriptions(
                None,
                &block,
                &self.format,
                1,
                cm_time(frame.pts),
                &packet,
                NonNull::from(&mut sample),
            )
        };
        let sample = NonNull::new(sample)
            .filter(|_| status == 0)
            .ok_or(VtError::Os(
                "CMAudioSampleBufferCreateReadyWithPacketDescriptions",
                status,
            ))?;
        // SAFETY: as above; the renderer retains what it queues.
        unsafe {
            let sample = CFRetained::from_raw(sample);
            self.renderer.enqueueSampleBuffer(&sample);
        }
        Ok(())
    }

    /// Plays from `time` at `rate` (0 pauses there).
    pub fn set_rate_at(&self, rate: f32, time: f64) {
        // SAFETY: plain call.
        unsafe { self.sync.setRate_time(rate, cm_time(time)) };
    }

    /// Changes the rate from the current time (0 pauses).
    pub fn set_rate(&self, rate: f32) {
        // SAFETY: plain setter.
        unsafe { self.sync.setRate(rate) };
    }

    /// The media clock, in seconds.
    pub fn time(&self) -> f64 {
        // SAFETY: plain getter.
        let t = unsafe { self.sync.currentTime() };
        if t.timescale > 0 {
            t.value as f64 / f64::from(t.timescale)
        } else {
            f64::NAN
        }
    }

    /// A seek: pauses at `time` and drops everything queued; the caller enqueues the
    /// frames from `time` on.
    pub fn seek(&self, time: f64) {
        self.set_rate_at(0.0, time);
        // SAFETY: plain call.
        unsafe { self.renderer.flush() };
    }

    /// The renderer is decoding what it was given (not failed, not idle).
    pub fn rendering(&self) -> bool {
        // SAFETY: plain getters.
        unsafe {
            self.renderer.status() == AVQueuedSampleBufferRenderingStatus::Rendering
                && self.renderer.error().is_none()
        }
    }

    /// The renderer gave up on the stream.
    pub fn failed(&self) -> bool {
        // SAFETY: plain getter.
        unsafe { self.renderer.status() == AVQueuedSampleBufferRenderingStatus::Failed }
    }
}

#[cfg(test)]
mod tests {
    //! Run by `cargo test -p rustkit-media --lib` on macOS: the MSE fixtures' AAC track
    //! (44.1 kHz mono, 4 s) through the renderer and synchronizer, muted. The checks read
    //! the synchronizer's clock and the renderer's status, not sound, with wall-clock
    //! windows wide enough for a loaded machine.
    use super::*;
    use crate::fmp4::Codec;
    use crate::mse::SourceBuffer;
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    fn fixture(path: &str) -> Vec<u8> {
        std::fs::read(format!(
            "{}/../../fixtures/media/mse/{path}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    fn audio() -> SourceBuffer {
        let mut sb = SourceBuffer::new();
        sb.append(&fixture("a/init.mp4")).unwrap();
        for n in 1..=5 {
            sb.append(&fixture(&format!("a/seg{n}.m4s"))).unwrap();
        }
        sb
    }

    /// An output with every frame from `from` seconds on queued, muted.
    fn output(sb: &SourceBuffer, from: f64) -> AacOutput {
        let Some(Codec::Aac(asc)) = sb.codec(false) else {
            panic!("no AAC track")
        };
        let out = AacOutput::new(asc).unwrap();
        out.set_muted(true);
        for f in sb
            .frames(false)
            .iter()
            .filter(|f| f.pts + f.duration > from)
        {
            out.enqueue(f).unwrap();
        }
        out
    }

    /// Waits up to 2 s for `cond`.
    fn until(cond: impl Fn() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(2) {
            if cond() {
                return true;
            }
            sleep(Duration::from_millis(10));
        }
        cond()
    }

    /// What the engine feeds for [from, to) (`feed_mse_audio`): the configuration
    /// `audio_run` gives with its frames, its (rate, channels), the frames' times, and the
    /// interleaved samples each packet decodes to with that configuration.
    fn fed_window(sb: &SourceBuffer, from: f64, to: f64) -> ((u32, u32), Vec<f64>, Vec<usize>) {
        let Some((Codec::Aac(asc), frames)) = sb.audio_run(from, to) else {
            panic!("no AAC track")
        };
        let decoded = frames
            .iter()
            .map(|f| decode_aac(asc, &[&f.data[..]]).map_or(0, |pcm| pcm.len()))
            .collect();
        (
            asc_format(asc).unwrap(),
            frames.iter().map(|f| f.pts).collect(),
            decoded,
        )
    }

    /// An audio quality switch: 44.1 kHz mono for [0, 2) s, then an init segment for
    /// 22.05 kHz stereo and its frames for [2, 4) s (the same bug as video's, found by
    /// YouTube's video switch in the real window 12-08). The frames buffered before the
    /// switch decode with their own configuration (1024 mono samples a packet), the ones
    /// after with the new one (1024 stereo frames: 2048 samples), and one feed never
    /// mixes the two.
    #[test]
    fn audio_from_before_a_quality_switch_decodes_with_its_own_configuration() {
        let mut sb = SourceBuffer::new();
        sb.append(&fixture("a/init.mp4")).unwrap();
        sb.append(&fixture("a/seg1.m4s")).unwrap();
        sb.append(&fixture("a/seg2.m4s")).unwrap();
        sb.append(&fixture("a22s/init.mp4")).unwrap();
        sb.append(&fixture("a22s/seg3.m4s")).unwrap();
        sb.append(&fixture("a22s/seg4.m4s")).unwrap();
        let (format, _, decoded) = fed_window(&sb, 0.2, 0.6);
        assert_eq!(format, (44100, 1), "before the switch");
        assert!(decoded.iter().all(|&n| n == 1024), "{decoded:?}");
        let (format, _, decoded) = fed_window(&sb, 2.2, 2.6);
        assert_eq!(format, (22050, 2), "after the switch");
        assert!(decoded.iter().all(|&n| n == 2048), "{decoded:?}");
        let (format, times, _) = fed_window(&sb, 1.8, 2.4);
        assert_eq!(
            format,
            (44100, 1),
            "a feed across the switch starts in the old one"
        );
        assert!(
            times.iter().all(|&t| t < 2.0),
            "and stops at the switch: {times:?}"
        );
    }

    #[test]
    fn the_fixture_config_is_44k1_mono_and_builds_its_cookie() {
        let sb = audio();
        let Some(Codec::Aac(asc)) = sb.codec(false) else {
            panic!("no AAC track")
        };
        assert_eq!(asc_format(asc), Some((44100, 1)));
        let cookie = esds_cookie(asc);
        assert_eq!(cookie[0], 0x03);
        assert_eq!(usize::from(cookie[1]) + 2, cookie.len());
        assert_eq!(
            &cookie[cookie.len() - 3 - asc.len()..cookie.len() - 3],
            &asc[..]
        );
        assert!(AacOutput::new(&[0x12]).is_err());
        // A config too long for the cookie's one-byte lengths is refused, not cut.
        let mut long = asc.clone();
        long.resize(300, 0);
        assert!(AacOutput::new(&long).is_err());
    }

    /// The bytes the renderer is given decode to the fixture's tone: a 440 Hz sine at
    /// -12 dBFS (make_mse_fixtures.swift), counted by upward zero crossings (within 2%)
    /// and RMS level.
    #[test]
    fn the_track_decodes_to_the_440_hz_tone() {
        let sb = audio();
        let Some(Codec::Aac(asc)) = sb.codec(false) else {
            panic!("no AAC track")
        };
        let packets: Vec<&[u8]> = sb.frames(false).iter().map(|f| &f.data[..]).collect();
        let pcm = decode_aac(asc, &packets).unwrap();
        let seconds = pcm.len() as f64 / 44100.0;
        assert!(seconds > 3.9, "decoded {seconds} s");
        // Skip the decoder's first frame (priming) and the last.
        let body = &pcm[2048..pcm.len() - 2048];
        let ups = body
            .windows(2)
            .filter(|w| w[0] < 0.0 && w[1] >= 0.0)
            .count() as f64;
        let hz = ups / (body.len() as f64 / 44100.0);
        assert!((hz - 440.0).abs() <= 440.0 * 0.02, "{hz} Hz");
        let rms =
            (body.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>() / body.len() as f64).sqrt();
        let want = 10f64.powf(-12.0 / 20.0) / 2f64.sqrt();
        assert!(
            (rms - want).abs() <= want * 0.1,
            "rms {rms}, a -12 dBFS sine {want}"
        );
    }

    #[test]
    fn junk_packets_do_not_decode() {
        let sb = audio();
        let Some(Codec::Aac(asc)) = sb.codec(false) else {
            panic!("no AAC track")
        };
        let junk: Vec<Vec<u8>> = sb
            .frames(false)
            .iter()
            .map(|f| vec![0xa5; f.data.len()])
            .collect();
        let packets: Vec<&[u8]> = junk.iter().map(|j| &j[..]).collect();
        assert!(decode_aac(asc, &packets).is_err());
    }

    #[test]
    fn the_renderer_takes_the_track_and_the_clock_starts_and_pauses() {
        let sb = audio();
        let out = output(&sb, 0.0);
        assert!(
            until(|| out.rendering()),
            "renderer status: decoding the queued AAC"
        );
        assert_eq!(out.time(), 0.0, "paused at 0 before start");
        out.set_rate_at(1.0, 0.0);
        assert!(until(|| out.time() > 0.2), "clock started: {}", out.time());
        out.set_rate(0.0);
        let paused = out.time();
        sleep(Duration::from_millis(200));
        assert_eq!(out.time(), paused, "paused clock stands");
        assert!(!out.failed());
    }

    #[test]
    fn rate_two_runs_the_clock_twice_as_fast() {
        let sb = audio();
        let out = output(&sb, 0.0);
        assert!(until(|| out.rendering()));
        out.set_rate_at(2.0, 0.0);
        assert!(until(|| out.time() > 0.05), "clock started");
        let (t0, w0) = (out.time(), Instant::now());
        sleep(Duration::from_millis(400));
        let (t1, wall) = (out.time(), w0.elapsed().as_secs_f64());
        let ratio = (t1 - t0) / wall;
        assert!((1.6..=2.4).contains(&ratio), "media/wall {ratio}");
        out.set_rate(0.0);
    }

    #[test]
    fn a_seek_flushes_and_plays_on_from_the_new_time() {
        let sb = audio();
        let out = output(&sb, 0.0);
        assert!(until(|| out.rendering()));
        out.set_rate_at(1.0, 0.0);
        assert!(until(|| out.time() > 0.1));
        out.seek(2.0);
        assert_eq!(out.time(), 2.0, "paused at the seek target");
        for f in sb.frames(false).iter().filter(|f| f.pts + f.duration > 2.0) {
            out.enqueue(f).unwrap();
        }
        assert!(until(|| out.rendering()));
        out.set_rate(1.0);
        assert!(
            until(|| out.time() > 2.15),
            "plays on from 2: {}",
            out.time()
        );
        assert!(
            out.time() < 3.5,
            "from the seek target, not the old position: {}",
            out.time()
        );
        out.set_rate(0.0);
        assert!(!out.failed());
    }
}
