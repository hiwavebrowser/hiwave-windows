// MEDIA-AVF Milestone 2 (docs/design/MEDIA_AVF.md §4, pins §5.2): MediaSource and
// SourceBuffer in the pinned Chrome, on the fragmented-MP4 fixtures of
// tools/media_fixtures/make_mse_fixtures.swift (fixtures/media/mse/: av = 64x48 H.264 +
// AAC muxed, v64 / v128 = video only at two sizes, a = audio only; init.mp4 then 1 s
// segments seg1.m4s ..).
//
// Each case runs on a fresh page and records, in one ordered log, every event of the
// MediaSource (`ms:`), its SourceBuffers (`sb0:`, `sb1:`), its SourceBufferLists
// (`list:`) and the <video> (`v:`), each with the state at the event; and the values
// the case reads after each step (`buffered`, durations, readyStates, sizes,
// exceptions). Runs of `v:timeupdate` collapse into one `v:timeupdate+`.
//
// M-type also records navigator.mediaCapabilities.decodingInfo for the MSE and file
// types YouTube asks about.
//
// Writes docs/diagnostics/2026-12-07/media_mse_cft148.json.
//   PARITY_CHROME_PATH=<pinned Chrome for Testing> node tools/parity_oracle/media_mse_log.mjs
import { chromium } from 'playwright';
import { readFileSync, writeFileSync, mkdirSync, readdirSync } from 'fs';
import { dirname, join } from 'path';
import { fileURLToPath } from 'url';
import { getDeterministicLaunchOptions, getPinnedExecutablePath } from './deterministic.mjs';

const PIN = '148.0.7778.216';
const ROOT = join(dirname(fileURLToPath(import.meta.url)), '../..');
const RECEIPT = join(ROOT, 'docs/diagnostics/2026-12-07/media_mse_cft148.json');
// MSE_ONLY=<case> reruns one case and merges it into the existing receipt.
const ONLY = process.env.MSE_ONLY;
const FIXTURES = join(ROOT, 'fixtures/media/mse');
// The recorder every case runs on (shared with the engine's tests).
const RIG = readFileSync(join(ROOT, 'tools/parity_oracle/media_mse_rig.js'), 'utf8');
const FILES = {};
for (const dir of readdirSync(FIXTURES)) {
  for (const f of readdirSync(join(FIXTURES, dir))) FILES[`/${dir}/${f}`] = readFileSync(join(FIXTURES, dir, f));
}

const browser = await chromium.launch({
  ...getDeterministicLaunchOptions(),
  headless: true,
  executablePath: getPinnedExecutablePath({ required: true }),
});
if (browser.version() !== PIN) throw new Error(`expected ${PIN}, got ${browser.version()}`);

async function servedPage() {
  const page = await browser.newPage({ viewport: { width: 200, height: 200 } });
  await page.route('http://media.test/**', async (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === '/') return route.fulfill({ contentType: 'text/html', body: '<!doctype html><body></body>' });
    const body = FILES[path];
    if (!body) return route.fulfill({ status: 404, body: '' });
    return route.fulfill({ contentType: 'application/octet-stream', body });
  });
  await page.goto('http://media.test/');
  await page.evaluate(RIG);
  return page;
}

const AV = 'video/mp4; codecs="avc1.42E01E, mp4a.40.2"';
const V = 'video/mp4; codecs="avc1.42E01E"';
const A = 'audio/mp4; codecs="mp4a.40.2"';

