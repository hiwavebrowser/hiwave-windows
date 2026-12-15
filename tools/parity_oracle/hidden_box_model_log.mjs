// REPLAY-DRAW-MEM: what the pinned Chrome reads for margins, paddings and sizes of elements
// that are not rendered (display: none, or under a display: none ancestor), on the pages
// rustkit-engine's hidden_box_model_tests.rs builds (PAGE, and FLOW for rtl and vertical
// writing modes, border widths and display: contents), plus the wordpress logo-bar loop.
// Writes docs/diagnostics/2026-12-11/hidden_box_model_cft148.json.
//   PARITY_CHROME_PATH=<pinned Chrome for Testing> node tools/parity_oracle/hidden_box_model_log.mjs
import { chromium } from 'playwright';
import { writeFileSync, mkdirSync } from 'fs';
import { dirname, join } from 'path';
import { fileURLToPath } from 'url';
import { getDeterministicLaunchOptions, getPinnedExecutablePath } from './deterministic.mjs';

const PIN = '148.0.7778.216';
const RECEIPT = join(dirname(fileURLToPath(import.meta.url)), '../../docs/diagnostics/2026-12-11/hidden_box_model_cft148.json');
// The test page (hidden_box_model_tests.rs PAGE), with one extra hidden element the tests do
// not pin: a viewport-unit margin.
const PAGE = `<!doctype html><html><head><style>
    :root { --g: 32px }
    body { margin: 0 }
    .hide { display: none }
    .item { margin-inline-end: var(--g); padding: 4px 1em; width: 50px; height: 10px }
    .lit { margin: 20px 7px 3px 2em; font-size: 10px }
    #self { display: none; margin: 5px; padding: 6px }
    #setter { display: none; --g: 12px }
    #outer { display: none } #inner { display: none }
    </style></head><body>
    <div id="vis"><div id="vitem" class="item"></div></div>
    <div class="hide"><div><div id="bar"><div id="hitem" class="item"></div><div id="hlit" class="lit"></div></div></div></div>
    <div id="self"></div>
    <div id="setter"><div><div id="inherits" class="item"></div></div></div>
    <div id="outer"><div id="inner"><div id="nested" class="item"></div></div></div>
    <div class="hide"><div id="pct" style="margin: 10% auto 0 0; padding-left: 5%; width: 25%"></div></div>
    </body></html>`.replace('</body>', '<div class="hide"><div id="vw" style="margin-left: 2vw"></div></div></body>');
const READS = [
  ['vitem', 'margin-inline-end'], ['hitem', 'margin-inline-end'], ['hitem', 'margin-right'], ['hitem', 'margin-left'],
  ['hitem', 'padding-top'], ['hitem', 'padding-left'], ['hitem', 'width'], ['hitem', 'height'],
  ['hlit', 'margin-top'], ['hlit', 'margin-right'], ['hlit', 'margin-bottom'], ['hlit', 'margin-left'],
  ['self', 'margin-top'], ['self', 'padding-right'],
  ['nested', 'margin-inline-end'], ['nested', 'padding-bottom'],
  ['inherits', 'margin-inline-end'], ['inherits', 'margin-right'],
  ['pct', 'margin-top'], ['pct', 'margin-right'], ['pct', 'padding-left'], ['pct', 'width'], ['vw', 'margin-left'],
];

// hidden_box_model_tests.rs FLOW.
const FLOW = `<!doctype html><html><head><style>
    body { margin: 0 }
    .hide { display: none }
    #rtl { direction: rtl; margin-inline-end: 9px; padding-inline-start: 4px }
    #late { margin-inline-start: 7px; direction: rtl }
    #vrl { writing-mode: vertical-rl; margin-inline-end: 11px; margin-block-start: 6px }
    #vlr { writing-mode: vertical-lr; direction: rtl; margin-inline-start: 5px; padding-block-end: 2px }
    #bord { border: 3px solid; border-inline-end-width: 1px }
    #bw { border-width: 4px }
    #cts { display: contents; margin: 8px; padding: 3px; width: 40px }
    .a { direction: rtl; margin-inline-start: 8px }
    .a.b { direction: ltr }
    #vd { --d: rtl; direction: var(--d); margin-inline-start: 6px }
    .m { margin-inline-start: 20px }
    </style></head><body>
    <div class="hide"><div id="rtl"></div><div id="late"></div><div id="vrl"></div><div id="vlr"></div>
    <div dir="rtl"><div id="kid" style="padding-inline-end: 3px"></div></div>
    <div id="bord"></div><div id="bw"></div><div id="ab" class="a b"></div><div id="vd"></div></div>
    <div id="cts"></div>
    <div class="row"><p id="dl" class="m">a</p></div><div class="row" dir="rtl"><p id="dr" class="m">b</p></div>
    <div style="direction: rtl"><div id="vrtl" style="margin-inline-start: 10px; height: 5px"></div></div>
    </body></html>`;
