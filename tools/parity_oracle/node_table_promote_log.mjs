// Chrome's answers for #1561 R1's last two paths (crates/rustkit-bindings/src/node_table_release_tests.rs):
// the CharacterData data / nodeValue accessors on a non-CharacterData receiver, and a declarative
// shadow root taken over by attachShadow (its children cleared) after its host left the document,
// with a full collection (gc(), --js-flags=--expose-gc) where the tests force one.
// Usage: PARITY_CHROME_PATH=<Chrome for Testing 148.0.7778.216> node node_table_promote_log.mjs
import { chromium } from 'playwright';

const WANT = '148.0.7778.216';
if (!process.env.PARITY_CHROME_PATH) {
  console.error('PARITY_CHROME_PATH must name Chrome for Testing ' + WANT);
  process.exit(2);
}
const browser = await chromium.launch({ executablePath: process.env.PARITY_CHROME_PATH, args: ['--js-flags=--expose-gc'] });
if (browser.version() !== WANT) {
  console.error('expected Chrome ' + WANT + ', got ' + browser.version());
  await browser.close();
  process.exit(2);
}
console.log('chrome ' + browser.version());
let page = await browser.newPage();
await page.setContent('<html><body><div id=d><b>x</b></div></body></html>');
console.log('brand ' + await page.evaluate(() => {
  var d = document.getElementById('d'), out = [];
  var desc = Object.getOwnPropertyDescriptor(CharacterData.prototype, 'data');
  try { desc.set.call(d, 'z'); out.push('set-ok'); } catch (e) { out.push(e.name + ':' + e.message); }
  try { desc.get.call(d); out.push('get-ok'); } catch (e) { out.push(e.name + ':' + e.message); }
  out.push(String(Object.getOwnPropertyDescriptor(CharacterData.prototype, 'nodeValue')));
  d.nodeValue = 'z';
  out.push(d.childNodes.length + '/' + d.nodeValue + '/' + d.textContent);
  return out.join('|');
}));
await page.close();
page = await browser.newPage();
await page.setContent('<html><body><div id=h><template shadowrootmode=open><p id=in>in</p></template></div><ul id=l></ul></body></html>');
await page.evaluate(() => { window.h = document.getElementById('h'); window.p = h.shadowRoot.firstChild; p.mark = 'm'; });
await page.evaluate(() => { h.remove(); gc(); gc(); });
await page.evaluate(() => { var r = h.attachShadow({ mode: 'open' }); window.kids = r.childNodes.length; gc(); gc(); });
console.log('dsd ' + await page.evaluate(() => {
  document.getElementById('l').appendChild(p);
  return kids + '|' + p.id + p.textContent + p.mark + '|' + (p.parentNode.id);
}));
await browser.close();
