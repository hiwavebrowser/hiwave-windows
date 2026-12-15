// C2X-SVG-USE-BOX: what the pinned Chrome reports for getBoundingClientRect() and getBBox() of a
// <use> (census2x svg-use: sentinel c2x-u0 must be drawn). Seven cases: a symbol, a symbol at use
// x/y, a path target, a symbol whose viewBox differs from the use's size, a use with width/height,
// a <g> target under a use transform in a 2x svg, and a missing href.
// Writes docs/diagnostics/2026-12-10/svg_use_box_cft148.txt (window.report() of svg_use_box.html).
// usage: PARITY_CHROME_PATH=... node tools/parity_oracle/svg_use_box_log.mjs
import { chromium } from 'playwright';
import { readFileSync, writeFileSync } from 'fs';
import { dirname, join } from 'path';
import { fileURLToPath } from 'url';
import { getDeterministicLaunchOptions, getPinnedExecutablePath } from './deterministic.mjs';

const PIN = '148.0.7778.216';
const DIR = join(dirname(fileURLToPath(import.meta.url)), '../../docs/diagnostics/2026-12-10');

const browser = await chromium.launch({
  ...getDeterministicLaunchOptions(),
  executablePath: getPinnedExecutablePath({ required: true }),
});
if (browser.version() !== PIN) {
  throw new Error(`expected Chrome for Testing ${PIN}, got ${browser.version()}`);
}
const page = await browser.newPage({ viewport: { width: 800, height: 600 } });
await page.setContent(readFileSync(join(DIR, 'svg_use_box.html'), 'utf8'));
const report = await page.evaluate(() => window.report());
await browser.close();
writeFileSync(join(DIR, 'svg_use_box_cft148.txt'),
  `# Chrome for Testing ${PIN}: window.report() of svg_use_box.html (tools/parity_oracle/svg_use_box_log.mjs)\n${report}\n`);
console.log(report);
