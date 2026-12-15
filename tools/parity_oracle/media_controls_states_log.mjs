// MEDIA-AVF Milestone 1 step 5, part 2: Chrome 148's media controls in their states,
// measured. A <video controls width=480> (color-steps.mp4) at (0, 0) on a white page:
// - paused:   loaded and paused, the mouse away (the big play button, the loading panel);
// - stalled:  the media request never answers (the loading spinner);
// - idle:     playing (muted, loop), the mouse away: the bar over time (the idle rule);
// - hover:    playing, the mouse still over the video: the bar over 10 s;
// - leave:    playing, the mouse over the video, then away 1 s in;
// - enter:    playing, the mouse away, then over the video 2 s in;
// - wiggle:   playing, the mouse over the video, moved in small steps 1 s in, then still;
// - moved:    after "hover" hid the bar, the mouse moves: does it come back;
// - volume:   paused, the mouse on the mute button (the volume slider);
// - tab1..8: focus on a button before the video, then Tab 1-8 times: which part has
//             focus and its outline;
// - space:    after tab1, Space: does it play;
// - keys:     the video element itself focused (m.focus()), Space then 'k': paused after each.
// The controls are a closed user-agent shadow tree, nested shadow roots included (the
// loading panel has its own), so the DOM domain (pierce: true) walks it.
// Writes docs/diagnostics/2026-12-07/media_controls_states_cft148.json (+ PNGs).
//   PARITY_CHROME_PATH=<pinned Chrome for Testing> node tools/parity_oracle/media_controls_states_log.mjs
import { chromium } from 'playwright';
import { readFileSync, writeFileSync, mkdirSync } from 'fs';
import { dirname, join } from 'path';
import { fileURLToPath } from 'url';
import { getDeterministicLaunchOptions, getPinnedExecutablePath } from './deterministic.mjs';

const PIN = '148.0.7778.216';
const ROOT = join(dirname(fileURLToPath(import.meta.url)), '../..');
const OUT = join(ROOT, 'docs/diagnostics/2026-12-07');
const FIXTURE = readFileSync(join(ROOT, 'fixtures/media/color-steps.mp4'));
const STYLES = ['display', 'visibility', 'opacity', 'background-color', 'width', 'height',
  'outline-style', 'outline-color', 'outline-width', 'outline-offset', 'border-radius', 'transition-duration',
  'transition-delay', 'cursor'];
const VIDEO = '<video id=m controls src="/color-steps.mp4" width=480></video>';

const browser = await chromium.launch({
  ...getDeterministicLaunchOptions(),
  headless: true,
  executablePath: getPinnedExecutablePath({ required: true }),
});
if (browser.version() !== PIN) throw new Error(`expected ${PIN}, got ${browser.version()}`);
mkdirSync(OUT, { recursive: true });

