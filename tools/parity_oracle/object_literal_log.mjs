// Chrome's result for the object-literal probe (OBJ-LITERAL): the expected text of
// crates/rustkit-js/tests/object_literal.rs, which runs the same file in RustKit.
// Usage: PARITY_CHROME_PATH=<Chrome for Testing 148.0.7778.216> node object_literal_log.mjs
import { chromium } from 'playwright';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const WANT = '148.0.7778.216';
if (!process.env.PARITY_CHROME_PATH) {
  console.error('PARITY_CHROME_PATH must name Chrome for Testing ' + WANT);
  process.exit(2);
}
const probe = readFileSync(
  fileURLToPath(new URL('../../crates/rustkit-js/tests/object_literal_probe.js', import.meta.url)),
  'utf8',
);
const browser = await chromium.launch({ executablePath: process.env.PARITY_CHROME_PATH });
if (browser.version() !== WANT) {
  console.error('expected Chrome ' + WANT + ', got ' + browser.version());
  await browser.close();
  process.exit(2);
}
console.log('chrome ' + browser.version());
const page = await browser.newPage();
await page.setContent('<html><body></body></html>');
const out = await page.evaluate((src) => (0, eval)(src), probe);
console.log(out);
await browser.close();
