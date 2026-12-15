// How deep a browser parses nested CSS value and selector functions: for each
// depth, whether the nested form is accepted (CSS.supports, and the computed
// value after setting it on an element) and what it computes to. Forms:
// color-mix() inside color-mix(), calc() inside calc(), a var() fallback
// chain, :is() inside :is() and :not() inside :not().
//
// usage:
//   node tools/parity_oracle/css_nesting_depth_log.mjs
//   PARITY_CHROME_PATH=<pinned Chrome for Testing> selects the oracle binary.

const DEPTHS = [1, 2, 4, 8, 16, 32, 64, 100, 128, 200, 256, 500, 1000, 2000];

const PAGE = `<!doctype html><html><body><div id="t"></div><script>
var D = ${JSON.stringify(DEPTHS)};
function nest(open, inner, close, n) { var s = inner; for (var i = 0; i < n; i++) s = open + s + close; return s; }
var out = [];
var t = document.getElementById('t');
function computed(prop, value) { t.style.cssText = ''; t.style.setProperty(prop, value); return getComputedStyle(t).getPropertyValue(prop); }
D.forEach(function (n) {
  var mix = nest('color-mix(in srgb, ', 'red', ' 50%, blue)', n);
  var calc = nest('calc(', '1px', ' + 1px)', n);
  var fallback = nest('var(--undefined-' + n + ', ', 'green', ')', n);
  var is = nest(':is(', 'div', ')', n);
  var not = nest(':not(', 'span', ')', n);
  var sel = function (s) { try { return document.querySelector(s) ? 'match' : 'nomatch'; } catch (e) { return 'throw:' + e.name; } };
  out.push(n + ' mix supports=' + CSS.supports('color', mix) + ' computed=' + computed('color', mix));
  out.push(n + ' calc supports=' + CSS.supports('width', calc) + ' computed=' + computed('width', calc));
  out.push(n + ' var computed=' + computed('color', fallback));
  out.push(n + ' is query=' + sel(is) + ' supports=' + CSS.supports('selector(' + is + ')'));
  out.push(n + ' not query=' + sel(not) + ' supports=' + CSS.supports('selector(' + not + ')'));
});
window.__report = out.join('\\n');
</script></body></html>`;

const { chromium } = await import('playwright');
const browser = await chromium.launch({ headless: true, executablePath: process.env.PARITY_CHROME_PATH || undefined });
console.log('chrome ' + browser.version());
const page = await browser.newPage();
await page.setContent(PAGE);
await page.waitForFunction(() => window.__report !== undefined, null, { timeout: 60000 });
console.log(await page.evaluate(() => window.__report));
await browser.close();