const TYPES = [
  'video/mp4', 'audio/mp4',
  'video/mp4; codecs="avc1.42E01E"', 'video/mp4; codecs="avc1.42E01E, mp4a.40.2"',
  'video/mp4; codecs="avc1.4d401f"', 'video/mp4; codecs="avc1.64002a"', 'video/mp4; codecs="avc1.640028"',
  'video/mp4; codecs="hvc1.1.6.L93.B0"', 'video/mp4; codecs="hev1.1.6.L93.B0"',
  'video/mp4; codecs="av01.0.04M.08"', 'video/mp4; codecs="av01.0.08M.08"',
  'video/mp4; codecs="vp09.00.51.08"',
  'audio/mp4; codecs="mp4a.40.2"', 'audio/mp4; codecs="mp4a.40.5"', 'audio/mp4; codecs="opus"', 'audio/mp4; codecs="ec-3"',
  'video/webm', 'video/webm; codecs="vp9"', 'video/webm; codecs="vp09.00.51.08.01.01.01.01.00"', 'video/webm; codecs="vp8"',
  'video/webm; codecs="av01.0.05M.08"', 'audio/webm; codecs="opus"', 'audio/webm; codecs="vorbis"',
  'video/mp4; codecs="avc1.42E01E"; width=1920; height=1080; framerate=30',
  'video/mp4; codecs="avc1.42E01E"; width=99999; height=99999',
  'video/mp4; codecs="avc1.4d401f"; width=3840; height=2160; framerate=60',
  'audio/mp4; codecs="mp4a.40.2"; channels=2', 'audio/mp4; codecs="mp4a.40.2"; channels=99',
  'application/vnd.apple.mpegurl', 'audio/mpeg', 'video/x-unknown', '', 'video/mp4; codecs="bogus"',
];

