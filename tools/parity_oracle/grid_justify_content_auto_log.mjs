// What the pinned Chrome gives auto columns under `justify-content` other
// than normal/stretch when their items' min-content and max-content differ:
// each auto column grows toward its items' max-content (css-grid-1 §12.6
// maximize tracks) and is not stretched (§12.8). Items are runs of 60px or
// 100px inline-blocks at font-size 0, so min-content is one block and
// max-content the whole run. Writes
// docs/diagnostics/2026-12-09/grid_justify_content_auto_cft148.json.
// usage: node tools/parity_oracle/grid_justify_content_auto_log.mjs
import { chromium } from 'playwright';
import { writeFileSync } from 'fs';
import { dirname, join } from 'path';
import { fileURLToPath } from 'url';
import { getDeterministicLaunchOptions, getPinnedExecutablePath } from './deterministic.mjs';

const PIN = '148.0.7778.216';
const RECEIPT = join(dirname(fileURLToPath(import.meta.url)),
  '../../docs/diagnostics/2026-12-09/grid_justify_content_auto_cft148.json');

const browser = await chromium.launch({
  ...getDeterministicLaunchOptions(),
  executablePath: getPinnedExecutablePath({ required: true }),
});
if (browser.version() !== PIN) {
  throw new Error(`expected Chrome for Testing ${PIN}, got ${browser.version()}`);
}
const page = await browser.newPage({ viewport: { width: 800, height: 600 } });
const run = (w, n) => Array(n).fill(`<span style="display:inline-block;width:${w}px;height:5px"></span>`).join(' ');
const cases = [];
async function probe(label, css, items) {
  await page.setContent(`<style>body{margin:0}#g{display:grid;column-gap:10px;width:500px;font-size:0;${css}}</style><div id=g>${items}</div>`);
  const value = await page.evaluate(() => Array.prototype.map.call(document.querySelectorAll('#g>div'),
    d => { const r = d.getBoundingClientRect(); return Math.round(r.left) + ':' + Math.round(r.width); }).join(' '));
  console.log(`${label}: ${value}`);
  cases.push({ label, css, value });
}
const two = `<div>${run(60, 2)}</div>`;
await probe('one auto column, center', 'justify-content:center', two);
await probe('one auto column, place-content center, item width 100%', 'place-content:center', `<div style="width:100%">${run(60, 2)}</div>`);
await probe('100px auto auto, start', 'grid-template-columns:100px auto auto;justify-content:start', `<div>${run(100, 1)}</div>${two}<div>${run(60, 3)}</div>`);
await probe('auto auto past the space, start', 'grid-template-columns:auto auto;justify-content:start', `<div>${run(100, 4)}</div><div>${run(100, 4)}</div>`);
await probe('auto auto past the space, normal', 'grid-template-columns:auto auto', `<div>${run(100, 4)}</div><div>${run(100, 4)}</div>`);
// #1805 R1/R2: spanning items, and values the parser drops or prefixes.
await probe('centered auto auto under a full-width header', 'grid-template-columns:auto auto;justify-content:center',
  `<div style="grid-column:1/-1">${run(60, 2)}</div><div>${run(60, 3)}</div><div>${run(60, 3)}</div>`);
await probe('one span-2 item, start', 'grid-template-columns:auto auto;justify-content:start',
  `<div style="grid-column:span 2">${run(60, 6)}</div>`);
await probe('span-2 beside single-span items, center, auto auto auto', 'grid-template-columns:auto auto auto;justify-content:center',
  `<div style="grid-column:span 2">${run(60, 5)}</div><div>${run(60, 2)}</div><div>${run(60, 3)}</div><div>${run(60, 2)}</div>`);
const fixed = '<div><div style="width:100px;height:5px"></div></div><div><div style="width:140px;height:5px"></div></div><div><div style="width:40px;height:5px"></div></div>';
for (const value of ['bogus', 'revert', 'safe center', 'unsafe end', 'left', 'right']) {
  await probe(`100px auto auto, justify-content: ${value}`, `font-size:16px;grid-template-columns:100px auto auto;justify-content:${value}`, fixed);
}
await browser.close();
writeFileSync(RECEIPT, JSON.stringify({ chrome: PIN, viewport: '800x600', cases }, null, 2) + '\n');
