// What Chrome opens for window.open, <a target=_blank> and <form target=_blank>
// (WINDOW-OPEN), with its popup blocker on (Playwright turns it off by default)
// and real clicks. One local server serves each case at /case/<n>; any other
// request is answered with a page whose <pre id=landed> holds the path and query.
//
// Each case is {name, html, act, chrome}:
//   act  "load"          only the page's own script acts
//        "click:<id>"    a person's click on #<id>
// The answer is one line:
//   tabs=<new pages, comma-joined: path and query, "+POST:<body>" when the tab was sent a POST,
//         "+opener" when window.opener is set, or none>
//   ret=<window.__ret in the case page: what its script recorded, or gone when the page left>
//   page=<the case page's #landed text once it navigated, or stayed>
//
//   PARITY_CHROME_PATH=<pinned Chrome for Testing> node window_open_cases.mjs window_open_cases.json [--write]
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
const server = createServer((req, res) => {
  const u = new URL(req.url, 'http://x');
  const m = /^\/case\/(\d+)$/.exec(u.pathname);
  if (m && !u.search && pages.has(m[1])) {
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' });
    res.end(pages.get(m[1]));
    return;
  }
  if (u.pathname === '/favicon.ico') { res.writeHead(404); res.end(); return; }
  // A POST lands as `POST <path> <body>`: the body is what a POST target=_blank tab must carry.
  let sent = '';
  req.on('data', d => { sent += d; });
  req.on('end', () => {
    const body = (req.method === 'POST' ? 'POST ' : '') + u.pathname + u.search + (req.method === 'POST' ? ' ' + sent : '');
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' });
    res.end('<!doctype html><pre id=landed>' + body.replace(/&/g, '&amp;').replace(/</g, '&lt;') + '</pre>');
  });
});
await new Promise(r => server.listen(0, '127.0.0.1', r));
const port = server.address().port;

const options = getDeterministicLaunchOptions({ requirePinned: true });
const browser = await chromium.launch({ ...options, headless: true, ignoreDefaultArgs: ['--disable-popup-blocking'] });
let bad = 0;
for (const [i, c] of doc.cases.entries()) {
  pages.set(String(i), c.html);
  const context = await browser.newContext();
  const opened = [];
  context.on('page', p => opened.push(p));
  const page = await context.newPage();
  await page.goto(`http://127.0.0.1:${port}/case/${i}`, { waitUntil: 'load' });
  if (c.act.startsWith('click:')) await page.click('#' + c.act.slice('click:'.length));
  await page.waitForTimeout(1500);
  const tabs = [];
  for (const p of opened) {
    if (p === page) continue;
    await p.waitForLoadState('load').catch(() => {});
    const u = new URL(p.url());
    const where = u.protocol === 'about:' ? p.url() : u.pathname + u.search;
    const opener = await p.evaluate(() => window.opener !== null).catch(() => false);
    // A tab that was sent a POST: `+POST:<body>` (the body as the server read it).
    const landed = await p.$eval('#landed', e => e.textContent).catch(() => '');
    const post = landed.startsWith('POST ') ? '+POST:' + landed.split(' ').slice(2).join(' ') : '';
    tabs.push(where + post + (opener ? '+opener' : ''));
  }
  const landed = await page.$eval('#landed', e => e.textContent).catch(() => null);
  const ret = landed !== null ? 'gone' : await page.evaluate(() => String(window.__ret)).catch(() => 'gone');
  const got = `tabs=${tabs.join(',') || 'none'} ret=${ret} page=${landed === null ? 'stayed' : landed}`;
  await context.close();
  if (write) c.chrome = got;
  else if (got !== c.chrome) { bad++; console.log(`DIFF ${c.name}: ${JSON.stringify(got)} != ${JSON.stringify(c.chrome)}`); }
  console.log(c.name.slice(0, 60).padEnd(60), got);
}
if (write) {
  doc.chrome_version = 'Chrome for Testing ' + browser.version();
  writeFileSync(path, JSON.stringify(doc, null, 1) + '\n');
}
await browser.close();
server.close();
process.exit(bad ? 1 : 0);
