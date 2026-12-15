//! JETSTREAM-WSL-HANG, HIWAVE PATCH (regex-match-fast): a global `String.prototype.match` on an
//! unmodified RegExp runs the matcher in one loop. This pins that everything the spec loop leaves is
//! the same (the matches, `lastIndex`, the legacy statics), and that any change to the RegExp, its
//! `exec` or its flag getters takes the spec loop (instance `exec`, prototype `exec`, a `global`
//! getter, a `flags` getter, a frozen RegExp, a subclass), and sticky and Unicode global matches. Expected value: Chrome for Testing 148.0.7778.216, headless
//! shell, the same script in a page (2026-12-04). Runs in rustkit-js's integration tests.

use rustkit_js::{JsRuntime, JsValue};

const SCRIPT: &str = r#"(function () {
  var out = [];
  out.push('a1b22c333'.match(/\d+/g).join('|'));
  var re = /a/g; re.lastIndex = 5; 'aaa'.match(re); out.push(re.lastIndex);
  'x1y2z'.match(/(\d)/g); out.push(RegExp.lastMatch + RegExp.$1 + '/' + RegExp.leftContext + '/' + RegExp.rightContext + '/' + RegExp.input);
  out.push('abc'.match(/(?:)/g).length, '😀😀'.match(/(?:)/gu).length, '😀😀'.match(/(?:)/g).length);
  out.push('aab a'.match(/a/gy).join(''));
  out.push(String('xyz'.match(/q/g)));
  var calls = 0; var r1 = /a/g; r1.exec = function () { calls++; return null; }; out.push(String('aaa'.match(r1)) + calls);
  var orig = RegExp.prototype.exec, n = 0; RegExp.prototype.exec = function (s) { n++; return orig.call(this, s); };
  out.push('aa'.match(/a/g).length + ':' + n); RegExp.prototype.exec = orig;
  var gd = Object.getOwnPropertyDescriptor(RegExp.prototype, 'global'), g = 0;
  Object.defineProperty(RegExp.prototype, 'global', { get: function () { g++; return gd.get.call(this); }, configurable: true });
  out.push('aa'.match(/a/g).length + ':' + (g > 0)); Object.defineProperty(RegExp.prototype, 'global', gd);
  try { 'a'.match(Object.freeze(/a/g)); out.push('no throw'); } catch (e) { out.push(e.constructor.name); }
  var k = 0; class R extends RegExp { exec(s) { k++; return super.exec(s); } }
  out.push('aa'.match(new R('a', 'g')).length + ':' + k);
  out.push('é€x€'.match(/€/g).length);
  var big = 'ab\n'.repeat(400); out.push(big.match(/\n/g).length, big.substring(0, 301).match(/\n/g).length);
  out.push(/a/g.lastIndex, (function(){ var q = /b/g; 'abcb'.match(q); return q.lastIndex; })());
  var fd = Object.getOwnPropertyDescriptor(RegExp.prototype, 'flags'), fc = 0;
  Object.defineProperty(RegExp.prototype, 'flags', { get: function () { fc++; return fd.get.call(this); }, configurable: true });
  out.push('aa'.match(/a/g).length + ':' + fc); Object.defineProperty(RegExp.prototype, 'flags', fd);
  out.push('\ud83d\ude00\ud83d\ude00'.match(/./gu).length, '\ud83d\ude00\ud83d\ude00'.match(/./g).length, String('\ud83d\ude00a'.match(/a/gyu)), 'aa\ud83d\ude00'.match(/a|\ud83d\ude00/gyu).length);
  var sy = /a/gy; 'aab'.match(sy); out.push(sy.lastIndex);
  return out.join(',');
})()"#;

#[test]
fn a_global_match_leaves_what_the_spec_loop_leaves() {
    let mut rt = JsRuntime::new().unwrap();
    let got = rt.evaluate_script(SCRIPT).unwrap();
    let want = "1|22|333,0,22/x1y/z/x1y2z,4,3,5,aa,null,null1,2:3,2:true,TypeError,2:3,2,400,100,0,0,2:1,2,4,null,3,0";
    assert!(matches!(&got, JsValue::String(s) if s == want), "got {got:?}, want {want}");
}
