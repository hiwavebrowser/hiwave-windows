// MEDIA-AVF Milestone 1 step 4 (docs/design/MEDIA_AVF.md §3.5, pins P-events, P-seek,
// P-autoplay): play, pause, seek, loop, volume and rate in the pinned Chrome, on
// fixtures/media/color-steps.mp4 (2 s, 64x48 H.264 + AAC) served with ranges.
//
// Each case starts on a fresh page, loads one <video> and records every media event the
// element fires, with the state at the event: `type:rs:ns:p<paused>:s<seeking>:e<ended>`.
// Runs of `timeupdate` collapse into one `timeupdate+` (their count depends on the
// clock); currentTime at each event is kept separately, rounded to 0.01 s. The outcome
// of each play() promise is recorded as `resolved` or the rejection's DOMException name.
//
// Autoplay: Chrome is launched with desktop Chrome's policy (`--autoplay-policy=
// document-user-activation-required`, Playwright's own `no-user-gesture-required` and
// `--mute-audio` dropped; chrome://version shows the flag in effect), yet headless
// Chrome 148 still lets an unmuted video autoplay and an unmuted play() with no
// activation resolve. So the autoplay cases pin event order only, and the receipt says
// `autoplay_enforced: false`: the block itself is not measurable here (it needs a headed
// run under the real-window lock).
//
// Writes docs/diagnostics/2026-12-07/media_play_cft148.json.
//   PARITY_CHROME_PATH=<pinned Chrome for Testing> node tools/parity_oracle/media_play_log.mjs
import { chromium } from 'playwright';
import { readFileSync, writeFileSync, mkdirSync } from 'fs';
import { dirname, join } from 'path';
import { fileURLToPath } from 'url';
import { getDeterministicLaunchOptions, getPinnedExecutablePath } from './deterministic.mjs';

const PIN = '148.0.7778.216';
const ROOT = join(dirname(fileURLToPath(import.meta.url)), '../..');
const RECEIPT = join(ROOT, 'docs/diagnostics/2026-12-07/media_play_cft148.json');
// PLAY_ONLY=a,b reruns those cases and merges them into the existing receipt.
const ONLY = process.env.PLAY_ONLY ? process.env.PLAY_ONLY.split(',') : null;
const FIXTURE = readFileSync(join(ROOT, 'fixtures/media/color-steps.mp4'));

const launch = getDeterministicLaunchOptions();
const browser = await chromium.launch({
  ...launch,
  args: [...launch.args, '--autoplay-policy=document-user-activation-required'],
  // Playwright passes `--autoplay-policy=no-user-gesture-required` itself: drop it.
  ignoreDefaultArgs: ['--autoplay-policy=no-user-gesture-required', '--mute-audio'],
  headless: true,
  executablePath: getPinnedExecutablePath({ required: true }),
});
if (browser.version() !== PIN) throw new Error(`expected ${PIN}, got ${browser.version()}`);

