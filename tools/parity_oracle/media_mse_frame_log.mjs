// MEDIA-AVF Milestone 2 (docs/design/MEDIA_AVF.md §4, pins §5.2): what a paused <video>
// fed by a MediaSource paints, in the pinned Chrome, on the fragmented-MP4 fixtures of
// tools/media_fixtures/make_mse_fixtures.swift (10 fps, frame n a solid colour from the
// fixture table, index n % 10, so one pixel names the frame).
//
// Each case is one Rig (tools/parity_oracle/media_mse_rig.js) on a white page, its video
// at (0, 0) with the case's style, never played. After the case's appends (and seek),
// two animation frames and a short wait, the page is screenshotted and the pixels at
// fixed points are read; the frame's own centre pixel (drawImage onto a canvas) is
// recorded too.
//
// Writes docs/diagnostics/2026-12-07/media_mse_frame_cft148.json; its test is
// crates/rustkit-engine/src/media_mse_frame_tests.rs.
//   PARITY_CHROME_PATH=<pinned Chrome for Testing> node tools/parity_oracle/media_mse_frame_log.mjs
import { chromium } from 'playwright';
import { PNG } from 'pngjs';
import { readFileSync, writeFileSync, mkdirSync, readdirSync } from 'fs';
import { dirname, join } from 'path';
import { fileURLToPath } from 'url';
import { getDeterministicLaunchOptions, getPinnedExecutablePath } from './deterministic.mjs';

const PIN = '148.0.7778.216';
const ROOT = join(dirname(fileURLToPath(import.meta.url)), '../..');
const RECEIPT = join(ROOT, 'docs/diagnostics/2026-12-07/media_mse_frame_cft148.json');
const FIXTURES = join(ROOT, 'fixtures/media/mse');
const RIG = readFileSync(join(ROOT, 'tools/parity_oracle/media_mse_rig.js'), 'utf8');
const FILES = {};
for (const dir of readdirSync(FIXTURES)) {
  for (const f of readdirSync(join(FIXTURES, dir))) FILES[`/${dir}/${f}`] = readFileSync(join(FIXTURES, dir, f));
}

const AV = 'video/mp4; codecs="avc1.42E01E, mp4a.40.2"';
// The points read, in page pixels: the natural 64x48 box's centre and corners; a
// 200x100 box's middle row across (the letterbox edges of `contain`) and its top and
// bottom rows at the centre.
const NATURAL = [[32, 24], [2, 2], [61, 45], [100, 24]];
const WIDE = [2, 30, 36, 100, 164, 170, 197].map((x) => [x, 50]).concat([[100, 2], [100, 97]]);
// [label, style, segments appended after init.mp4, seek to (or null), points].
const CASES = [
  ['init-only', '', [], null, NATURAL],
  ['seg1', '', ['seg1'], null, NATURAL],
  ['seg1-2-seek-1.55', '', ['seg1', 'seg2'], 1.55, NATURAL],
  ['seg1-contain', 'width:200px;height:100px', ['seg1'], null, WIDE],
  ['seg1-2-seek-1.55-cover', 'width:200px;height:100px;object-fit:cover', ['seg1', 'seg2'], 1.55, WIDE],
];

const browser = await chromium.launch({
  ...getDeterministicLaunchOptions(),
  headless: true,
  executablePath: getPinnedExecutablePath({ required: true }),
});
if (browser.version() !== PIN) throw new Error(`expected ${PIN}, got ${browser.version()}`);

const cases = [];
for (const [label, style, segments, seek, points] of CASES) {
  const page = await browser.newPage({ viewport: { width: 300, height: 200 }, deviceScaleFactor: 1 });
  await page.route('http://media.test/**', async (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === '/') {
      return route.fulfill({
        contentType: 'text/html',
        body: '<!doctype html><style>html,body{margin:0;background:#fff}video{display:block}</style><body></body>',
      });
    }
    const body = FILES[path];
    if (!body) return route.fulfill({ status: 404, body: '' });
    return route.fulfill({ contentType: 'application/octet-stream', body });
  });
  await page.goto('http://media.test/');
  await page.evaluate(RIG);
  const state = await page.evaluate(async ([style, segments, seek, AV]) => {
    const rig = new Rig();
    rig.v.style.cssText = style;
    await rig.open();
    rig.add(AV);
    await rig.append(0, '/av/init.mp4');
    for (const s of segments) await rig.append(0, `/av/${s}.m4s`);
    if (seek !== null) {
      const seeked = rig.until('seeked', 3000);
      rig.v.currentTime = seek;
      await seeked;
    }
    await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
    const r = rig.v.getBoundingClientRect();
    return {
      rs: rig.v.readyState,
      t: rig.v.currentTime,
      box: [r.x, r.y, r.width, r.height],
      centre: rig.v.readyState >= 2 ? rig.centre() : null,
    };
  }, [style, segments, seek, AV]);
  await page.waitForTimeout(200);
  const png = PNG.sync.read(await page.screenshot({ clip: { x: 0, y: 0, width: 300, height: 200 } }));
  const read = points.map(([x, y]) => {
    const i = (y * png.width + x) * 4;
    return { x, y, rgb: [png.data[i], png.data[i + 1], png.data[i + 2]] };
  });
  cases.push({ label, style, segments, seek, ...state, points: read });
  console.log(label, JSON.stringify(state), JSON.stringify(read.map((p) => `${p.x},${p.y}:${p.rgb}`)));
  await page.close();
}
await browser.close();
mkdirSync(dirname(RECEIPT), { recursive: true });
writeFileSync(RECEIPT, JSON.stringify({ chrome: PIN, fixture: 'fixtures/media/mse/av', cases }, null, 2) + '\n');
console.log('receipt ' + RECEIPT);