const FLOW_READS = [
  ['rtl', 'margin-inline-end'], ['rtl', 'margin-left'], ['rtl', 'margin-right'], ['rtl', 'padding-right'],
  ['rtl', 'padding-left'], ['rtl', 'padding-inline-start'],
  ['late', 'margin-right'], ['late', 'margin-left'],
  ['vrl', 'margin-bottom'], ['vrl', 'margin-right'], ['vrl', 'margin-top'], ['vrl', 'margin-inline-end'],
  ['vrl', 'margin-block-start'],
  ['vlr', 'margin-bottom'], ['vlr', 'margin-top'], ['vlr', 'padding-right'], ['vlr', 'margin-inline-start'],
  ['kid', 'padding-left'], ['kid', 'padding-right'],
  ['bord', 'border-top-width'], ['bord', 'border-right-width'], ['bord', 'border-left-width'], ['bord', 'border-width'],
  ['bw', 'border-top-width'],
  ['cts', 'margin-top'], ['cts', 'padding-left'], ['cts', 'width'],
  ['vrtl', 'margin-right'], ['vrtl', 'margin-left'], ['vrtl', 'margin-inline-start'],
  ['ab', 'margin-left'], ['ab', 'margin-right'], ['vd', 'margin-right'], ['vd', 'margin-left'],
  ['dl', 'margin-left'], ['dr', 'margin-right'], ['dr', 'margin-left'], ['dr', 'margin-inline-start'],
];

const browser = await chromium.launch({
  ...getDeterministicLaunchOptions(),
  headless: true,
  executablePath: getPinnedExecutablePath({ required: true }),
});
if (browser.version() !== PIN) throw new Error(`expected ${PIN}, got ${browser.version()}`);
const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
await page.setContent(PAGE);
const reads = await page.evaluate((reads) => reads.map(([id, p]) =>
  [id, p, getComputedStyle(document.getElementById(id)).getPropertyValue(p)]), READS);
const geometry = await page.evaluate(() => {
  const x = document.getElementById('hitem');
  return [x.offsetWidth, x.offsetHeight, x.clientWidth, x.getBoundingClientRect().width, x.getBoundingClientRect().height].join(',');
});
const afterWrites = await page.evaluate(() => {
  const x = document.getElementById('hitem');
  document.documentElement.style.setProperty('--g', '40px');
  const a = getComputedStyle(x).getPropertyValue('margin-inline-end');
  x.style.marginRight = '9px';
  return [a, getComputedStyle(x).getPropertyValue('margin-right')];
});
// the_logo_bar_loop_ends_under_a_hidden_breakpoint_block
await page.setContent(PAGE.replace(
  '<div id="bar"><div id="hitem" class="item"></div><div id="hlit" class="lit"></div></div>',
  '<div id="bar">' + '<div class="item">l</div>'.repeat(9) + '</div>'));
const loop = await page.evaluate(() => {
  var bar = document.getElementById('bar'), n = bar.parentNode, i = n.offsetWidth, e = bar.innerHTML;
  bar.innerHTML = e;
  var r = Array.from(bar.children).reduce(function (t, el) { var cs = getComputedStyle(el, null);
    return t + el.offsetWidth + (parseInt(cs.getPropertyValue('margin-inline-end'), 10) || 0); }, 0);
  var s = e, o = 1; for (; (o - 1 - .5) * r <= i && o < 1000;) { s += e; o += 1; }
  return r + ' ' + i + ' ' + o;
});
await page.setContent(FLOW);
const flow = await page.evaluate((reads) => reads.map(([id, p]) =>
  [id, p, getComputedStyle(document.getElementById(id)).getPropertyValue(p)]), FLOW_READS);
await browser.close();
const out = { chrome: PIN, reads, geometry, afterWrites, loop, flow };
mkdirSync(dirname(RECEIPT), { recursive: true });
writeFileSync(RECEIPT, JSON.stringify(out, null, 1) + '\n');
console.log(JSON.stringify(out, null, 1));
