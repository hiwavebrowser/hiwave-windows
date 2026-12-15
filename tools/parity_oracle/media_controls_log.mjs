// MEDIA-AVF Milestone 1 step 5 (docs/design/MEDIA_AVF.md §3.6): Chrome 148's default
// media controls, measured. Each case is one paused <video controls> or <audio controls>
// at (0, 0) on a white page, with or without the color-steps.mp4 fixture loaded. The
// controls are a user-agent shadow tree, out of page script's reach, so the DOM domain
// (pierce: true) walks it: for every element in it, its `pseudo`, aria-label, border box
// (relative to the media element) and a few computed styles. A PNG of each case is kept
// beside the receipt.
// Writes docs/diagnostics/2026-12-07/media_controls_cft148.json (+ media_controls_<case>.png).
//   PARITY_CHROME_PATH=<pinned Chrome for Testing> node tools/parity_oracle/media_controls_log.mjs
import { chromium } from 'playwright';
import { readFileSync, writeFileSync, mkdirSync } from 'fs';
import { dirname, join } from 'path';
import { fileURLToPath } from 'url';
import { getDeterministicLaunchOptions, getPinnedExecutablePath } from './deterministic.mjs';

const PIN = '148.0.7778.216';
const ROOT = join(dirname(fileURLToPath(import.meta.url)), '../..');
const OUT = join(ROOT, 'docs/diagnostics/2026-12-07');
const FIXTURE = readFileSync(join(ROOT, 'fixtures/media/color-steps.mp4'));
const STYLES = ['display', 'visibility', 'opacity', 'background-color', 'color', 'font-size', 'font-family',
  'font-weight', 'border-radius', 'width', 'height', 'padding-left', 'padding-right', 'margin-left', 'margin-right',
  'background-image', 'background-size', 'flex', 'cursor'];

// [label, markup of #m, wait for metadata]
const CASES = [
  ['video-empty', '<video id=m controls></video>', false],
  ['video-empty-480', '<video id=m controls width=480 height=360></video>', false],
  ['video-empty-150', '<video id=m controls width=150 height=112></video>', false],
  ['audio-empty-500', '<audio id=m controls style="width:500px"></audio>', false],
  ['video-300', '<video id=m controls src="/color-steps.mp4" style="width:300px;height:150px"></video>', true],
  ['video-natural', '<video id=m controls src="/color-steps.mp4"></video>', true],
  ['video-480', '<video id=m controls src="/color-steps.mp4" width=480></video>', true],
  ['video-640', '<video id=m controls src="/color-steps.mp4" width=640></video>', true],
  ['video-150', '<video id=m controls src="/color-steps.mp4" width=150></video>', true],
  ['audio-empty', '<audio id=m controls></audio>', false],
  ['audio', '<audio id=m controls src="/color-steps.mp4"></audio>', true],
  ['audio-500', '<audio id=m controls src="/color-steps.mp4" style="width:500px"></audio>', true],
];
// The narrow-width rule: which parts Chrome keeps as the element narrows. Only each kept
// part's pseudo and box are recorded (`sweep` in the receipt).
const SWEEP = [];
const fine = (lo, hi) => Array.from({ length: hi - lo }, (_, i) => lo + 1 + i);
for (const w of [...fine(120, 129), ...fine(160, 169), ...fine(190, 199), ...fine(240, 249)]) SWEEP.push([`video-empty-w${w}`, `<video id=m controls style="width:${w}px;height:150px"></video>`, false]);
for (const w of [...fine(80, 99), ...fine(140, 159), ...fine(160, 179), ...fine(200, 219)]) SWEEP.push([`audio-empty-w${w}`, `<audio id=m controls style="width:${w}px"></audio>`, false]);
for (const w of [...fine(280, 284), ...Array.from({ length: 12 }, (_, i) => 245 + 5 * i)]) SWEEP.push([`video-src-w${w}`, `<video id=m controls src="/color-steps.mp4" style="width:${w}px;height:150px"></video>`, true]);
for (let w = 40; w <= 300; w += 10) SWEEP.push([`video-empty-w${w}`, `<video id=m controls style="width:${w}px;height:150px"></video>`, false]);
for (let w = 60; w <= 300; w += 20) SWEEP.push([`audio-empty-w${w}`, `<audio id=m controls style="width:${w}px"></audio>`, false]);

const browser = await chromium.launch({
  ...getDeterministicLaunchOptions(),
  headless: true,
  executablePath: getPinnedExecutablePath({ required: true }),
});
if (browser.version() !== PIN) throw new Error(`expected ${PIN}, got ${browser.version()}`);
mkdirSync(OUT, { recursive: true });

