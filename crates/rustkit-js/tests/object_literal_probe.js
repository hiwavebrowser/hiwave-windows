// The object-literal probe (OBJ-LITERAL): run by crates/rustkit-js/tests/object_literal.rs and,
// for its expected text, by tools/parity_oracle/object_literal_log.mjs in Chrome for Testing.
(function () {
  var out = [];
  function d(o, k) { var p = Object.getOwnPropertyDescriptor(o, k); return [p.writable, p.enumerable, p.configurable].join(''); }
  var x = 7, y = 'y';
  var a = { a: 1, b: 2 };
  out.push(JSON.stringify(a), d(a, 'a') + d(a, 'b'));
  var dup = { a: 1, b: 2, a: 3 };
  out.push(Object.keys(dup).join(','), JSON.stringify(dup));
  var sh = { x, y, z: x + 1 };
  out.push(JSON.stringify(sh));
  var num = { 1: 'one', a: 'A', 0: 'zero' };
  out.push(Object.keys(num).join(','));
  var pr = { __proto__: null, a: 1 };
  out.push(String(Object.getPrototypeOf(pr)), Object.keys(pr).join(','));
  var acc = { a: 1, get b() { return 2; } };
  out.push(acc.b, typeof Object.getOwnPropertyDescriptor(acc, 'b').get);
  var order = [];
  var ev = { p: order.push('p'), q: order.push('q'), p: order.push('p2') };
  out.push(order.join(','), JSON.stringify(ev));
  try { ({ a: 1, b: (function () { throw new Error('mid'); })() }); } catch (e) { out.push(e.message); }
  function* g() { var o = { a: yield 1, b: 2 }; return o; }
  var it = g(); it.next(); out.push(JSON.stringify(it.next('A').value));
  function mk(i) { return { k: i, v: i * 2 }; }
  var s = 0; for (var i = 0; i < 1000; i++) { var o = mk(i); s += o.k + o.v; } out.push(s);
  var m = mk(1); m.extra = 1; delete m.k; out.push(Object.keys(m).join(','));
  var proto = Object.getPrototypeOf(mk(2)) === Object.prototype; out.push(proto);
  var fn = { f: function () {}, g: () => 1 }; out.push(fn.f.name + ',' + fn.g.name);
  var sym = Symbol('s'); var withSym = { a: 1, [sym]: 2 }; out.push(Object.getOwnPropertySymbols(withSym).length);
  var sp = { ...{ a: 1 }, b: 2 }; out.push(JSON.stringify(sp));
  var nested = { a: { b: { c: 1 } } }; out.push(JSON.stringify(nested));
  out.push(Object.isExtensible(mk(3)), Object.isFrozen(Object.freeze(mk(4))));
  var __proto__ = 5; var shp = { __proto__ };
  out.push(Object.getPrototypeOf(shp) === Object.prototype, Object.keys(shp).join(','), Object.getOwnPropertyDescriptor(shp, '__proto__').value);
  var strp = { "__proto__": null, a: 1 };
  out.push(String(Object.getPrototypeOf(strp)), Object.keys(strp).join(','));
  var x1 = 1; var r1 = { a: x1, b: (x1 = 2), c: x1 }; out.push(JSON.stringify(r1));
  var x2 = 1; x2 = { a: x2 }; out.push(JSON.stringify(x2));
  var x3 = { prev: typeof x3 }; out.push(JSON.stringify(x3));
  var x4 = 1; var r4 = { a: x4, b: x4++, c: x4 }; out.push(JSON.stringify(r4));
  var x5 = 1; var r5 = { a: x5, b: 0, a: (x5 = 3) }; out.push(Object.keys(r5).join(','), JSON.stringify(r5));
  var x6 = 'k'; var r6 = { a: x6, a: x6 + 1, b: x6 }; out.push(JSON.stringify(r6));
  try { (function () { var r = { a: t7 }; let t7 = 1; return r; })(); } catch (e) { out.push(e.name); }
  try { (function () { var r = { a: t8, a: 1 }; let t8 = 1; return r; })(); } catch (e) { out.push(e.name); }
  var x9 = 'old'; try { x9 = { a: 1, b: (function () { throw 0; })() }; } catch (e) {} out.push(x9);
  var c10 = 1; function bump() { c10 = 9; return 0; } var r10 = { a: c10, b: bump(), c: c10 }; out.push(JSON.stringify(r10));
  function* g11() { var z = 1; var o = { a: z, b: (z = yield 0), c: z }; return o; }
  var it11 = g11(); it11.next(); out.push(JSON.stringify(it11.next(5).value));
  let l12 = 1; const k12 = 2; l12 = { l: l12, k: k12 }; out.push(JSON.stringify(l12));
  var x13 = 1; var r13 = { a: x13, b: { c: x13, d: (x13 = 4) }, e: x13 }; out.push(JSON.stringify(r13));
  var x14 = { a: 1 }; x14 = { a: x14.a + 1, b: x14 }; out.push(JSON.stringify(x14));
  var p15 = 1, q15 = 1; var r15 = { a: q15, b: p15, c: (q15 = 2), d: q15 }; out.push(JSON.stringify(r15));
  var a16 = 1, b16 = 2; var r16 = { k: a16, m: b16, k: b16 }; var s16 = { k: a16, k: b16, m: (b16 = 5) }; out.push(JSON.stringify(r16), JSON.stringify(s16));
  var n17 = 1; var r17 = { p0: n17, p1: n17, p2: n17, p3: n17, p4: n17, p5: n17, p6: n17, p7: n17, p8: n17, p9: n17, p10: n17, p11: n17, p12: n17, p13: n17, p14: n17, p15: n17, p16: (n17 = 2), p0: n17 }; out.push(JSON.stringify(r17));
  return out.join('|');
})()