async function open(markup) {
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 });
  await page.route('http://media.test/**', async (route) => {
    const url = new URL(route.request().url());
    if (url.pathname === '/') {
      return route.fulfill({
        contentType: 'text/html',
        body: `<!doctype html><style>html,body{margin:0;background:#fff}#m{display:block}</style>${markup}`,
      });
    }
    if (url.pathname === '/stall.mp4') return; // never answered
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
  await page.mouse.move(700, 550);
  await page.goto('http://media.test/');
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('DOM.enable');
  await cdp.send('CSS.enable');
  return { page, cdp };
}

async function loaded(page) {
  await page.evaluate(async () => {
    const m = document.getElementById('m');
    if (m.readyState < 1) await new Promise((r) => { m.addEventListener('loadedmetadata', r, { once: true }); setTimeout(r, 5000); });
  });
}

// Every element of #m's controls (nested shadow roots included) that has a box: pseudo,
// aria-label, border box, styles. `only` limits it to those pseudo names.
async function walk(cdp, only) {
  const { root } = await cdp.send('DOM.getDocument', { depth: -1, pierce: true });
  const find = (n) => {
    if (n.attributes && n.attributes.includes('id') && n.attributes[n.attributes.indexOf('id') + 1] === 'm') return n;
    for (const c of [...(n.children || []), ...(n.shadowRoots || [])]) {
      const f = find(c);
      if (f) return f;
    }
    return null;
  };
  const m = find(root);
  const parts = [];
  const visit = async (n, depth) => {
    if (n.nodeType === 1) {
      const attrs = {};
      for (let i = 0; i < (n.attributes || []).length; i += 2) attrs[n.attributes[i]] = n.attributes[i + 1];
      const name = attrs.pseudo || attrs.id || attrs.class || null;
      let box = null;
      try {
        const { model } = await cdp.send('DOM.getBoxModel', { nodeId: n.nodeId });
        const q = model.border;
        box = [q[0], q[1], q[2] - q[0], q[5] - q[1]].map((v) => +v.toFixed(2));
      } catch { box = null; }
      if (!box && !only) return;
      if (!only || only.includes(attrs.pseudo)) {
        const style = {};
        const { computedStyle } = await cdp.send('CSS.getComputedStyleForNode', { nodeId: n.nodeId });
        for (const p of computedStyle) if (STYLES.includes(p.name)) style[p.name] = p.value;
        if (style.display !== 'none' || only) {
          parts.push({ depth, tag: n.localName, pseudo: attrs.pseudo || null, name, aria: attrs['aria-label'] || null,
            class: attrs.class || null, box, style });
        }
      }
    }
    for (const c of [...(n.shadowRoots || []), ...(n.children || [])]) await visit(c, depth + 1);
  };
  for (const sr of m.shadowRoots || []) for (const c of sr.children || []) await visit(c, 0);
  return parts;
}

const state = (page) => page.evaluate(() => {
  const m = document.getElementById('m');
  return { paused: m.paused, rs: m.readyState, ns: m.networkState, t: +m.currentTime.toFixed(2), active: document.activeElement && (document.activeElement.id || document.activeElement.localName) };
});
const shot = (page, label) => page.screenshot({ path: join(OUT, `media_controls_states_${label}.png`), clip: { x: 0, y: 0, width: 480, height: 360 } });

const cases = {};
const BAR = ['-webkit-media-controls', '-webkit-media-controls-panel', '-internal-media-controls-button-panel', '-webkit-media-controls-timeline',
  '-webkit-media-controls-play-button'];

{ // paused
  const { page, cdp } = await open(VIDEO);
  await loaded(page);
  await page.waitForTimeout(1500);
  cases.paused = { state: await state(page), parts: await walk(cdp) };
  await shot(page, 'paused');
  await page.close();
}
{ // stalled
  const { page, cdp } = await open('<video id=m controls src="/stall.mp4" width=480 height=360></video>');
  await page.waitForTimeout(1500);
  cases.stalled = { state: await state(page), parts: await walk(cdp) };
  await shot(page, 'stalled');
  await page.close();
}
for (const [label, mouse] of [['idle', [700, 550]], ['hover', [240, 180]], ['leave', [240, 180]], ['enter', [700, 550]], ['wiggle', [240, 180]]]) {
  const { page, cdp } = await open(VIDEO.replace('controls', 'controls muted loop'));
  await loaded(page);
  await page.mouse.move(...mouse);
  await page.waitForTimeout(300);
  const t0 = Date.now();
  await page.evaluate(() => document.getElementById('m').play());
  const samples = [];
  // leave: the mouse goes away 1 s in; enter: it comes over the video 2 s in.
  let moved = false;
  while (Date.now() - t0 < (label === 'hover' || label === 'wiggle' ? 10000 : 5000)) {
    if (!moved && label === 'leave' && Date.now() - t0 > 1000) { await page.mouse.move(700, 550); moved = Date.now() - t0; }
    if (!moved && label === 'enter' && Date.now() - t0 > 2000) { await page.mouse.move(240, 180); moved = Date.now() - t0; }
    if (!moved && label === 'wiggle' && Date.now() - t0 > 1000) {
      for (let i = 1; i <= 5; i++) await page.mouse.move(240 + 4 * i, 180 + 2 * i, { steps: 2 });
      moved = Date.now() - t0;
    }
    samples.push({ ms: Date.now() - t0, state: await state(page), parts: await walk(cdp, BAR) });
    await page.waitForTimeout(200);
  }
  cases[label] = { mouse, moved_at_ms: moved || null, samples };
  if (label === 'hover') {
    await shot(page, 'hover-hidden');
    await page.mouse.move(250, 190);
    const t1 = Date.now();
    const back = [];
    while (Date.now() - t1 < 1000) {
      back.push({ ms: Date.now() - t1, parts: await walk(cdp, BAR) });
      await page.waitForTimeout(100);
    }
    cases.moved = { mouse: [250, 190], samples: back };
  }
  await page.close();
}
{ // volume
  const { page, cdp } = await open(VIDEO);
  await loaded(page);
  await page.mouse.move(336 + 24, 288 + 24);
  await page.waitForTimeout(800);
  cases.volume = { state: await state(page), parts: await walk(cdp) };
  await shot(page, 'volume');
  await page.close();
}
{ // tab1..3, then space
  const { page, cdp } = await open('<button id=b>b</button>' + VIDEO);
  await loaded(page);
  await page.focus('#b');
  for (let i = 1; i <= 8; i++) {
    await page.keyboard.press('Tab');
    await page.waitForTimeout(300);
    cases[`tab${i}`] = { state: await state(page), parts: (await walk(cdp)).filter((p) => p.style['outline-style'] !== 'none') };
    await shot(page, `tab${i}`);
    if (i === 1) {
      // Back to the play button for the Space case below.
    }
  }
  await page.close();
}
{ // space on the play button (one Tab from the button before the video)
  const { page } = await open('<button id=b>b</button>' + VIDEO.replace('controls', 'controls muted'));
  await loaded(page);
  await page.focus('#b');
  await page.keyboard.press('Tab');
  await page.waitForTimeout(200);
  const before = await state(page);
  await page.keyboard.press('Space');
  await page.waitForTimeout(500);
  cases.space = { before, after: await state(page) };
  await page.close();
}
{ // keys on the focused video element
  const { page } = await open(VIDEO.replace('controls', 'controls muted'));
  await loaded(page);
  const focus = await page.evaluate(() => { const m = document.getElementById('m'); m.focus(); return { active: document.activeElement.id, tabIndex: m.tabIndex }; });
  const seq = [];
  for (const key of ['Space', 'k', 'Space']) {
    await page.keyboard.press(key);
    await page.waitForTimeout(400);
    seq.push({ key, ...(await state(page)) });
  }
  cases.keys = { focus, seq };
  await page.close();
}

await browser.close();
const receipt = join(OUT, 'media_controls_states_cft148.json');
writeFileSync(receipt, JSON.stringify({ chrome: PIN, generated_by: 'tools/parity_oracle/media_controls_states_log.mjs', cases }, null, 1) + '\n');
console.log('receipt', receipt);
