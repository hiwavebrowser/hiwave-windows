// Where Chrome goes, or what it fetches, for the NAV-FORMS-2 cases: relative
// URLs under <base href> (location, script src) and implicit submission (a
// trusted Enter in a field). One local server serves each case at
// /case/<n>; every other request is logged and answered with a page whose
// <pre id=landed> holds the path and query (JavaScript for a .js path, so a
// fetched script runs and does nothing).
//
// Each case is {name, html, act, answer, chrome}:
//   act     "load"            the page's own onload script acts
//           "enter:<id>"      focus #<id>, then press Enter (a trusted key)
//           "click:<x>,<y>"   a person's click (trusted mouse) at that viewport point
//   answer  "landed"          the main frame's path and query once it settles,
//                             "stayed" when it did not navigate
//           "requests"        the paths the page fetched, in order, comma-joined
//
//   PARITY_CHROME_PATH=<pinned Chrome for Testing> node nav_forms2_cases.mjs nav_forms2_cases.json [--write]
//
// Without --write a difference from the recorded answer exits 1.
import { createServer } from 'node:http';
import { readFileSync, writeFileSync } from 'node:fs';
import { chromium } from 'playwright';
import { getDeterministicLaunchOptions } from './deterministic.mjs';

const path = process.argv[2];
const write = process.argv.includes('--write');
const doc = JSON.parse(readFileSync(path, 'utf8'));

const pages = new Map();
let log = [];
const server = createServer((req, res) => {
  const u = new URL(req.url, 'http://x');
  const m = /^\/case\/(\d+)$/.exec(u.pathname);
  if (m && !u.search && pages.has(m[1])) {
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' });
    res.end(pages.get(m[1]));
    return;
  }
  if (u.pathname === '/favicon.ico') { res.writeHead(404); res.end(); return; }
  log.push(u.pathname + u.search);
  if (u.pathname.endsWith('.js')) {
    res.writeHead(200, { 'content-type': 'text/javascript', 'cache-control': 'no-store' });
    res.end('/* fetched */');
    return;
  }
  const body = (req.method === 'POST' ? 'POST ' : '') + u.pathname + u.search;
  res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' });
  res.end('<!doctype html><pre id=landed>' + body.replace(/&/g, '&amp;').replace(/</g, '&lt;') + '</pre>');
});
await new Promise(r => server.listen(0, '127.0.0.1', r));
const port = server.address().port;

const browser = await chromium.launch({ ...getDeterministicLaunchOptions({ requirePinned: true }), headless: true });
let bad = 0;
for (const [i, c] of doc.cases.entries()) {
  pages.set(String(i), c.html);
  log = [];
  const page = await browser.newPage();
  await page.goto(`http://127.0.0.1:${port}/case/${i}`, { waitUntil: 'load' });
  if (c.act.startsWith('enter:')) {
    await page.focus('#' + c.act.slice('enter:'.length));
    await page.keyboard.press('Enter');
  } else if (c.act.startsWith('click:')) {
    const [x, y] = c.act.slice('click:'.length).split(',').map(Number);
    await page.mouse.click(x, y);
  }
  await page.waitForTimeout(800);
  await page.waitForLoadState('load').catch(() => {});
  let got;
  if (c.answer === 'requests') {
    got = log.join(',') || 'none';
  } else {
    const landed = await page.$eval('#landed', e => e.textContent).catch(() => null);
    got = landed === null ? 'stayed' : landed;
  }
  await page.close();
  if (write) c.chrome = got;
  else if (got !== c.chrome) { bad++; console.log(`DIFF ${c.name}: ${JSON.stringify(got)} != ${JSON.stringify(c.chrome)}`); }
  console.log(c.name.slice(0, 64).padEnd(64), got);
}
if (write) {
  doc.chrome_version = 'Chrome for Testing ' + browser.version();
  writeFileSync(path, JSON.stringify(doc, null, 1) + '\n');
}
await browser.close();
server.close();
process.exit(bad ? 1 : 0);
