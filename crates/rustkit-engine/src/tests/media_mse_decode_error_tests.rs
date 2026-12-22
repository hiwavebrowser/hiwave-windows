//! MSE decode errors (MEDIA-AVF M2): a media segment whose boxes and NAL lengths are
//! intact but whose H.264 slice data is junk appends fine (the parser accepts it) and
//! fails in the decoder. The element takes `MEDIA_ERR_DECODE` (HTML §4.8.11.5 "the
//! media data is corrupted": NETWORK_IDLE, `error`), its readyState stays
//! HAVE_METADATA (the frame never decoded), the MediaSource stays open, a later
//! `appendBuffer` throws InvalidStateError, and `play()` fires `play` and `waiting`
//! and never settles.
//!
//! Oracle: Chrome for Testing 148.0.7778.216 through
//! `tools/parity_oracle/media_mse_log.mjs`, receipt
//! `docs/diagnostics/2026-12-07/media_mse_cft148.json` (case `decode_error`); the case
//! script below is the oracle's, run on its recorder.
//!
//! Run by the headless engine suite (`cargo test -p rustkit-engine --lib --features
//! headless media_mse_decode_error_tests`).

use crate::media_mse_attach_tests::{chrome, Page};

const V: &str = "const V = 'video/mp4; codecs=\"avc1.42E01E\"';";

const DECODE_ERROR: &str = r#"
    const r = new Rig();
    await r.open();
    r.add(V);
    await r.append(0, '/v64/init.mp4');
    const seg = await r.bytes('/v64/seg1.m4s');
    const bad = seg.slice();
    const dv = new DataView(bad.buffer);
    // Walk the top-level boxes to the mdat, then its length-prefixed NAL units: each
    // keeps its length and header byte, the rest becomes 0xff.
    let at = 0, junked = 0;
    while (at + 8 <= bad.length) {
      const size = dv.getUint32(at);
      const type = String.fromCharCode(...bad.slice(at + 4, at + 8));
      if (type === 'mdat') {
        let n = at + 8;
        while (n + 4 <= at + size) {
          const len = dv.getUint32(n);
          for (let i = n + 5; i < n + 4 + len && i < at + size; i++) bad[i] = 0xff;
          junked++;
          n += 4 + len;
        }
      }
      if (size < 8) break;
      at += size;
    }
    await r.append(0, bad, 'junk-slice seg1');
    const errored = await r.until('error', 3000);
    const at_error = { rs: r.v.readyState, err: r.v.error && r.v.error.code, ms_state: r.ms.readyState };
    await sleep(200);
    r.mark('play()');
    // play() after a decode error may never settle: record what it did in 500 ms.
    const play = await Promise.race([r.v.play().then(() => 'resolved', (e) => e.name), sleep(500).then(() => 'pending')]);
    let after = null;
    try { r.sbs[0].appendBuffer(await r.bytes('/v64/seg2.m4s')); after = 'ok'; } catch (e) { after = e.name; }
    await sleep(100);
    return {
      log: r.log, junked, errored, at_error, play, state: r.state(),
      error: r.v.error && r.v.error.code, paused: r.v.paused, t: +r.v.currentTime.toFixed(4),
      append_after_error: after,
    };"#;

/// The log from the junk append on, without the SourceBuffer's `sync:` reads.
fn from_junk(value: &serde_json::Value) -> Vec<String> {
    let all: Vec<String> = serde_json::from_value(value.clone()).expect("log");
    let from = all
        .iter()
        .position(|l| l == "<sb0.append junk-slice seg1>")
        .unwrap_or_else(|| panic!("no junk append in {all:#?}"));
    all[from..]
        .iter()
        .filter(|l| !l.starts_with("sync:"))
        .cloned()
        .collect()
}

#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn junk_slice_data_is_a_decode_error_and_the_source_stays_open() {
    let want = chrome("decode_error");
    let mut page = Page::open();
    let got = page.case(&format!("{V}{DECODE_ERROR}"));
    assert_eq!(from_junk(&got["log"]), from_junk(&want["log"]), "{got:#}");
    for key in [
        "junked",
        "errored",
        "at_error",
        "play",
        "state",
        "error",
        "paused",
        "t",
        "append_after_error",
    ] {
        assert_eq!(got[key], want[key], "{key}: {got:#}");
    }
}
