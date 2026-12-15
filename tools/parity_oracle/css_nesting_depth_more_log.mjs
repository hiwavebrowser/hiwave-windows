// More nesting forms (see css_nesting_depth_log.mjs): channel calc() inside rgb(), media `not`
// chains, @supports conditions in parentheses, nested @media blocks and nesting rules, and
// minmax() inside minmax() in a grid track. Each case in its own page, timed.
//
// usage: node tools/parity_oracle/css_nesting_depth_more_log.mjs
//   PARITY_CHROME_PATH=<pinned Chrome for Testing> selects the oracle binary.
const { chromium } = await import('playwright');
const b = await chromium.launch({ headless: true, executablePath: process.env.PARITY_CHROME_PATH });
console.log('chrome ' + b.version());
const nest = (n, open, inner, close) => open.repeat(n) + inner + close.repeat(n);
async function page(fn, arg) {
  const p = await b.newPage();
  await p.setContent('<div id=t><div id=u></div></div>');
  const t0 = Date.now();
  const r = await p.evaluate(fn, arg);
  await p.close();
  return r + ' (' + (Date.now() - t0) + ' ms)';
}
for (const n of [1, 10, 98, 99, 100, 101, 1000]) {
  console.log('rgb-calc ' + n + ': ' + await page((v) => { const t = document.getElementById('t'); t.style.color = ''; t.style.color = v; return CSS.supports('color', v) + ' ' + getComputedStyle(t).color; },
    'rgb(' + 'calc('.repeat(1) + '('.repeat(n) + '255' + ')'.repeat(n) + ')' + ', 0, 0)'));
}
for (const q of ['not (min-width: 1px)', 'not not (min-width: 1px)', 'not not not (min-width: 1px)', 'not (not (min-width: 1px))', 'not' + ' not'.repeat(99) + ' (min-width: 1px)', 'not'.repeat(1) + ' (not'.repeat(50) + ' (min-width: 1px)' + ')'.repeat(50)]) {
  console.log('media ' + JSON.stringify(q.length > 60 ? q.slice(0, 40) + '...(' + q.length + ')' : q) + ': ' + await page((q) => { const m = matchMedia(q); return m.media.slice(0, 40) + ' matches=' + m.matches; }, q));
}
for (const n of [1, 10, 100, 1000, 10000]) {
  console.log('supports-parens ' + n + ': ' + await page((c) => { try { return String(CSS.supports(c)); } catch (e) { return 'throw:' + e.name; } }, nest(n, '(', 'display: block', ')')));
  console.log('supports-not ' + n + ': ' + await page((c) => { try { return String(CSS.supports(c)); } catch (e) { return 'throw:' + e.name; } }, nest(n, 'not (', 'display: nonsense', ')')));
}
// Nesting rules stop at 1000: Chrome took 1.5 s there and gave no answer within 15 minutes at 5000.
for (const n of [1, 10, 100, 1000, 5000]) {
  console.log('nested-media ' + n + ': ' + await page((css) => { const s = document.createElement('style'); s.textContent = css; document.head.appendChild(s); return getComputedStyle(document.getElementById('t')).color + ' rules=' + s.sheet.cssRules.length; }, nest(n, '@media all { ', '#t { color: green }', ' }')));
  console.log('nested-supports ' + n + ': ' + await page((css) => { const s = document.createElement('style'); s.textContent = css; document.head.appendChild(s); return getComputedStyle(document.getElementById('t')).color; }, nest(n, '@supports (display: block) { ', '#t { color: green }', ' }')));
  if (n <= 1000) console.log('nesting-rule ' + n + ': ' + await page((css) => { const s = document.createElement('style'); s.textContent = css; document.head.appendChild(s); return getComputedStyle(document.getElementById('t')).color; }, '#t { ' + nest(n - 1, '& { ', 'color: green', ' } ') + ' }'));
}
for (const v of ['minmax(1px, 2px)', 'minmax(1px, minmax(1px, 2px))', 'minmax(minmax(1px, 2px), 3px)', 'repeat(2, minmax(1px, 2px))']) {
  console.log('track ' + v + ': ' + await page((v) => CSS.supports('grid-template-columns', v) + '', v));
}
await b.close();
