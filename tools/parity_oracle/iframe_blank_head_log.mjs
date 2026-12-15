// IFRAME-BLANK-DOC-HEAD receipt: a new iframe's about:blank document has a <head> (Cloudflare's
// bot snippet appends a script to getElementsByTagName('head')[0] of it), in the pinned Chrome.
// Run: PARITY_CHROME_PATH=<CfT 148> node tools/parity_oracle/iframe_blank_head_log.mjs
import { chromium } from 'playwright';
import { getDeterministicLaunchOptions } from './deterministic.mjs';
const browser = await chromium.launch(getDeterministicLaunchOptions({ requirePinned: true }));
try {
  const p = await browser.newPage();
  await p.setContent('<!doctype html><body></body>');
  const r = await p.evaluate(() => {
    const out = {};
    const a = document.createElement('iframe');
    a.height = 1; a.width = 1; a.style.position = 'absolute'; a.style.top = 0; a.style.left = 0; a.style.border = 'none'; a.style.visibility = 'hidden';
    document.body.appendChild(a);
    const d = a.contentDocument || a.contentWindow.document;
    out.heads = d.getElementsByTagName('head').length;
    out.head_is_first = d.getElementsByTagName('head')[0] === d.head;
    out.head_tag = d.head && d.head.tagName;
    out.html_children = [...d.documentElement.children].map((c) => c.tagName).join(',');
    const s = d.createElement('script');
    s.textContent = 'window.__ran = 1';
    d.getElementsByTagName('head')[0].appendChild(s);
    out.script_ran = a.contentWindow.__ran === 1;
    out.script_parent = s.parentNode.tagName;
    out.head_children = d.head.children.length;
    out.title = d.title;
    // srcdoc-less frame inserted via innerHTML
    const holder = document.createElement('div');
    holder.innerHTML = '<iframe id=q></iframe>';
    document.body.appendChild(holder);
    const q = document.getElementById('q').contentDocument;
    out.inner_heads = q.getElementsByTagName('head').length;
    out.inner_head = !!q.head;
    return out;
  });
  console.log(JSON.stringify(r, null, 1));
} finally { await browser.close(); }
