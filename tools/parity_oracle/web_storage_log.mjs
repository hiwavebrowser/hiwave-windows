// What the pinned Chrome does with localStorage and sessionStorage across
// navigation, reload, tabs and origins, and which `storage` events it fires
// (WEB-STORAGE-ORIGIN). Two origins on one local server: 127.0.0.1 and
// localhost. Writes docs/diagnostics/2026-12-10/web_storage/web_storage_cft148.json.
// usage: PARITY_CHROME_PATH=... node tools/parity_oracle/web_storage_log.mjs
import { chromium } from 'playwright';
import { createServer } from 'http';
import { mkdirSync, writeFileSync } from 'fs';
import { dirname, join } from 'path';
import { fileURLToPath } from 'url';
import { getDeterministicLaunchOptions, getPinnedExecutablePath } from './deterministic.mjs';

const PIN = '148.0.7778.216';
const RECEIPT = join(dirname(fileURLToPath(import.meta.url)),
  '../../docs/diagnostics/2026-12-10/web_storage/web_storage_cft148.json');

// Every page records the storage events it receives in window.__events.
const PAGE = (name) => `<!doctype html><title>${name}</title><body>${name}<script>
window.__events = [];
addEventListener('storage', (e) => __events.push([e.key, e.oldValue, e.newValue,
  new URL(e.url).pathname, e.storageArea === localStorage ? 'local'
  : e.storageArea === sessionStorage ? 'session' : String(e.storageArea)]));
</script>`;
const server = createServer((req, res) => {
  res.writeHead(200, { 'content-type': 'text/html' });
  res.end(PAGE(req.url));
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const port = server.address().port;
const A = `http://127.0.0.1:${port}`;
const B = `http://localhost:${port}`;

const browser = await chromium.launch({
  ...getDeterministicLaunchOptions(),
  executablePath: getPinnedExecutablePath({ required: true }),
});
if (browser.version() !== PIN) {
  throw new Error(`expected Chrome for Testing ${PIN}, got ${browser.version()}`);
}
console.log('chrome ' + browser.version());
const context = await browser.newContext();
const results = [];
const read = (page) => page.evaluate(() =>
  [localStorage.getItem('k'), sessionStorage.getItem('s'), localStorage.length, sessionStorage.length].join('|'));
const note = (label, value) => { console.log(`${label}: ${value}`); results.push({ label, value }); };
const settle = (page) => page.evaluate(() => new Promise((r) => setTimeout(r, 100)));

const t1 = await context.newPage();
await t1.goto(`${A}/one`);
await t1.evaluate(() => { localStorage.setItem('k', 'v1'); sessionStorage.setItem('s', 's1'); });
note('tab1 /one after set', await read(t1));
// Same-origin navigation by script (a link click navigates the same way).
await Promise.all([t1.waitForURL(`${A}/two`), t1.evaluate(() => { location.href = '/two'; })]);
note('tab1 /two after same-origin navigation', await read(t1));
await t1.reload();
note('tab1 /two after reload', await read(t1));
await t1.goBack();
note('tab1 /one after back', await read(t1));

// A second tab the user opens (not opened by script): same localStorage, its own sessionStorage.
const t2 = await context.newPage();
await t2.goto(`${A}/three`);
note('tab2 /three (new tab, same origin)', await read(t2));

// A tab opened by script (window.open) starts with a copy of the opener's sessionStorage.
const [t3] = await Promise.all([context.waitForEvent('page'), t1.evaluate(() => { window.open('/four'); })]);
await t3.waitForLoadState();
note('tab3 /four (window.open from tab1)', await read(t3));
await t3.evaluate(() => sessionStorage.setItem('s', 's3'));
note('tab1 after tab3 writes its sessionStorage', await read(t1));
note('tab3 after its own write', await read(t3));

// Another origin sees none of it.
const t4 = await context.newPage();
await t4.goto(`${B}/five`);
note('tab4 other origin', await read(t4));

// storage events: tab1 writes; who hears it?
for (const p of [t1, t2, t3, t4]) await p.evaluate(() => { __events.length = 0; });
await t1.evaluate(() => { localStorage.setItem('k', 'v2'); localStorage.setItem('n', 'x'); localStorage.removeItem('n'); });
await t1.evaluate(() => { sessionStorage.setItem('s', 's1b'); });
await settle(t1); await settle(t2); await settle(t3);
for (const [name, p] of [['tab1 (writer)', t1], ['tab2', t2], ['tab3', t3], ['tab4 other origin', t4]]) {
  note(`events at ${name} after tab1's writes`, JSON.stringify(await p.evaluate(() => __events)));
}
for (const p of [t1, t2, t3, t4]) await p.evaluate(() => { __events.length = 0; });
await t2.evaluate(() => localStorage.clear());
await settle(t1);
note('events at tab1 after tab2 clear()', JSON.stringify(await t1.evaluate(() => __events)));
// Setting the same value again fires nothing.
for (const p of [t1, t2]) await p.evaluate(() => { __events.length = 0; });
await t1.evaluate(() => { localStorage.setItem('same', '1'); });
await settle(t2);
await t2.evaluate(() => { __events.length = 0; });
await t1.evaluate(() => { localStorage.setItem('same', '1'); });
await settle(t2);
note('events at tab2 after an unchanged setItem', JSON.stringify(await t2.evaluate(() => __events)));

// Key order, named properties, and what throws.
const t5 = await context.newPage();
await t5.goto(`${A}/six`);
note('key order and named properties', await t5.evaluate(() => {
  localStorage.clear();
  localStorage.setItem('b', '1'); localStorage.setItem('a', '2'); localStorage.setItem('c', '3');
  localStorage.foo = 4;
  const keys = []; for (let i = 0; i < localStorage.length; i++) keys.push(localStorage.key(i));
  const own = Object.keys(localStorage);
  const r = [keys.join(','), own.join(','), localStorage.foo,
    'a' in localStorage, 'zz' in localStorage, localStorage.zz, delete localStorage.a, localStorage.getItem('a'),
    String(localStorage.key(99)), JSON.stringify(localStorage), Object.prototype.toString.call(localStorage),
    localStorage.setItem.length, typeof Storage, localStorage instanceof Storage];
  // A key named like a method: stored, and then what does the property read?
  localStorage['getItem'] = 'x';
  r.push(typeof localStorage.getItem, String(Storage.prototype.getItem.call(localStorage, 'getItem')),
    Object.getOwnPropertyNames(localStorage).join(','));
  delete localStorage.getItem;
  r.push(typeof localStorage.getItem);
  localStorage.clear();
  return r.join(' | ');
}));
note('setItem coerces', await t5.evaluate(() => {
  localStorage.setItem(1, null); localStorage.setItem('u', undefined); localStorage.setItem('o', {});
  const r = [localStorage.getItem('1'), localStorage.getItem('u'), localStorage.getItem('o'), localStorage.getItem(1)].join(',');
  localStorage.clear(); return r;
}));
note('quota', await t5.evaluate(() => {
  const big = 'x'.repeat(1024 * 1024);
  let stored = 0, err = '';
  try { for (; stored < 20; stored++) localStorage.setItem('q' + stored, big); } catch (e) { err = e.name + '/' + (e instanceof DOMException) + '/' + e.code; }
  localStorage.clear();
  return stored + ' MiB-chars stored, then ' + err;
}));

await browser.close();
server.close();
mkdirSync(dirname(RECEIPT), { recursive: true });
writeFileSync(RECEIPT, JSON.stringify({ chrome: PIN, results }, null, 2) + '\n');
