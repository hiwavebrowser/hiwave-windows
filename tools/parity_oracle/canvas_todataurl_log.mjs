#!/usr/bin/env node
/**
 * canvas_todataurl_log.mjs - Chrome's answers for HTMLCanvasElement.toDataURL
 * (CANVAS-TODATAURL: icloud, me.com and pinterest call it at load), for
 * web_canvas_tests.rs `to_data_url_*`.
 *
 *   PARITY_CHROME_PATH=<pinned Chrome for Testing> node canvas_todataurl_log.mjs > canvas_todataurl_chrome.json
 */
import { chromium } from 'playwright';
import { getDeterministicLaunchOptions } from './deterministic.mjs';

const browser = await chromium.launch({ ...getDeterministicLaunchOptions(), headless: true });
const page = await browser.newPage();
await page.setContent('<!doctype html><body><canvas id=c width=4 height=3></canvas></body>');
const out = await page.evaluate(async () => {
  const c = document.getElementById('c');
  const x = c.getContext('2d');
  const r = {};
  const head = (u) => u.slice(0, 30);
  const png = (u) => {
    const b = atob(u.slice(u.indexOf(',') + 1)), n = (i) => (b.charCodeAt(i) << 24 | b.charCodeAt(i + 1) << 16 | b.charCodeAt(i + 2) << 8 | b.charCodeAt(i + 3)) >>> 0;
    return [b.charCodeAt(0), b.slice(1, 4), n(16), n(20), b.charCodeAt(24), b.charCodeAt(25)].join();
  };
  r.blank_head = head(c.toDataURL());
  r.blank_png = png(c.toDataURL());
  x.fillStyle = 'rgb(255, 0, 0)'; x.fillRect(0, 0, 2, 3);
  r.drawn_png = png(c.toDataURL('image/png'));
  r.drawn_roundtrip = await new Promise((res) => {
    const i = new Image();
    i.onload = () => {
      const d = document.createElement('canvas'); d.width = 4; d.height = 3;
      const y = d.getContext('2d'); y.drawImage(i, 0, 0);
      res([Array.from(y.getImageData(0, 0, 1, 1).data), Array.from(y.getImageData(3, 2, 1, 1).data)].join('|'));
    };
    i.src = c.toDataURL();
  });
  r.semi = (() => { x.clearRect(0, 0, 4, 3); x.fillStyle = 'rgba(10, 20, 30, 0.5)'; x.fillRect(0, 0, 1, 1); return Array.from(x.getImageData(0, 0, 1, 1).data).join(); })();
  for (const t of ['image/jpeg', 'image/webp', 'image/gif', 'image/bmp', 'text/plain', 'IMAGE/PNG', 'Image/Jpeg', 'null', '', 'image/png; q=1']) {
    r['type_' + t] = head(c.toDataURL(t));
  }
  r.type_undefined = head(c.toDataURL(undefined));
  r.type_null = head(c.toDataURL(null));
  r.type_object = head(c.toDataURL({ toString() { return 'image/jpeg'; } }));
  r.quality_ignored_png = c.toDataURL('image/png', 0.1) === c.toDataURL('image/png');
  r.quality_jpeg_differs = c.toDataURL('image/jpeg', 0.1).length < c.toDataURL('image/jpeg', 1).length;
  c.width = 0; r.zero_width = c.toDataURL(); c.width = 4; c.height = 0; r.zero_height = c.toDataURL('image/jpeg');
  c.height = 3;
  r.after_resize_png = png(c.toDataURL());
  r.length = c.toDataURL.length;
  r.enumerable_on_proto = Object.prototype.hasOwnProperty.call(HTMLCanvasElement.prototype, 'toDataURL');
  r.toBlob_length = HTMLCanvasElement.prototype.toBlob.length;
  r.bad_receiver = (() => { try { HTMLCanvasElement.prototype.toDataURL.call({}); return 'none'; } catch (e) { return e.name + ': ' + e.message; } })();
  const t = document.createElement('canvas'); t.width = 2; t.height = 2;
  const ty = t.getContext('2d');
  const img = new Image(); img.crossOrigin = null;
  r.no_context_png = png(document.createElement('canvas').toDataURL());
  r.default_size_png = png(document.createElement('canvas').toDataURL());
  r.webgl_ctx_after_2d = document.createElement('canvas').getContext('2d') !== null;
  r.version = navigator.userAgent.match(/Chrome\/[\d.]+/)[0];
  return r;
});
console.log(JSON.stringify(out, null, 1));
await browser.close();
