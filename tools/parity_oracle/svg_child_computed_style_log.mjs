// SVG-CHILD-COMPUTED-STYLE: what the pinned Chrome reports for getComputedStyle (font-size, display)
// of an inline svg's descendants: class rules on g, use and path, inheritance, and a sprite symbol.
// Writes docs/diagnostics/2026-12-10/svg_child_computed_style_cft148.txt (window.report() of svg_child_computed_style.html).
// usage: PARITY_CHROME_PATH=... node tools/parity_oracle/svg_child_computed_style_log.mjs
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
await page.setContent(readFileSync(join(DIR, 'svg_child_computed_style.html'), 'utf8'));
const report = await page.evaluate(() => window.report());
await browser.close();
writeFileSync(join(DIR, 'svg_child_computed_style_cft148.txt'),
  `# Chrome for Testing ${PIN}: window.report() of svg_child_computed_style.html (tools/parity_oracle/svg_child_computed_style_log.mjs)\n${report}\n`);
console.log(report);
