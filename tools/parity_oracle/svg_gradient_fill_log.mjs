// SVG-GRADIENT-SHADED: Chrome for Testing 148's pixels for gradient-filled SVG shapes, for
// crates/rustkit-engine/src/svg_gradient_fill_tests.rs (which builds the same pages from the same markup).
// Each case is a 400x300 page, body margin 0, one inline 400x300 <svg> at (0, 0) on a white page.
// Only pixels well inside the shape are kept: each case is shot a second time with the shape filled
// solid black, and a pixel is a sample when it and every pixel within 2 px of it is black there (so
// the shape's antialiased edge, which is not what this pins, is out of it). Samples are every 3rd
// such pixel along x and y (every one for steep_small), as [x, y, r, g, b].
//   PARITY_CHROME_PATH=<Chrome for Testing 148> node svg_gradient_fill_log.mjs
// Output: svg_gradient_fill_cases.json beside this script. Fails unless PARITY_CHROME_PATH is set.
import { chromium } from 'playwright';
import { PNG } from 'pngjs';
import { writeFileSync } from 'fs';
import { getPinnedExecutablePath } from './deterministic.mjs';

const W = 400, H = 300;
// MotionMark Suits' heart (tests/core/suits.html, clipPath #shape-1), in the unit square.
const HEART = 'M0.5,0.214 C0.466,0.164 0.369,0.09 0.267,0.092 C0.137,0.093 -0,0.186 -0,0.345 ' +
  'C-0,0.659 0.395,0.655 0.5,0.938 C0.605,0.655 1,0.659 1,0.345 C1,0.186 0.863,0.093 0.733,0.092 ' +
  'C0.631,0.09 0.534,0.164 0.5,0.214 z';
// [name, <defs> content, the shape (its fill is FILL)]. FILL is replaced with the gradient's url
// for the case and with black for the mask.
export const CASES = [
  // Suits' particle: a path scaled from the unit square, a 2-stop bounding-box gradient turned by
  // its gradientTransform (suits.js sets rotate(k, 0, 0)).
  ['suits_heart', '<linearGradient id="g" gradientTransform="rotate(37)"><stop offset="0%" stop-color="hsl(200, 70%, 45%)"/><stop offset="100%" stop-color="hsl(280, 70%, 65%)"/></linearGradient>',
    `<path d="${HEART}" transform="translate(200,150) scale(60) translate(-.5,-.5)" fill="FILL"/>`],
  // Suits' other particle: a rect clipped by a bounding-box clip path.
  ['suits_clip_rect', '<clipPath id="s" clipPathUnits="objectBoundingBox"><path d="' + HEART + '"/></clipPath>' +
    '<linearGradient id="g" gradientTransform="rotate(120)"><stop offset="0%" stop-color="hsl(20, 70%, 45%)"/><stop offset="100%" stop-color="hsl(90, 70%, 65%)"/></linearGradient>',
    '<rect x="0" y="0" width="70" height="70" clip-path="url(#s)" transform="translate(200,150) translate(-35,-35)" fill="FILL"/>'],
  // Band edges (Atlas): a steep gradient on a small shape, black to white over 12 px.
  ['steep_small', '<linearGradient id="g"><stop offset="0" stop-color="#000"/><stop offset="1" stop-color="#fff"/></linearGradient>',
    '<rect x="190" y="140" width="12" height="20" fill="FILL"/>'],
  // A large shape, where today's cells are wider than a pixel: three stops over 256 px.
  ['wide_three_stops', '<linearGradient id="g"><stop offset="0" stop-color="#000"/><stop offset="0.5" stop-color="#fff"/><stop offset="1" stop-color="#000"/></linearGradient>',
    '<rect x="72" y="100" width="256" height="100" fill="FILL"/>'],
  // Stops inside the box: pad before the first and past the last; offsets not at the ends.
  ['inner_stops_pad', '<linearGradient id="g" x1="0" y1="0" x2="0" y2="1"><stop offset="0.3" stop-color="#e11d48"/><stop offset="0.45" stop-color="#facc15"/><stop offset="0.7" stop-color="#2563eb"/></linearGradient>',
    '<ellipse cx="200" cy="150" rx="120" ry="90" fill="FILL"/>'],
  // userSpaceOnUse, diagonal, on a rotated shape.
  ['user_space_rotated', '<linearGradient id="g" gradientUnits="userSpaceOnUse" x1="120" y1="60" x2="280" y2="240"><stop offset="0" stop-color="#0f766e"/><stop offset="1" stop-color="#f97316"/></linearGradient>',
    '<rect x="130" y="90" width="140" height="120" transform="rotate(20 200 150)" fill="FILL"/>'],
  // A translucent stop over the white page.
  ['translucent_stop', '<linearGradient id="g"><stop offset="0" stop-color="#1d4ed8" stop-opacity="0.2"/><stop offset="1" stop-color="#1d4ed8"/></linearGradient>',
    '<rect x="100" y="100" width="200" height="100" fill="FILL"/>'],
];

export const page = (defs, shape) =>
  `<!DOCTYPE html><html><head><style>html,body{margin:0;background:#fff}svg{display:block}</style></head>` +
  `<body><svg width="${W}" height="${H}"><defs>${defs}</defs>${shape}</svg></body></html>`;

const browser = await chromium.launch({ executablePath: getPinnedExecutablePath({ required: true }), headless: true });
const ctx = await browser.newContext({ viewport: { width: W, height: H }, deviceScaleFactor: 1 });
const p = await ctx.newPage();
const shot = async (html) => { await p.setContent(html); return PNG.sync.read(await p.screenshot()); };
const out = { chrome: browser.version(), width: W, height: H, cases: [] };
for (const [name, defs, shape] of CASES) {
  const png = await shot(page(defs, shape.replace('FILL', 'url(#g)')));
  const mask = await shot(page(defs, shape.replace('FILL', '#000')));
  const black = (x, y) => { const i = (y * W + x) * 4; return mask.data[i] === 0 && mask.data[i + 1] === 0 && mask.data[i + 2] === 0; };
  const samples = [];
  // Every pixel for the small steep case (band edges are what it pins), every 3rd elsewhere.
  const step = name === 'steep_small' ? 1 : 3;
  for (let y = 2; y < H - 2; y += step) {
    for (let x = 2; x < W - 2; x += step) {
      let ok = true;
      for (let dy = -2; ok && dy <= 2; dy++) for (let dx = -2; ok && dx <= 2; dx++) ok = black(x + dx, y + dy);
      if (!ok) continue;
      const i = (y * W + x) * 4;
      samples.push([x, y, png.data[i], png.data[i + 1], png.data[i + 2]]);
    }
  }
  out.cases.push({ name, defs, shape, samples });
  console.error(name, samples.length, JSON.stringify(samples.slice(0, 4)));
}
await browser.close();
writeFileSync(new URL('./svg_gradient_fill_cases.json', import.meta.url), JSON.stringify(out) + '\n');