async function servedPage() {
  const page = await browser.newPage({ viewport: { width: 200, height: 200 } });
  await page.route('http://media.test/**', async (route) => {
    const url = new URL(route.request().url());
    if (url.pathname === '/') {
      return route.fulfill({ contentType: 'text/html', body: '<!doctype html><body></body>' });
    }
    if (url.pathname === '/missing.mp4') return route.fulfill({ status: 404, body: '' });
    const range = route.request().headers()['range'];
    if (range) {
      const [, a, b] = /bytes=(\d+)-(\d*)/.exec(range);
      const start = Number(a);
      const end = b ? Math.min(Number(b), FIXTURE.length - 1) : FIXTURE.length - 1;
      return route.fulfill({
        status: 206,
        headers: {
          'content-type': 'video/mp4',
          'accept-ranges': 'bytes',
          'content-range': `bytes ${start}-${end}/${FIXTURE.length}`,
        },
        body: FIXTURE.subarray(start, end + 1),
      });
    }
    return route.fulfill({ contentType: 'video/mp4', headers: { 'accept-ranges': 'bytes' }, body: FIXTURE });
  });
  await page.goto('http://media.test/');
  // The recorder every case uses.
  await page.evaluate(() => {
    const EVENTS = ['loadstart', 'progress', 'suspend', 'abort', 'error', 'emptied', 'stalled',
      'loadedmetadata', 'loadeddata', 'canplay', 'canplaythrough', 'playing', 'waiting',
      'seeking', 'seeked', 'ended', 'durationchange', 'timeupdate', 'play', 'pause',
      'ratechange', 'resize', 'volumechange'];
    window.rec = function (v) {
      const log = { events: [], times: [], promises: [] };
      for (const e of EVENTS) {
        v.addEventListener(e, () => {
          const s = `${e}:rs${v.readyState}:ns${v.networkState}:p${+v.paused}:s${+v.seeking}:e${+v.ended}`;
          const last = log.events[log.events.length - 1];
          if (e === 'timeupdate' && last && last.startsWith('timeupdate')) {
            log.events[log.events.length - 1] = 'timeupdate+' + s.slice('timeupdate'.length);
          } else {
            log.events.push(s);
            log.times.push(e + '@' + v.currentTime.toFixed(2));
          }
        });
      }
      log.play = () => {
        const i = log.promises.length;
        log.promises.push('pending');
        // `play` synchronously, as page scripts do; the mark shows where the call sat.
        log.events.push('<play()>');
        log.times.push('<play()>');
        const p = v.play();
        p.then(() => { log.promises[i] = 'resolved'; }, (e) => { log.promises[i] = e.name; });
        return p.catch(() => {});
      };
      log.mark = (m) => { log.events.push('<' + m + '>'); log.times.push('<' + m + '>'); };
      return log;
    };
    window.until = (v, type, ms) => new Promise((r) => {
      v.addEventListener(type, () => r(true), { once: true });
      setTimeout(() => r(false), ms);
    });
    window.sleep = (ms) => new Promise((r) => setTimeout(r, ms));
    window.video = (attrs) => {
      const v = document.createElement('video');
      for (const [k, val] of Object.entries(attrs || {})) {
        if (k === 'muted') v.muted = val; else v.setAttribute(k, val);
      }
      return v;
    };
  });
  return page;
}

