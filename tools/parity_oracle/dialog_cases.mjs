// What Chrome does for alert / confirm / prompt (DIALOGS-ALERT-CONFIRM-PROMPT):
// return values, script blocking, dialogs from iframes, suppression during unload.
// Playwright answers each dialog as the case's `answers` say, in order:
//   "accept", "dismiss", "accept:<text>" (prompt), optionally "...@<ms>" to wait
//   that long first (the page's script is blocked meanwhile).
// The page records what it saw in window.__log (an array); a case that navigates
// records into localStorage, and /landed prints it.
// Answer: "dialogs=<type:message[=prompt default]|...> log=<entries joined by ,>".
// Playwright's accept() with no text submits "" for a prompt, not its default: the
// default a person would get on OK is the "=<default>" the dialog carries.
// Two origins: http://127.0.0.1:<port> (the page) and http://localhost:<port>
// (a cross-origin frame).
//
//   PARITY_CHROME_PATH=<pinned Chrome for Testing> node dialog_cases.mjs dialog_cases.json [--write]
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
  let body = pages.get(u.pathname);
  if (u.pathname === '/landed') {
    body = '<!doctype html><script>window.__log = JSON.parse(localStorage.getItem("log") || "[]"); localStorage.clear();</script>';
  }
  if (body === undefined) { res.writeHead(404); res.end(); return; }
  res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' });
  res.end(body);
});
await new Promise(r => server.listen(0, '127.0.0.1', r));
const port = server.address().port;
const browser = await chromium.launch({ ...getDeterministicLaunchOptions({ requirePinned: true }), headless: true });
let bad = 0;
for (const [i, c] of doc.cases.entries()) {
  const sub = s => s.replaceAll('{XO}', `http://localhost:${port}`);
  pages.set(`/case/${i}`, sub(c.html));
  for (const [p, h] of Object.entries(c.frames || {})) pages.set(p, sub(h));
  const page = await browser.newPage();
  const seen = [];
  const answers = [...(c.answers || [])];
  page.on('dialog', async d => {
    seen.push(`${d.type()}:${d.message()}` + (d.type() === 'prompt' ? `=${d.defaultValue()}` : ''));
    let a = answers.shift() || 'dismiss';
    const at = a.indexOf('@');
    if (at >= 0) { await new Promise(r => setTimeout(r, Number(a.slice(at + 1)))); a = a.slice(0, at); }
    if (a === 'dismiss') await d.dismiss();
    else if (a.startsWith('accept:')) await d.accept(a.slice('accept:'.length));
    else await d.accept();
  });
  await page.goto(`http://127.0.0.1:${port}/case/${i}`, { waitUntil: 'load' });
  if (c.act && c.act.startsWith('click:')) await page.click('#' + c.act.slice('click:'.length));
  await page.waitForTimeout(c.wait || 800);
  const log = await page.evaluate(() => (window.__log || []).join(',')).catch(e => 'gone');
  await page.close();
  const got = `dialogs=${seen.join('|') || 'none'} log=${log}`;
  if (write) c.chrome = got;
  else if (got !== c.chrome) { bad++; console.log(`DIFF ${c.name}: ${got} != ${c.chrome}`); }
  console.log(c.name.slice(0, 60).padEnd(60), got);
}
if (write) {
  doc.chrome_version = 'Chrome for Testing ' + browser.version();
  writeFileSync(path, JSON.stringify(doc, null, 1) + '\n');
}
await browser.close();
server.close();
process.exit(bad ? 1 : 0);
