// NAMEDNODEMAP-NAMED-GETTER receipt: el.attributes[name] (named property getter) in the pinned Chrome.
// Run: PARITY_CHROME_PATH=<CfT 148> node tools/parity_oracle/namednodemap_named_log.mjs
import { chromium } from 'playwright';
import { getDeterministicLaunchOptions } from './deterministic.mjs';
const browser = await chromium.launch(getDeterministicLaunchOptions({ requirePinned: true }));
try {
  const p = await browser.newPage();
  await p.setContent('<!doctype html><body></body>');
  const r = await p.evaluate(() => {
    const out = {};
    const d = document.createElement('div');
    d.setAttribute('id', 'x'); d.setAttribute('data-k', 'v'); d.setAttribute('class', 'c');
    const a = d.attributes;
    out.missing = String(a['onfocusin']);
    out.present_name = a['id'] && a['id'].name; out.present_value = a['id'] && a['id'].value;
    out.same_as_getNamedItem = a['id'] === a.getNamedItem('id');
    out.data = a['data-k'] && a['data-k'].value;
    out.upper_missing = String(a['ID']);
    out.in_present = 'id' in a; out.in_missing = 'onfocusin' in a;
    out.hasOwn_present = Object.prototype.hasOwnProperty.call(a, 'id');
    out.hasOwn_missing = Object.prototype.hasOwnProperty.call(a, 'onfocusin');
    out.keys = Object.keys(a).join(',');
    out.names = Object.getOwnPropertyNames(a).join(',');
    out.length = a.length; out.index0 = a[0].name;
    out.proto_wins_length = typeof a['length']; out.proto_wins_item = typeof a['item'];
    d.setAttribute('late', '1'); out.late = a['late'] && a['late'].value;
    d.removeAttribute('late'); out.removed = String(a['late']);
    out.jq = (function () { var c = 'onfocusin'; return a[c] ? a[c].expando : 'none'; })();
    const h = document.createElement('div'); h.innerHTML = '<p ID="Up">';
    const pa = h.firstChild.attributes; out.html_upper = pa['id'] && pa['id'].value; out.html_upper_Up = String(pa['ID']);
    return out;
  });
  console.log(JSON.stringify(r, null, 1));
} finally { await browser.close(); }
