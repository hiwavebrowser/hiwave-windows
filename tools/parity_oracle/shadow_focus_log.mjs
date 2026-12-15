// Sequential focus navigation through shadow trees (HTML §6.6.3, the flattened
// tabindex-ordered focus navigation scope), measured in the pinned Chrome.
//
// Each case is a page `<button id=a> <div id=h> <button id=z>` whose #h gets a shadow root
// by script (open or closed, with delegatesFocus when the case says), plus extra light or
// shadow content. From a fresh page, Tab is pressed until the focus leaves the page, and
// again Shift+Tab from a fresh page; after each press the receipt records the deepest
// focused element's id (through shadowRoot.activeElement, closed roots through the
// page's own reference) and document.activeElement's id (retargeted to the host).
// Writes docs/diagnostics/2026-12-07/shadow_focus_cft148.json.
//   PARITY_CHROME_PATH=<pinned Chrome for Testing> node tools/parity_oracle/shadow_focus_log.mjs
import { chromium } from 'playwright';
import { writeFileSync, mkdirSync } from 'fs';
import { dirname, join } from 'path';
import { fileURLToPath } from 'url';
import { getDeterministicLaunchOptions, getPinnedExecutablePath } from './deterministic.mjs';

const PIN = '148.0.7778.216';
const ROOT = join(dirname(fileURLToPath(import.meta.url)), '../..');
const RECEIPT = join(ROOT, 'docs/diagnostics/2026-12-07/shadow_focus_cft148.json');

// Built by the page itself (`window.build`); the engine's tests run the same markup.
// [label, light markup inside #h, host attributes, attachShadow init, shadow markup, nested]
export const CASES = [
  ['open', '', '', { mode: 'open' }, '<button id=s1>s1</button><button id=s2>s2</button>'],
  ['closed', '', '', { mode: 'closed' }, '<button id=s1>s1</button><button id=s2>s2</button>'],
  ['host_focusable', '', 'tabindex=0', { mode: 'open' }, '<button id=s1>s1</button><button id=s2>s2</button>'],
  ['host_negative', '', 'tabindex=-1', { mode: 'open' }, '<button id=s1>s1</button><button id=s2>s2</button>'],
  ['scoped_positive', '', '', { mode: 'open' }, '<button id=s1>s1</button><button id=s2 tabindex=1>s2</button>'],
  ['slot', '<button id=l>l</button>', '', { mode: 'open' }, '<button id=s1>s1</button><slot></slot><button id=s2>s2</button>'],
  ['slot_fallback', '', '', { mode: 'open' }, '<slot><button id=f>f</button></slot><button id=s1>s1</button>'],
  ['nested', '', '', { mode: 'open' }, '<button id=s1>s1</button><div id=h2></div><button id=s2>s2</button>'],
  ['delegates', '', 'tabindex=0', { mode: 'open', delegatesFocus: true }, '<button id=s1>s1</button><button id=s2>s2</button>'],
  ['hidden_inside', '', '', { mode: 'open' }, '<button id=s1 style="display:none">s1</button><button id=s2>s2</button>'],
];
// A light element with tabindex=1 after #h (scoped_positive): positive tabindex in the
// document scope comes first, the shadow's tabindex=1 only within its own scope.
export const EXTRA_LIGHT = { scoped_positive: '<button id=p tabindex=1>p</button>' };

export function pageHtml(c) {
  const [label, light, hostAttrs, init, shadow] = c;
  const extra = EXTRA_LIGHT[label] || '';
  return `<!doctype html><body style="margin:0">
<button id=a>a</button><div id=h ${hostAttrs}>${light}</div><button id=z>z</button>${extra}
<script>
window.roots = [];
var h = document.getElementById('h');
var r = h.attachShadow(${JSON.stringify(init)});
r.innerHTML = ${JSON.stringify(shadow)};
roots.push(r);
var h2 = r.getElementById ? r.getElementById('h2') : r.querySelector('#h2');
if (h2) { var r2 = h2.attachShadow({ mode: 'open' }); r2.innerHTML = '<button id=t1>t1</button>'; roots.push(r2); }
window.deep = function () {
  var el = document.activeElement;
  for (;;) {
    var inner = null;
    for (var i = 0; i < roots.length; i++) if (roots[i].host === el && roots[i].activeElement) inner = roots[i].activeElement;
    if (!inner) break;
    el = inner;
  }
  return el ? (el.id || el.localName) : null;
};
</script>`;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const browser = await chromium.launch({
    ...getDeterministicLaunchOptions(),
    headless: true,
    executablePath: getPinnedExecutablePath({ required: true }),
  });
  if (browser.version() !== PIN) throw new Error(`expected ${PIN}, got ${browser.version()}`);
  const cases = {};
  for (const c of CASES) {
    const out = { html: pageHtml(c) };
    for (const [dir, key] of [['forward', 'Tab'], ['backward', 'Shift+Tab']]) {
      const page = await browser.newPage({ viewport: { width: 400, height: 300 } });
      await page.setContent(out.html);
      const seq = [];
      for (let i = 0; i < 12; i++) {
        await page.keyboard.press(key);
        const s = await page.evaluate(() => ({ deep: deep(), doc: document.activeElement ? (document.activeElement.id || document.activeElement.localName) : null }));
        seq.push(`${s.deep}/${s.doc}`);
        if (s.deep === 'body' && i > 0) break;
      }
      out[dir] = seq;
      await page.close();
    }
    cases[c[0]] = out;
  }
  await browser.close();
  mkdirSync(dirname(RECEIPT), { recursive: true });
  writeFileSync(RECEIPT, JSON.stringify({ chrome: PIN, generated_by: 'tools/parity_oracle/shadow_focus_log.mjs', cases }, null, 1) + '\n');
  for (const [k, v] of Object.entries(cases)) console.log(k.padEnd(16), v.forward.join(' '), ' | ', v.backward.join(' '));
}