const CASES = {
  // P-events: preload=auto, muted, play() after canplaythrough, to the end.
  play_to_end: async () => {
    const v = video({ preload: 'auto', muted: true });
    const log = rec(v);
    v.src = '/color-steps.mp4';
    document.body.appendChild(v);
    await until(v, 'canplaythrough', 5000);
    await log.play();
    await until(v, 'ended', 6000);
    await sleep(300);
    return { ...log, paused: v.paused, ended: v.ended, currentTime: v.currentTime };
  },
  // pause() 0.5 s into playback, then play() again and run to the end.
  pause_resume: async () => {
    const v = video({ preload: 'auto', muted: true });
    const log = rec(v);
    v.src = '/color-steps.mp4';
    document.body.appendChild(v);
    await until(v, 'canplaythrough', 5000);
    await log.play();
    await sleep(500);
    log.mark('pause()');
    v.pause();
    const after = { paused: v.paused, t: v.currentTime };
    await sleep(300);
    const held = v.currentTime;
    await log.play();
    await until(v, 'ended', 6000);
    await sleep(300);
    return { ...log, after_pause_sync: after, held_still: Math.abs(held - after.t) < 0.001 };
  },
  // play() at once, before any data (preload=none): the promise waits for data.
  play_before_data: async () => {
    const v = video({ preload: 'none', muted: true });
    const log = rec(v);
    v.src = '/color-steps.mp4';
    document.body.appendChild(v);
    await sleep(100);
    await log.play();
    await sleep(500);
    v.pause();
    await sleep(200);
    return log;
  },
  // P-seek: paused, currentTime = 0.55 after loadeddata.
  seek_paused: async () => {
    const v = video({ preload: 'auto', muted: true });
    const log = rec(v);
    v.src = '/color-steps.mp4';
    document.body.appendChild(v);
    await until(v, 'canplaythrough', 5000);
    log.mark('currentTime=0.55');
    v.currentTime = 0.55;
    const sync = { seeking: v.seeking, t: v.currentTime };
    await until(v, 'seeked', 3000);
    await sleep(200);
    return { ...log, sync, currentTime: v.currentTime };
  },
  // A seek while playing, to 1.5.
  seek_playing: async () => {
    const v = video({ preload: 'auto', muted: true });
    const log = rec(v);
    v.src = '/color-steps.mp4';
    document.body.appendChild(v);
    await until(v, 'canplaythrough', 5000);
    await log.play();
    await sleep(300);
    log.mark('currentTime=1.5');
    v.currentTime = 1.5;
    await until(v, 'ended', 4000);
    await sleep(300);
    return log;
  },
  // `loop`: the end wraps to 0 and playback continues; then pause.
  loop: async () => {
    const v = video({ preload: 'auto', muted: true, loop: '' });
    const log = rec(v);
    v.src = '/color-steps.mp4';
    document.body.appendChild(v);
    await until(v, 'canplaythrough', 5000);
    await log.play();
    await sleep(2600);
    log.mark('pause()');
    v.pause();
    await sleep(200);
    return { ...log, ended: v.ended };
  },
  // volume, muted and playbackRate writes: their events and their read-back.
  volume_rate: async () => {
    const v = video({ preload: 'auto' });
    const log = rec(v);
    v.src = '/color-steps.mp4';
    document.body.appendChild(v);
    await until(v, 'canplaythrough', 5000);
    log.mark('volume=0.5'); v.volume = 0.5;
    log.mark('volume=0.5 again'); v.volume = 0.5;
    log.mark('muted=true'); v.muted = true;
    log.mark('playbackRate=2'); v.playbackRate = 2;
    log.mark('defaultPlaybackRate=1.5'); v.defaultPlaybackRate = 1.5;
    let thrown = null;
    try { v.volume = 2; } catch (e) { thrown = e.name; }
    await sleep(200);
    return { ...log, volume: v.volume, muted: v.muted, rate: v.playbackRate, defaultRate: v.defaultPlaybackRate, volume2: thrown };
  },
  // P-autoplay: `autoplay muted` plays with no activation.
  autoplay_muted: async () => {
    const v = video({ preload: 'auto', muted: true, autoplay: '' });
    const log = rec(v);
    v.src = '/color-steps.mp4';
    document.body.appendChild(v);
    await sleep(1000);
    return { ...log, paused: v.paused };
  },
  // `autoplay` unmuted, no activation: it does not play.
  autoplay_unmuted: async () => {
    const v = video({ preload: 'auto', autoplay: '' });
    const log = rec(v);
    v.src = '/color-steps.mp4';
    document.body.appendChild(v);
    await sleep(1000);
    return { ...log, paused: v.paused };
  },
  // play() unmuted with no user activation.
  play_unmuted_no_activation: async () => {
    const v = video({ preload: 'auto' });
    const log = rec(v);
    v.src = '/color-steps.mp4';
    document.body.appendChild(v);
    await until(v, 'canplaythrough', 5000);
    await log.play();
    await sleep(300);
    return { ...log, paused: v.paused };
  },
  // play() on a 404: the load fails and the promise rejects.
  play_404: async () => {
    const v = video({ preload: 'auto', muted: true });
    const log = rec(v);
    v.src = '/missing.mp4';
    document.body.appendChild(v);
    await log.play();
    await sleep(500);
    return { ...log, error: v.error && v.error.code };
  },
  // pause() while a play() is pending (before data): the promise is aborted.
  pause_pending_play: async () => {
    const v = video({ preload: 'none', muted: true });
    const log = rec(v);
    v.src = '/color-steps.mp4';
    document.body.appendChild(v);
    log.play();
    log.mark('pause()');
    v.pause();
    await sleep(500);
    return log;
  },
  // currentTime advances between events while playing (two reads 200 ms apart).
  time_advances: async () => {
    const v = video({ preload: 'auto', muted: true });
    v.src = '/color-steps.mp4';
    document.body.appendChild(v);
    await until(v, 'canplaythrough', 5000);
    await v.play();
    await sleep(200);
    const a = v.currentTime;
    await sleep(200);
    const b = v.currentTime;
    v.pause();
    return { delta: Math.round((b - a) * 100) / 100 };
  },
  // ---- R1 follow-ups (#1766, review 6231363398).
  // (1) playbackRate / defaultPlaybackRate limits, and the load algorithm's rate reset.
  rate_limits: async () => {
    const v = video({ preload: 'auto' });
    const log = rec(v);
    v.src = '/color-steps.mp4';
    document.body.appendChild(v);
    await until(v, 'canplaythrough', 5000);
    const tries = {};
    for (const prop of ['playbackRate', 'defaultPlaybackRate']) {
      for (const val of [-1, 0, 0.05, 0.0625, 16, 17, 3]) {
        let r;
        try { v[prop] = val; r = 'ok'; } catch (e) { r = e.name; }
        tries[prop + '=' + val] = r + ':' + v[prop];
      }
    }
    v.defaultPlaybackRate = 1.5;
    v.playbackRate = 2;
    log.mark('load()');
    v.load();
    const afterLoad = { rate: v.playbackRate, defaultRate: v.defaultPlaybackRate };
    await until(v, 'canplaythrough', 5000);
    await sleep(100);
    return { ...log, tries, after_load: afterLoad, final: { rate: v.playbackRate, defaultRate: v.defaultPlaybackRate } };
  },
  // (2) A pending play() and a new load: src changed before data.
  pending_play_new_src: async () => {
    const v = video({ preload: 'none', muted: true });
    const log = rec(v);
    v.src = '/color-steps.mp4';
    document.body.appendChild(v);
    log.play();
    log.mark('src=again');
    v.src = '/color-steps.mp4?2';
    await sleep(800);
    v.pause();
    await sleep(100);
    return log;
  },
  // (2) A pending play() and load().
  pending_play_load: async () => {
    const v = video({ preload: 'none', muted: true });
    const log = rec(v);
    v.src = '/color-steps.mp4';
    document.body.appendChild(v);
    log.play();
    log.mark('load()');
    v.load();
    await sleep(800);
    v.pause();
    await sleep(100);
    return log;
  },
  // (2) A pending play() and removal from the document.
  pending_play_removed: async () => {
    const v = video({ preload: 'none', muted: true });
    const log = rec(v);
    v.src = '/color-steps.mp4';
    document.body.appendChild(v);
    log.play();
    log.mark('remove()');
    v.remove();
    await sleep(800);
    return { ...log, paused: v.paused };
  },
  // (3) A playing element removed, then put back: its state reads.
  reinsert: async () => {
    const v = video({ preload: 'auto', muted: true });
    const log = rec(v);
    v.src = '/color-steps.mp4';
    document.body.appendChild(v);
    await until(v, 'canplaythrough', 5000);
    await log.play();
    await sleep(300);
    log.mark('remove()');
    v.remove();
    await sleep(300);
    const removed = { paused: v.paused, t: +v.currentTime.toFixed(1) };
    log.mark('append');
    document.body.appendChild(v);
    await sleep(300);
    const back = { paused: v.paused, t: +v.currentTime.toFixed(1) };
    await log.play();
    await until(v, 'ended', 4000);
    await sleep(100);
    return { ...log, removed, back, final: { paused: v.paused, ended: v.ended, t: +v.currentTime.toFixed(2) } };
  },
  // (4) currentTime set before metadata: kept and used as the start position.
  time_before_metadata: async () => {
    const v = video({ preload: 'none' });
    const log = rec(v);
    v.src = '/color-steps.mp4';
    document.body.appendChild(v);
    await sleep(200);
    log.mark('currentTime=1.25');
    v.currentTime = 1.25;
    const read = { t: v.currentTime, rs: v.readyState, seeking: v.seeking };
    log.mark('preload=auto');
    v.preload = 'auto';
    await until(v, 'canplaythrough', 5000);
    await sleep(200);
    return { ...log, read, final: { t: v.currentTime, seeking: v.seeking } };
  },
  // (5) Unmuting a muted, playing element with no user activation.
  unmute_while_playing: async () => {
    const v = video({ preload: 'auto', muted: true });
    const log = rec(v);
    v.src = '/color-steps.mp4';
    document.body.appendChild(v);
    await until(v, 'canplaythrough', 5000);
    await log.play();
    await sleep(200);
    log.mark('muted=false');
    v.muted = false;
    await sleep(300);
    const r = { ...log, paused: v.paused, muted: v.muted };
    v.pause();
    return r;
  },
  // (6) timeupdate spacing in wall time at rate 2 and 0.5.
  timeupdate_clock: async () => {
    const out = {};
    for (const rate of [2, 0.5]) {
      const v = video({ preload: 'auto', muted: true });
      v.src = '/color-steps.mp4';
      document.body.appendChild(v);
      await until(v, 'canplaythrough', 5000);
      v.playbackRate = rate;
      const stamps = [];
      v.addEventListener('timeupdate', () => stamps.push(performance.now()));
      await v.play();
      await sleep(900);
      v.pause();
      const gaps = stamps.slice(1).map((t, i) => t - stamps[i]).filter((g) => g > 50);
      gaps.sort((a, b) => a - b);
      out['rate' + rate] = { count: stamps.length, median_gap_ms: Math.round(gaps[gaps.length >> 1] || 0) };
      v.remove();
    }
    return out;
  },
  // #1766 R1 (2): the `muted` content attribute only seeds `muted` when the parser makes
  // the element (HTML §4.8.11.10, "default muted"). The R1 bypass script, in one task:
  // set the attribute by script, insert, play(), remove the attribute.
  muted_attr_script: async () => {
    const v = document.createElement('video');
    v.preload = 'auto';
    const log = rec(v);
    v.setAttribute('muted', '');
    const mutedAfterSet = v.muted;
    v.src = '/color-steps.mp4';
    document.body.appendChild(v);
    log.play();
    v.removeAttribute('muted');
    const mutedAfterRemove = v.muted;
    await sleep(800);
    const r = { ...log, mutedAfterSet, mutedAfterRemove, paused: v.paused, muted: v.muted, defaultMuted: v.defaultMuted };
    v.pause();
    return r;
  },
  // A parsed `<video muted>` (innerHTML), playing, then the attribute removed: still muted;
  // its clone; defaultMuted = false.
  muted_attr_parsed: async () => {
    const box = document.createElement('div');
    box.innerHTML = '<video muted preload=auto src="/color-steps.mp4"></video>';
    const v = box.firstChild;
    const log = rec(v);
    const parsed = v.muted;
    document.body.appendChild(box);
    await until(v, 'canplaythrough', 5000);
    await log.play();
    await sleep(200);
    log.mark('removeAttribute(muted)');
    v.removeAttribute('muted');
    await sleep(300);
    const afterRemove = { muted: v.muted, paused: v.paused };
    v.setAttribute('muted', '');
    const clone = v.cloneNode(true);
    const r = { ...log, parsed, afterRemove, cloneMuted: clone.muted, cloneDefaultMuted: clone.defaultMuted };
    v.defaultMuted = false;
    r.afterDefaultMutedFalse = v.muted;
    v.pause();
    return r;
  },
  // (nit) play() on a muted element never inserted: does it load and play?
  detached_play: async () => {
    const v = video({ preload: 'auto', muted: true });
    const log = rec(v);
    v.src = '/color-steps.mp4';
    log.play();
    await sleep(1200);
    const r = { ...log, paused: v.paused, currentTime: +v.currentTime.toFixed(2), rs: v.readyState };
    v.pause();
    return r;
  },
};

