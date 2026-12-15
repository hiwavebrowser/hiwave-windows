// What the pinned Chrome reads after the three writes of #1779's R1 scenarios
// (paint_style_read_tests / restyle_invalidation_tests): a custom property
// reaching a slotted child's width, a custom property that makes a transform
// come over a fixed descendant (from `none` and from an invalid `10px`), and
// `:host-context()` on a nested host after a class write inside a shadow tree.
// Writes docs/diagnostics/2026-12-09/style_write_paint_check_cft148.json.
// usage: node tools/parity_oracle/style_write_paint_check_log.mjs
import { chromium } from 'playwright';
import { writeFileSync } from 'fs';
import { dirname, join } from 'path';
import { fileURLToPath } from 'url';
import { getDeterministicLaunchOptions, getPinnedExecutablePath } from './deterministic.mjs';

const PIN = '148.0.7778.216';
const RECEIPT = join(dirname(fileURLToPath(import.meta.url)),
  '../../docs/diagnostics/2026-12-09/style_write_paint_check_cft148.json');

const browser = await chromium.launch({
  ...getDeterministicLaunchOptions(),
  executablePath: getPinnedExecutablePath({ required: true }),
});
if (browser.version() !== PIN) {
  throw new Error(`expected Chrome for Testing ${PIN}, got ${browser.version()}`);
}
const page = await browser.newPage({ viewport: { width: 400, height: 200 } });
const cases = [];
async function probe(label, html, script) {
  await page.setContent(html);
  const value = await page.evaluate(script);
  console.log(`${label}: ${value}`);
  cases.push({ label, value: String(value) });
}

await probe('slotted inline width after --w write',
  "<html><head><style>body{margin:0} x-card{display:block}</style></head><body>" +
  "<x-card id=card><p id=p style='width:var(--w);height:10px;margin:0'>text</p></x-card>" +
  "<script>document.getElementById('card').attachShadow({mode:'open'}).innerHTML = " +
  "'<div id=wrap style=\"--w:100px\"><slot></slot></div>';</script></body></html>",
  "var w = document.getElementById('card').shadowRoot.getElementById('wrap'); " +
  "w.style.setProperty('--w', '300px'); document.getElementById('p').offsetWidth");
await probe('slotted width by the outer tree sheet after --w write',
  "<html><head><style>body{margin:0}</style></head><body><div id=outer></div>" +
  "<script>var o = document.getElementById('outer').attachShadow({mode:'open'}); " +
  "o.innerHTML = '<style>x-card{display:block} p{width:var(--w);height:10px;margin:0}</style><x-card id=card><p id=p>text</p></x-card>'; " +
  "o.getElementById('card').attachShadow({mode:'open'}).innerHTML = '<div id=wrap style=\"--w:100px\"><slot></slot></div>';</script></body></html>",
  "var o = document.getElementById('outer').shadowRoot; " +
  "o.getElementById('card').shadowRoot.getElementById('wrap').style.setProperty('--w', '300px'); " +
  "o.getElementById('p').offsetWidth");
for (const start of ['none', '10px']) {
  for (const read of ['getBoundingClientRect().left', 'offsetLeft', 'offsetWidth']) {
    await probe(`--t from ${start} to translateX(0px), fixed child ${read}`,
      "<html><head><style>body{margin:0} #a{margin-left:50px;width:100px;height:20px;transform:var(--t)} " +
      `#f{position:fixed;left:0;top:0;width:100%}</style></head><body><div id=a style='--t:${start}'><span id=f>f</span></div></body></html>`,
      "var a = document.getElementById('a'); a.style.setProperty('--t', 'translateX(0px)'); " +
      `document.getElementById('f').${read}`);
  }
}
await probe(':host-context(.dark) on a nested host after a class write in the outer tree',
  "<!DOCTYPE html><html><head><style>body{margin:0}</style></head><body><div id=outer></div>" +
  "<script>var a = document.getElementById('outer').attachShadow({mode: 'open'}); " +
  "a.innerHTML = '<div class=theme id=theme><x-b id=xb>b</x-b></div>'; " +
  "a.getElementById('xb').attachShadow({mode: 'open'}).innerHTML = " +
  "'<style>:host{display:block;color:rgb(0,0,0)} :host-context(.dark){color:rgb(255,255,255)}</style><slot></slot>';</script></body></html>",
  "var r = document.getElementById('outer').shadowRoot; r.getElementById('theme').classList.add('dark'); " +
  "getComputedStyle(r.getElementById('xb')).color");

writeFileSync(RECEIPT, JSON.stringify({ chrome: browser.version(), cases }, null, 1) + '\n');
await browser.close();
