#!/usr/bin/env node
/**
 * canvas_ispointinpath_log.mjs - Chrome's answers for isPointInPath and
 * isPointInStroke on the 2D context (CANVAS-ISPOINTINPATH, the AWS WAF
 * challenge amazon, booking and binance run), for
 * web_canvas_tests.rs `is_point_in_path_*`.
 *
 *   PARITY_CHROME_PATH=<pinned Chrome for Testing> node canvas_ispointinpath_log.mjs > canvas_ispointinpath_chrome.json
 */
import { chromium } from 'playwright';
import { getDeterministicLaunchOptions } from './deterministic.mjs';

const browser = await chromium.launch({ ...getDeterministicLaunchOptions(), headless: true });
const page = await browser.newPage();
await page.setContent('<!doctype html><body><canvas id=c width=100 height=100></canvas></body>');
const out = await page.evaluate(() => {
  const x = document.getElementById('c').getContext('2d');
  const r = {};
  const t = (n, v) => { r[n] = v; };
  const msg = (f) => { try { return String(f()); } catch (e) { return e.name + ': ' + e.message; } };
  x.beginPath(); x.rect(10, 10, 50, 50);
  t('rect_in', x.isPointInPath(30, 30)); t('rect_out', x.isPointInPath(70, 30));
  t('rect_left_edge', x.isPointInPath(10, 30)); t('rect_corner', x.isPointInPath(10, 10));
  t('rect_right_edge', x.isPointInPath(60, 30));
  x.beginPath(); x.rect(0, 0, 80, 80); x.rect(20, 20, 40, 40);
  t('nested_nonzero', x.isPointInPath(40, 40)); t('nested_evenodd', x.isPointInPath(40, 40, 'evenodd'));
  t('nested_nonzero_str', x.isPointInPath(40, 40, 'nonzero'));
  // Opposite windings cancel under nonzero.
  x.beginPath(); x.rect(0, 0, 80, 80); x.moveTo(20, 20); x.lineTo(20, 60); x.lineTo(60, 60); x.lineTo(60, 20); x.closePath();
  t('opposite_nonzero', x.isPointInPath(40, 40)); t('opposite_evenodd', x.isPointInPath(40, 40, 'evenodd'));
  x.beginPath(); x.scale(2, 2); x.rect(10, 10, 10, 10);
  t('scaled_in', x.isPointInPath(30, 30)); t('scaled_unscaled_pt', x.isPointInPath(15, 15));
  x.setTransform(1, 0, 0, 1, 0, 0);
  x.beginPath(); x.rect(0, 0, 10, 10); x.translate(50, 0);
  t('late_translate_orig', x.isPointInPath(5, 5)); t('late_translate_moved', x.isPointInPath(55, 5));
  x.setTransform(1, 0, 0, 1, 0, 0);
  x.beginPath(); x.moveTo(0, 0); x.lineTo(40, 0); x.lineTo(0, 40);
  t('open_triangle_in', x.isPointInPath(10, 10)); t('open_triangle_out', x.isPointInPath(35, 35));
  x.beginPath(); x.rect(0, 0, 50, 50);
  t('nan', x.isPointInPath(NaN, 5)); t('infinity', x.isPointInPath(Infinity, 5)); t('strings', x.isPointInPath('5', '5'));
  t('bad_rule', msg(() => x.isPointInPath(5, 5, 'bogus'))); t('one_arg', msg(() => x.isPointInPath(5)));
  t('no_args', msg(() => x.isPointInPath()));
  x.beginPath(); x.arc(50, 50, 20, 0, Math.PI * 2);
  t('arc_in', x.isPointInPath(50, 50)); t('arc_out', x.isPointInPath(75, 50));
  x.beginPath(); t('empty_path', x.isPointInPath(5, 5));
  x.beginPath(); x.moveTo(10, 50); x.lineTo(90, 50); x.lineWidth = 10;
  t('stroke_in', x.isPointInStroke(50, 53)); t('stroke_out', x.isPointInStroke(50, 57));
  t('stroke_edge', x.isPointInStroke(50, 55)); t('stroke_butt_end_in', x.isPointInStroke(11, 50));
  t('stroke_butt_beyond_end', x.isPointInStroke(8, 50));
  x.lineWidth = 1; x.beginPath(); x.moveTo(10, 10); x.lineTo(60, 10); x.lineTo(60, 60);
  t('stroke_open_no_close', x.isPointInStroke(35, 35));
  x.beginPath(); x.moveTo(10, 10); x.lineTo(60, 10); x.lineTo(60, 60); x.closePath();
  t('stroke_closed', x.isPointInStroke(35, 35)); t('stroke_interior', x.isPointInStroke(40, 20));
  x.lineWidth = 10; x.lineCap = 'square'; x.beginPath(); x.moveTo(10, 80); x.lineTo(90, 80);
  t('stroke_square_cap', x.isPointInStroke(7, 80));
  x.lineCap = 'round'; t('stroke_round_cap_corner', x.isPointInStroke(6, 84)); t('stroke_round_cap_mid', x.isPointInStroke(6, 80));
  x.lineCap = 'butt';
  t('stroke_nan', x.isPointInStroke(NaN, 80)); t('stroke_few', msg(() => x.isPointInStroke(5)));
  t('Path2D', typeof Path2D);
  t('lengths', [x.isPointInPath.length, x.isPointInStroke.length].join());
  t('version', navigator.userAgent.match(/Chrome\/[\d.]+/)[0]);
  return r;
});
console.log(JSON.stringify(out, null, 1));
await browser.close();