// With user activation: play() unmuted inside a real click's handler.
async function activatedCase() {
  const page = await servedPage();
  await page.evaluate(async () => {
    const v = video({ preload: 'auto' });
    window.log = rec(v);
    v.src = '/color-steps.mp4';
    document.body.appendChild(v);
    await until(v, 'canplaythrough', 5000);
    document.body.style.minHeight = '100px';
    document.body.addEventListener('click', () => window.log.play(), { once: true });
  });
  await page.mouse.click(10, 10);
  await page.waitForTimeout(500);
  const result = await page.evaluate(() => {
    const v = document.querySelector('video');
    const r = { ...window.log, paused: v.paused };
    v.pause();
    return r;
  });
  await page.close();
  return result;
}

const out = {};
for (const [name, fn] of Object.entries(CASES).filter(([n]) => !ONLY || ONLY.includes(n))) {
  const page = await servedPage();
  out[name] = await page.evaluate(`(${fn.toString()})()`);
  await page.close();
}
if (!ONLY || ONLY.includes('play_unmuted_after_click')) out.play_unmuted_after_click = await activatedCase();

console.log(JSON.stringify(out, null, 1));
await browser.close();
mkdirSync(dirname(RECEIPT), { recursive: true });
writeFileSync(
  RECEIPT,
  JSON.stringify(
    {
      chrome: PIN,
      fixture: 'fixtures/media/color-steps.mp4',
      autoplay_policy: 'document-user-activation-required',
      autoplay_enforced: ONLY ? JSON.parse(readFileSync(RECEIPT, 'utf8')).autoplay_enforced : !(out.autoplay_unmuted.paused === false),
      cases: ONLY ? { ...JSON.parse(readFileSync(RECEIPT, 'utf8')).cases, ...out } : out,
    },
    null,
    2,
  ) + '\n',
);
console.log('receipt ' + RECEIPT);