const cases = {};
const sweep = {};
for (const [label, markup, wait] of [...CASES, ...SWEEP]) {
  const swept = label.includes('-w');
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 });
  await page.route('http://media.test/**', async (route) => {
    const url = new URL(route.request().url());
    if (url.pathname === '/') {
      return route.fulfill({
        contentType: 'text/html',
        body: `<!doctype html><style>html,body{margin:0;background:#fff}#m{display:block}</style>${markup}`,
      });
    }
    const range = route.request().headers()['range'];
    if (range) {
      const [, a, b] = /bytes=(\d+)-(\d*)/.exec(range);
      const start = Number(a);
      const end = b ? Math.min(Number(b), FIXTURE.length - 1) : FIXTURE.length - 1;
      return route.fulfill({
        status: 206,
        headers: { 'content-type': 'video/mp4', 'accept-ranges': 'bytes', 'content-range': `bytes ${start}-${end}/${FIXTURE.length}` },
        body: FIXTURE.subarray(start, end + 1),
      });
    }
    return route.fulfill({ contentType: 'video/mp4', headers: { 'accept-ranges': 'bytes' }, body: FIXTURE });
  });
  await page.goto('http://media.test/');
  const element = await page.evaluate(async (wait) => {
    const m = document.getElementById('m');
    if (wait && m.readyState < 1) {
      await new Promise((r) => { m.addEventListener('loadedmetadata', r, { once: true }); setTimeout(r, 5000); });
    }
    await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
    await new Promise((r) => setTimeout(r, 500));
    const b = m.getBoundingClientRect();
    return { w: b.width, h: b.height, duration: m.duration, rs: m.readyState };
  }, wait);
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('DOM.enable');
  await cdp.send('CSS.enable');
  const { root } = await cdp.send('DOM.getDocument', { depth: -1, pierce: true });
  // The media element and its user-agent shadow root.
  const find = (n) => {
    if (n.attributes && n.attributes.includes('id') && n.attributes[n.attributes.indexOf('id') + 1] === 'm') return n;
    for (const c of [...(n.children || []), ...(n.shadowRoots || []), ...(n.contentDocument ? [n.contentDocument] : [])]) {
      const f = find(c);
      if (f) return f;
    }
    return null;
  };
  const m = find(root);
  const parts = [];
  const walk = async (n, depth, path) => {
    if (n.nodeType === 1) {
      const attrs = {};
      for (let i = 0; i < (n.attributes || []).length; i += 2) attrs[n.attributes[i]] = n.attributes[i + 1];
      let box = null;
      try {
        const { model } = await cdp.send('DOM.getBoxModel', { nodeId: n.nodeId });
        const q = model.border;
        box = [q[0], q[1], q[2] - q[0], q[5] - q[1]].map((v) => +v.toFixed(2));
      } catch { box = null; }
      const style = {};
      try {
        const { computedStyle } = await cdp.send('CSS.getComputedStyleForNode', { nodeId: n.nodeId });
        for (const p of computedStyle) if (STYLES.includes(p.name)) style[p.name] = p.value.length > 160 ? p.value.slice(0, 160) + '…' : p.value;
      } catch { /* not styled */ }
      // Not rendered (display none, or no box): neither it nor its subtree is kept. The
      // overflow menu's items are left out too (closed, opacity 0).
      if (!box || style.display === 'none' || /overflow-menu-list-item|overflow-menu-container/.test(attrs.pseudo || '')) return;
      if (style['background-image'] && style['background-image'] !== 'none') style['background-image'] = 'url(…)';
      parts.push({ depth, tag: n.localName, pseudo: attrs.pseudo || null, aria: attrs['aria-label'] || null,
        type: attrs.type || null, box, style });
    } else if (n.nodeType === 3 && n.nodeValue.trim()) {
      parts.push({ depth, text: n.nodeValue.trim() });
      return;
    }
    for (const c of n.children || []) await walk(c, depth + 1, path);
  };
  for (const sr of m.shadowRoots || []) {
    for (const c of sr.children || []) await walk(c, 0, '');
  }
  if (swept) {
    sweep[label] = { markup, kept: parts.filter((p) => p.pseudo && p.style.opacity !== '0' && p.box[2] > 0)
      .map((p) => [p.pseudo, p.box]) };
    await page.close();
    continue;
  }
  await page.screenshot({ path: join(OUT, `media_controls_${label}.png`), clip: { x: 0, y: 0, width: Math.max(1, Math.ceil(element.w)), height: Math.max(1, Math.ceil(element.h)) } });
  cases[label] = { markup, element, parts };
  await page.close();
}
await browser.close();
const receipt = join(OUT, 'media_controls_cft148.json');
writeFileSync(receipt, JSON.stringify({ chrome: PIN, generated_by: 'tools/parity_oracle/media_controls_log.mjs', cases, sweep }, null, 1) + '\n');
console.log('receipt', receipt);