const CASES = {
  // M-type: isTypeSupported, canPlayType, and mediaCapabilities.decodingInfo.
  type: async (TYPES) => {
    const v = document.createElement('video');
    const out = {};
    for (const t of TYPES) out[t] = { isTypeSupported: MediaSource.isTypeSupported(t), canPlayType: v.canPlayType(t) };
    const configs = [
      ['media-source', 'video', 'video/mp4; codecs="avc1.4d401f"', 1920, 1080, 30],
      ['media-source', 'video', 'video/mp4; codecs="avc1.640028"', 1920, 1080, 60],
      ['media-source', 'video', 'video/webm; codecs="vp09.00.51.08"', 3840, 2160, 60],
      ['media-source', 'video', 'video/mp4; codecs="av01.0.08M.08"', 1920, 1080, 30],
      ['media-source', 'video', 'video/mp4; codecs="bogus"', 640, 360, 30],
      ['media-source', 'audio', 'audio/mp4; codecs="mp4a.40.2"'],
      ['media-source', 'audio', 'audio/webm; codecs="opus"'],
      ['file', 'video', 'video/mp4; codecs="avc1.42E01E"', 640, 360, 30],
    ];
    const caps = [];
    for (const [type, kind, contentType, width, height, framerate] of configs) {
      const config = { type };
      if (kind === 'video') config.video = { contentType, width, height, bitrate: 2000000, framerate };
      else config.audio = { contentType, channels: '2', bitrate: 128000, samplerate: 44100 };
      try {
        const r = await navigator.mediaCapabilities.decodingInfo(config);
        caps.push({ type, contentType, supported: r.supported, smooth: r.smooth, powerEfficient: r.powerEfficient });
      } catch (e) { caps.push({ type, contentType, thrown: e.name }); }
    }
    let missing = null;
    try { await navigator.mediaCapabilities.decodingInfo({ type: 'media-source' }); } catch (e) { missing = e.name; }
    return {
      types: out, decodingInfo: caps, decodingInfo_no_stream: missing,
      interfaces: ['MediaSource', 'SourceBuffer', 'SourceBufferList', 'ManagedMediaSource', 'MediaCapabilities', 'WebKitMediaSource', 'TimeRanges']
        .map((n) => [n, typeof window[n]]),
      mediaCapabilities: typeof navigator.mediaCapabilities,
      canConstructInDedicatedWorker: MediaSource.canConstructInDedicatedWorker,
    };
  },
  // M-attach: the ways a MediaSource reaches an element. srcObject (Chrome's MediaProvider
  // takes MediaStream or MediaSourceHandle, not a MediaSource); an object URL revoked before
  // the load; a second element given the URL of an attached MediaSource; the MediaSource's
  // object URL revoked once attached (src keeps working).
  src_object: async () => {
    const out = { MediaSourceHandle: typeof window.MediaSourceHandle, handle_in_proto: 'handle' in MediaSource.prototype };
    const wait = (target, type, ms) => new Promise((r) => { target.addEventListener(type, () => r(true), { once: true }); setTimeout(() => r(false), ms); });
    const errOf = (v) => (v.error ? v.error.code : null);
    {
      const v = document.createElement('video'); v.muted = true; document.body.appendChild(v);
      const ms = new MediaSource();
      try { v.srcObject = ms; out.src_object = { thrown: null }; } catch (e) { out.src_object = { thrown: e.name, message: e.message }; }
      const opened = await wait(ms, 'sourceopen', 500);
      Object.assign(out.src_object, { opened, same: v.srcObject === ms, srcObject_null: v.srcObject === null, ns: v.networkState, err: errOf(v), ms_state: ms.readyState });
    }
    {
      const v = document.createElement('video'); v.muted = true; document.body.appendChild(v);
      const ms = new MediaSource();
      const url = URL.createObjectURL(ms);
      URL.revokeObjectURL(url);
      const log = [];
      for (const e of ['loadstart', 'error', 'emptied', 'abort']) v.addEventListener(e, () => log.push(e));
      v.src = url;
      const opened = await wait(ms, 'sourceopen', 500);
      out.revoked_before = { opened, log, err: errOf(v), ns: v.networkState, ms_state: ms.readyState };
    }
    {
      const a = document.createElement('video'); a.muted = true; document.body.appendChild(a);
      const b = document.createElement('video'); b.muted = true; document.body.appendChild(b);
      const ms = new MediaSource();
      const url = URL.createObjectURL(ms);
      a.src = url;
      await wait(ms, 'sourceopen', 1000);
      const log = [];
      for (const e of ['loadstart', 'error', 'emptied', 'abort']) b.addEventListener(e, () => log.push(e));
      b.src = url;
      await sleep(500);
      out.second_element = { log, err: errOf(b), ns: b.networkState, a_err: errOf(a), ms_state: ms.readyState };
      URL.revokeObjectURL(url);
      await sleep(100);
      out.revoked_after = { ms_state: ms.readyState, a_src_is_url: a.src === url, a_err: errOf(a) };
    }
    return out;
  },
  // M-open: before and after attaching.
  open: async () => {
    const r = new Rig();
    const before = { readyState: r.ms.readyState, duration: dur(r.ms.duration), sourceBuffers: r.ms.sourceBuffers.length };
    let closedAdd = null;
    try { r.ms.addSourceBuffer('video/mp4; codecs="avc1.42E01E"'); } catch (e) { closedAdd = e.name; }
    await r.open();
    await sleep(100);
    return {
      before, closedAdd, log: r.log, url_prefix: r.url.slice(0, 5), url_is_page_origin: r.url.startsWith('blob:http://media.test/'),
      src_is_url: r.v.src === r.url, after: r.state(), activeSourceBuffers: r.ms.activeSourceBuffers.length,
      currentSrc_is_url: r.v.currentSrc === r.url,
    };
  },
  // M-append: one muxed buffer, init then segments 1 and 2; the updating flag at once.
  append: async (AV) => {
    const r = new Rig();
    await r.open();
    r.add(AV);
    const steps = {};
    steps.init = await r.append(0, '/av/init.mp4');
    steps.seg1 = await r.append(0, '/av/seg1.m4s');
    steps.seg2 = await r.append(0, '/av/seg2.m4s');
    await sleep(200);
    let busy = null;
    r.sbs[0].appendBuffer(await r.bytes('/av/seg3.m4s'));
    try { r.sbs[0].appendBuffer(new Uint8Array(4)); } catch (e) { busy = e.name; }
    await new Promise((res) => r.sbs[0].addEventListener('updateend', res, { once: true }));
    steps.seg3 = r.state();
    return { log: r.log, steps, append_while_updating: busy, mode: r.sbs[0].mode };
  },
  // Two buffers, YouTube's split: v.buffered is their intersection.
  split: async (V, A) => {
    const r = new Rig();
    await r.open();
    r.add(V);
    r.add(A);
    const steps = {};
    steps.v_init = await r.append(0, '/v64/init.mp4');
    steps.a_init = await r.append(1, '/a/init.mp4');
    steps.v1 = await r.append(0, '/v64/seg1.m4s');
    steps.v2 = await r.append(0, '/v64/seg2.m4s');
    steps.a1 = await r.append(1, '/a/seg1.m4s');
    await sleep(200);
    return { log: r.log, steps, active: r.ms.activeSourceBuffers.length };
  },
  // M-gap: segments 1 and 3 only; playback stalls at the gap.
  gap: async (AV) => {
    const r = new Rig();
    await r.open();
    r.add(AV);
    await r.append(0, '/av/init.mp4');
    await r.append(0, '/av/seg1.m4s');
    const s = await r.append(0, '/av/seg3.m4s');
    r.mark('play()');
    const p = r.v.play().then(() => 'resolved', (e) => e.name);
    await r.until('waiting', 4000);
    await sleep(300);
    const at = +r.v.currentTime.toFixed(2);
    r.v.pause();
    await sleep(100);
    return { log: r.log, state: s, promise: await p, stalled_at: at, rs_at_stall: r.v.readyState };
  },
  // M-offset: timestampOffset = 10 before segment 1.
  offset: async (AV) => {
    const r = new Rig();
    await r.open();
    r.add(AV);
    await r.append(0, '/av/init.mp4');
    r.sbs[0].timestampOffset = 10;
    const s = await r.append(0, '/av/seg1.m4s');
    return { log: r.log, state: s, timestampOffset: r.sbs[0].timestampOffset };
  },
  // M-remove: remove(0.5, 1.5) from segments 1 to 3.
  remove: async (AV) => {
    const r = new Rig();
    await r.open();
    r.add(AV);
    await r.append(0, '/av/init.mp4');
    await r.append(0, '/av/seg1.m4s');
    await r.append(0, '/av/seg2.m4s');
    await r.append(0, '/av/seg3.m4s');
    r.mark('remove(0.5,1.5)');
    r.sbs[0].remove(0.5, 1.5);
    r.push(`sync:updating=${+r.sbs[0].updating}`);
    await new Promise((res) => r.sbs[0].addEventListener('updateend', res, { once: true }));
    let bad = null;
    try { r.sbs[0].remove(2, 1); } catch (e) { bad = e.name; }
    return { log: r.log, state: r.state(), remove_end_before_start: bad };
  },
  // M-end: everything, endOfStream(), then play to the end.
  end: async (AV) => {
    const r = new Rig();
    await r.open();
    r.add(AV);
    await r.append(0, '/av/init.mp4');
    for (const n of [1, 2, 3, 4, 5]) await r.append(0, `/av/seg${n}.m4s`);
    r.mark('endOfStream()');
    r.ms.endOfStream();
    await sleep(100);
    const ended = r.state();
    let appendAfter = null;
    r.mark('currentTime=3.5');
    r.v.currentTime = 3.5;
    await r.until('seeked', 2000);
    r.mark('play()');
    r.v.play();
    await r.until('ended', 4000);
    await sleep(200);
    try { r.sbs[0].appendBuffer(new Uint8Array(4)); appendAfter = 'ok:' + r.ms.readyState; } catch (e) { appendAfter = e.name; }
    await sleep(100);
    return { log: r.log, after_end_of_stream: ended, final: r.state(), ended: r.v.ended, append_after_ended: appendAfter };
  },
  // M-seek: paused into buffered time (frame pixel); then past the buffered end.
  // With duration Infinity, seekable is [0, highest buffered end], so Chrome clamps
  // that seek to 2.0201 and it completes only when seg3 brings a frame there (seg4
  // alone, 10 s, does not). With the duration set, the seek lands in unbuffered time
  // and the append of seg4 completes it.
  seek: async (AV) => {
    const r = new Rig();
    await r.open();
    r.add(AV);
    await r.append(0, '/av/init.mp4');
    await r.append(0, '/av/seg1.m4s');
    await r.append(0, '/av/seg2.m4s');
    r.mark('currentTime=1.55');
    r.v.currentTime = 1.55;
    await r.until('seeked', 2000);
    await sleep(100);
    const pixel = r.centre();
    r.mark('currentTime=3.55 (duration Infinity)');
    r.v.currentTime = 3.55;
    await sleep(500);
    const clamped = { seeking: r.v.seeking, rs: r.v.readyState, t: +r.v.currentTime.toFixed(4) };
    await r.append(0, '/av/seg4.m4s');
    const seeked_on_seg4 = await r.until('seeked', 10000);
    await r.append(0, '/av/seg3.m4s');
    const seeked_on_seg3 = await r.until('seeked', 10000);
    await sleep(100);
    const after_seg3 = { seeking: r.v.seeking, t: +r.v.currentTime.toFixed(4), pixel: r.centre() };

    const q = new Rig();
    await q.open();
    q.add(AV);
    await q.append(0, '/av/init.mp4');
    await q.append(0, '/av/seg1.m4s');
    await q.append(0, '/av/seg2.m4s');
    q.ms.duration = 4;
    q.mark('duration=4; currentTime=3.55');
    q.v.currentTime = 3.55;
    await sleep(500);
    const unbuffered = { seeking: q.v.seeking, rs: q.v.readyState, t: +q.v.currentTime.toFixed(4) };
    await q.append(0, '/av/seg4.m4s');
    const seeked = await q.until('seeked', 10000);
    await sleep(100);
    return {
      log: r.log, pixel_at_155: pixel, clamped, seeked_on_seg4, seeked_on_seg3, after_seg3, final: r.state(),
      set_duration: { log: q.log, unbuffered, seeked, t: +q.v.currentTime.toFixed(4), pixel_at_355: q.centre(), final: q.state() },
    };
  },
  // M-switch: video only, 64x48 then a 128x96 init segment and its segments.
  switch: async (V) => {
    const r = new Rig();
    await r.open();
    r.add(V);
    const steps = {};
    await r.append(0, '/v64/init.mp4');
    await r.append(0, '/v64/seg1.m4s');
    steps.small = await r.append(0, '/v64/seg2.m4s');
    await r.append(0, '/v128/init.mp4', 'v128 init');
    await r.append(0, '/v128/seg3.m4s', 'v128 seg3');
    steps.big = await r.append(0, '/v128/seg4.m4s', 'v128 seg4');
    r.ms.endOfStream();
    r.mark('currentTime=1.5; play()');
    r.v.currentTime = 1.5;
    await r.until('seeked', 2000);
    r.v.play();
    await r.until('ended', 5000);
    await sleep(100);
    return { log: r.log, steps, final: r.state() };
  },
  // M-error: a corrupt media segment.
  error: async (AV) => {
    const r = new Rig();
    await r.open();
    r.add(AV);
    await r.append(0, '/av/init.mp4');
    const seg = await r.bytes('/av/seg1.m4s');
    const bad = seg.slice();
    for (let i = 8; i < 64; i++) bad[i] = 0xff;
    await r.append(0, bad, 'corrupt seg1');
    await sleep(200);
    let after = null;
    try { r.sbs[0].appendBuffer(seg); after = 'ok'; } catch (e) { after = e.name; }
    await sleep(100);
    return { log: r.log, state: r.state(), error: r.v.error && r.v.error.code, append_after_error: after };
  },
  // Page-built fragments of tiny samples (R1 H3 on feat/mse-bindings): one trun of
  // `count` samples of `size` bytes over an mdat of count*size zero bytes, on the
  // video-only and audio-only fixtures. Whether the append is accepted, and buffered.
  tiny_samples: async () => {
    const be = (n) => [(n >>> 24) & 255, (n >>> 16) & 255, (n >>> 8) & 255, n & 255];
    const bx = (kind, body) => [...be(body.length + 8), ...[...kind].map((c) => c.charCodeAt(0)), ...body];
    const full = (kind, v, flags, body) => bx(kind, [v, (flags >>> 16) & 255, (flags >>> 8) & 255, flags & 255, ...body]);
    const segment = (count, size, dur) => {
      const build = (off) => {
        const tfhd = full('tfhd', 0, 0x20000 | 0x8 | 0x10, [...be(1), ...be(dur), ...be(size)]);
        const tfdt = full('tfdt', 1, 0, [0, 0, 0, 0, 0, 0, 0, 0]);
        const trun = full('trun', 0, 0x1, [...be(count), ...be(off)]);
        return bx('moof', [...full('mfhd', 0, 0, be(1)), ...bx('traf', [...tfhd, ...tfdt, ...trun])]);
      };
      const moofLen = build(0).length;
      const out = new Uint8Array(moofLen + 8 + count * size);
      out.set(build(moofLen + 8));
      out.set(be(count * size + 8), moofLen);
      out.set([109, 100, 97, 116], moofLen + 4);
      return out;
    };
    const run = async (dir, type, count, size, dur) => {
      const r = new Rig();
      await r.open();
      r.add(type);
      await r.append(0, `/${dir}/init.mp4`);
      const st = await r.append(0, segment(count, size, dur), `${count} x ${size} B`);
      await sleep(100);
      const events = r.log.filter((l) => l.startsWith('sb0:') || l.startsWith('ms:source')).slice(-4);
      return { events, buffered: st.sb[0], ms_state: r.ms.readyState };
    };
    const V = 'video/mp4; codecs="avc1.42E01E"';
    const A = 'audio/mp4; codecs="mp4a.40.2"';
    return {
      // H.264 samples are length-prefixed NAL units: 1 byte is shorter than a length.
      video_1B: await run('v64', V, 64, 1, 1000),
      video_4B: await run('v64', V, 64, 4, 1000),
      video_5B: await run('v64', V, 64, 5, 1000),
      audio_1B: await run('a', A, 64, 1, 1024),
      audio_1B_many: await run('a', A, 100000, 1, 1024),
    };
  },
  // Setting the duration below the highest buffered presentation time (MSE §2.4.6
  // duration change): what each value does, and the duration after.
  duration_below: async (AV) => {
    const r = new Rig();
    await r.open();
    r.add(AV);
    await r.append(0, '/av/init.mp4');
    await r.append(0, '/av/seg1.m4s');
    await r.append(0, '/av/seg2.m4s');
    const tries = [];
    for (const d of [1.0, 1.9, 1.95, 2.0, 2.5, 1.97]) {
      let got;
      try { r.ms.duration = d; got = 'ok'; } catch (e) { got = e.name; }
      tries.push({ set: d, got, duration: +r.ms.duration.toFixed(4) });
    }
    await sleep(100);
    return { buffered: r.state().sb, tries };
  },
  // M-decode-error: a segment whose boxes and NAL lengths are intact but whose slice
  // data is junk parses (the append succeeds) and fails in the decoder once played.
  decode_error: async (V) => {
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
    };
  },
  // Sequence mode: segments 3 then 1 then 4 land back to back from 0; timestampOffset
  // after each; the mode setter's checks; an offset set before the next append.
  sequence: async (AV) => {
    const r = new Rig();
    await r.open();
    const sb = r.add(AV);
    const errs = {};
    sb.mode = 'sequence';
    errs.mode_after_set = sb.mode;
    sb.mode = 'bogus';
    errs.mode_after_bogus = sb.mode;
    await r.append(0, '/av/init.mp4');
    const steps = [];
    for (const n of [3, 1, 4]) {
      const st = await r.append(0, `/av/seg${n}.m4s`);
      steps.push({ seg: n, sb: st.sb[0], offset: +sb.timestampOffset.toFixed(4) });
    }
    sb.timestampOffset = 10;
    const st = await r.append(0, '/av/seg2.m4s');
    steps.push({ seg: 2, at_offset: 10, sb: st.sb[0], offset: +sb.timestampOffset.toFixed(4) });
    sb.appendBuffer(await r.bytes('/av/seg1.m4s'));
    try { sb.mode = 'segments'; errs.mode_while_updating = 'ok'; } catch (e) { errs.mode_while_updating = e.name; }
    await new Promise((res) => sb.addEventListener('updateend', res, { once: true }));
    sb.mode = 'segments';
    errs.mode_back = sb.mode;
    return { log: r.log, steps, errs, final_offset: +sb.timestampOffset.toFixed(4) };
  },
  // changeType: its checks, then video-only 64x48 to 128x96 mid-stream.
  change_type: async (V) => {
    const r = new Rig();
    await r.open();
    const sb = r.add(V);
    const errs = {};
    const t = (f) => { try { f(); return 'ok'; } catch (e) { return e.name; } };
    errs.empty = t(() => sb.changeType(''));
    errs.bogus = t(() => sb.changeType('video/x-bogus'));
    errs.no_args = t(() => sb.changeType());
    await r.append(0, '/v64/init.mp4');
    await r.append(0, '/v64/seg1.m4s');
    sb.appendBuffer(await r.bytes('/v64/seg2.m4s'));
    errs.while_updating = t(() => sb.changeType(V));
    await new Promise((res) => sb.addEventListener('updateend', res, { once: true }));
    errs.same = t(() => sb.changeType(V));
    errs.mode_after = sb.mode;
    errs.audio_type = t(() => sb.changeType('audio/mp4; codecs="mp4a.40.2"'));
    sb.changeType(V);
    await r.append(0, '/v128/init.mp4');
    const st = await r.append(0, '/v128/seg3.m4s');
    await sleep(300);
    return { log: r.log, errs, state: st, w: r.v.videoWidth, h: r.v.videoHeight };
  },
  // Quota: segments 1 to 4 again and again (timestampOffset +4 s a round), paused at 0,
  // until appendBuffer throws; then a seek forward and one more round.
  quota: async (AV) => {
    const r = new Rig();
    await r.open();
    r.add(AV);
    await r.append(0, '/av/init.mp4');
    const segs = [];
    for (let n = 1; n <= 4; n++) segs.push(await r.bytes(`/av/seg${n}.m4s`));
    const sb = r.sbs[0];
    const once = () => new Promise((res) => sb.addEventListener('updateend', res, { once: true }));
    const fill = async (limit) => {
      let bytes = 0, appends = 0, thrown = null, firstEvicted = null;
      for (let round = 0; round < limit && !thrown; round++) {
        for (const seg of segs) {
          try { sb.appendBuffer(seg); } catch (e) { thrown = e.name; break; }
          bytes += seg.length;
          appends++;
          await once();
          if (firstEvicted === null && sb.buffered.length && sb.buffered.start(0) > 0.5) {
            firstEvicted = { appends, bytes, buffered: ranges(sb.buffered) };
          }
        }
        if (!thrown) sb.timestampOffset += 4;
      }
      return { thrown, bytes, appends, first_evicted: firstEvicted, buffered: ranges(sb.buffered), offset: sb.timestampOffset };
    };
    const full = await fill(5000);
    const end = sb.buffered.end(sb.buffered.length - 1);
    const seekTo = Math.floor(end / 2);
    r.v.currentTime = seekTo;
    await sleep(500);
    let after = null;
    try { sb.appendBuffer(segs[0]); await once(); after = 'ok'; } catch (e) { after = e.name; }
    const afterSeek = { seek_to: seekTo, t: r.v.currentTime, append: after, buffered: ranges(sb.buffered), rs: r.v.readyState };
    const more = await fill(5000);
    return { full, after_seek: afterSeek, more, v_buffered: ranges(r.v.buffered) };
  },
  // abort() during an append, then the same segment again; abort() when idle.
  abort: async (AV) => {
    const r = new Rig();
    await r.open();
    r.add(AV);
    await r.append(0, '/av/init.mp4');
    const seg = await r.bytes('/av/seg1.m4s');
    r.mark('appendBuffer(seg1); abort()');
    r.sbs[0].appendBuffer(seg);
    r.sbs[0].abort();
    r.push(`sync:updating=${+r.sbs[0].updating}`);
    await sleep(200);
    const after_abort = r.state();
    const after = await r.append(0, '/av/seg1.m4s');
    r.mark('abort() idle');
    let idle = null;
    try { r.sbs[0].abort(); idle = 'ok'; } catch (e) { idle = e.name; }
    r.sbs[0].appendWindowStart = 0.5;
    r.sbs[0].abort();
    const windowAfterAbort = r.sbs[0].appendWindowStart;
    await sleep(100);
    return { log: r.log, after_abort, after, idle, window_after_abort: windowAfterAbort };
  },
  // Exceptions of addSourceBuffer and duration while open.
  exceptions: async () => {
    const r = new Rig();
    await r.open();
    const out = {};
    for (const [label, t] of [['empty', ''], ['webm_vp9', 'video/webm; codecs="vp9"'], ['bogus', 'video/mp4; codecs="bogus"'], ['no_codecs', 'video/mp4']]) {
      try { r.ms.addSourceBuffer(t); out[label] = 'ok'; } catch (e) { out[label] = e.name; }
    }
    try { r.ms.duration = -1; out.duration_negative = 'ok'; } catch (e) { out.duration_negative = e.name; }
    r.ms.duration = 7;
    out.duration_set = dur(r.ms.duration);
    out.v_duration = dur(r.v.duration);
    await sleep(100);
    out.log = r.log;
    return out;
  },
  // Playback over the MediaSource clock (muted): play through to endOfStream's end.
  play_through: async (AV) => {
    const r = new Rig();
    await r.open();
    r.add(AV);
    await r.append(0, '/av/init.mp4');
    for (const s of ['seg1', 'seg2', 'seg3', 'seg4']) await r.append(0, `/av/${s}.m4s`);
    r.mark('endOfStream()');
    r.ms.endOfStream();
    await sleep(100);
    r.mark('play()');
    const t0 = performance.now();
    await r.v.play();
    const ended = await r.until('ended', 8000);
    const took = +((performance.now() - t0) / 1000).toFixed(1);
    await sleep(100);
    return { log: r.log, ended, took_s: took, t: +r.v.currentTime.toFixed(4), paused: r.v.paused, final: r.state() };
  },
  // Playing past the buffered end waits; the next segment plays on; pause.
  play_starve: async (AV) => {
    const r = new Rig();
    await r.open();
    r.add(AV);
    await r.append(0, '/av/init.mp4');
    await r.append(0, '/av/seg1.m4s');
    r.mark('play()');
    await r.v.play();
    const waited = await r.until('waiting', 4000);
    const at_waiting = { t: +r.v.currentTime.toFixed(4), rs: r.v.readyState, paused: r.v.paused };
    await sleep(300);
    const still = +r.v.currentTime.toFixed(4);
    await r.append(0, '/av/seg2.m4s');
    const resumed = await r.until('playing', 3000);
    await sleep(300);
    r.mark('pause()');
    r.v.pause();
    await sleep(100);
    return { log: r.log, waited, at_waiting, still, resumed, paused_t_above: r.v.currentTime > 1.1 };
  },
  // Play, pause after ~0.6 s: the frame shown is the one at currentTime.
  play_pause_frame: async (AV) => {
    const r = new Rig();
    await r.open();
    r.add(AV);
    await r.append(0, '/av/init.mp4');
    await r.append(0, '/av/seg1.m4s');
    await r.append(0, '/av/seg2.m4s');
    r.mark('play()');
    await r.v.play();
    await sleep(600);
    r.mark('pause()');
    r.v.pause();
    await sleep(200);
    return { log: r.log, t: +r.v.currentTime.toFixed(4), pixel: r.centre() };
  },
  // A seek while playing: seeking, waiting, then seeked and playing on to the end.
  play_seek: async (AV) => {
    const r = new Rig();
    await r.open();
    r.add(AV);
    await r.append(0, '/av/init.mp4');
    for (const s of ['seg1', 'seg2', 'seg3', 'seg4']) await r.append(0, `/av/${s}.m4s`);
    r.ms.endOfStream();
    await r.v.play();
    await sleep(300);
    r.mark('currentTime=3.5');
    r.v.currentTime = 3.5;
    const seeked = await r.until('seeked', 3000);
    const ended = await r.until('ended', 3000);
    await sleep(100);
    return { log: r.log, seeked, ended, t: +r.v.currentTime.toFixed(4) };
  },
  // Detaching: src removed, the MediaSource closes.
  close: async (AV) => {
    const r = new Rig();
    await r.open();
    r.add(AV);
    await r.append(0, '/av/init.mp4');
    r.mark('removeAttribute(src); load()');
    r.v.removeAttribute('src');
    r.v.load();
    await sleep(200);
    return { log: r.log, ms_state: r.ms.readyState, sourceBuffers: r.ms.sourceBuffers.length };
  },
};

const ARGS = { duration_below: [AV], decode_error: [V], play_through: [AV], play_starve: [AV], play_pause_frame: [AV], play_seek: [AV], sequence: [AV], change_type: [V], quota: [AV], abort: [AV], type: [TYPES], append: [AV], split: [V, A], gap: [AV], offset: [AV], remove: [AV], end: [AV], seek: [AV], switch: [V], error: [AV], close: [AV] };
const out = {};
for (const [name, fn] of Object.entries(CASES).filter(([n]) => !ONLY || n === ONLY)) {
  const page = await servedPage();
  const args = (ARGS[name] || []).map((a) => JSON.stringify(a)).join(', ');
  out[name] = await page.evaluate(`(${fn.toString()})(${args})`);
  await page.close();
}
await browser.close();
console.log(JSON.stringify(out, null, 1));
mkdirSync(dirname(RECEIPT), { recursive: true });
const cases = ONLY ? { ...JSON.parse(readFileSync(RECEIPT, 'utf8')).cases, ...out } : out;
writeFileSync(RECEIPT, JSON.stringify({ chrome: PIN, fixtures: 'fixtures/media/mse', cases }, null, 2) + '\n');
console.log('receipt ' + RECEIPT);
