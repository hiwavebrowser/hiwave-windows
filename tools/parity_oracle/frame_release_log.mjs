// Chrome's answers for REALM-LEAK-FIX's two behaviour checks:
// 1. event (crates/rustkit-bindings/src/child_realm_release_tests.rs): an
//    event constructed in a same-origin frame, dispatched in the parent, where
//    a listener calls preventDefault(); then `defaultPrevented` and whether
//    dispatchEvent returned false, read in the parent.
// 2. kept (crates/rustkit-engine/src/frame_release_tests.rs): five frames
//    loaded from /child.html and removed one after another, the page keeping
//    each frame's contentDocument; each kept document's #c text after.
// Usage: PARITY_CHROME_PATH=<Chrome for Testing 148.0.7778.216> node frame_release_log.mjs
import { chromium } from 'playwright';

const WANT = '148.0.7778.216';
if (!process.env.PARITY_CHROME_PATH) {
  console.error('PARITY_CHROME_PATH must name Chrome for Testing ' + WANT);
  process.exit(2);
}
const browser = await chromium.launch({ executablePath: process.env.PARITY_CHROME_PATH });
if (browser.version() !== WANT) {
  console.error('expected Chrome ' + WANT + ', got ' + browser.version());
  await browser.close();
  process.exit(2);
}
console.log('chrome ' + browser.version());
const page = await browser.newPage();
await page.setContent('<html><body><p id=p>parent</p><iframe id=f></iframe></body></html>');
const out = await page.evaluate(() => {
  // A frame made and removed first, as in the test (its realm is gone).
  const gone = document.createElement('iframe');
  document.body.appendChild(gone);
  gone.remove();
  const child = document.getElementById('f').contentWindow;
  const p = document.getElementById('p');
  p.addEventListener('x', (e) => { e.preventDefault(); });
  const ev = new child.Event('x', { cancelable: true });
  const r = p.dispatchEvent(ev);
  return ev.defaultPrevented + ':' + !r;
});
console.log('event ' + out);

const CHILD = '<!doctype html><body><div id=c>child</div></body>';
const LOOP = `<!doctype html><body><script>
var n = 0, kept = [];
function one() {
  if (n === 5) { window.finished = true; return; }
  n++;
  var f = document.createElement('iframe');
  f.onload = function () { kept.push(f.contentDocument); f.remove(); f = null; setTimeout(one, 0); };
  f.src = '/child.html';
  document.body.appendChild(f);
}
one();
</script></body>`;
const page2 = await browser.newPage();
await page2.route('http://oracle.test/**', (route) => {
  const body = route.request().url().endsWith('/child.html') ? CHILD : LOOP;
  route.fulfill({ status: 200, contentType: 'text/html', body });
});
await page2.goto('http://oracle.test/');
await page2.waitForFunction(() => window.finished === true);
const kept = await page2.evaluate(() => kept.map((d) => d.getElementById('c').textContent).join());
console.log('kept ' + kept);
await browser.close();
