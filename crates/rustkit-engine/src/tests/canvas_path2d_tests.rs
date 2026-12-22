//! DOM-GAPS-WEB1000 A2 (Reduce's WEB-1000 cluster, via ZeuzGb #359): canvas hit tests and Path2D.
//! Bot-check scripts (AWS WAF style) run a winding test: two nested rects, then `isPointInPath(x, y,
//! 'evenodd')` inside the inner one must be false, and the same test on a `Path2D`. Expected
//! values: Chrome for Testing 148.0.7778.216, headless `--dump-dom` of the same script
//! (2026-12-09).
//!
//! Runs in the engine headless lib suite (gate stage 1).

use super::*;

const SCRIPT: &str = r#"(function () {
var r=[]; function rec(k,f){ try { r.push(k+'='+f()); } catch(e) { r.push(k+'=!'+e.name); } }
var c=document.createElement('canvas'); c.width=50; c.height=50; var x=c.getContext('2d');
// Current path: the fingerprint winding test.
x.beginPath(); x.rect(0,0,10,10); x.rect(2,2,6,6);
rec('cur.evenodd.in', function(){ return x.isPointInPath(5,5,'evenodd'); });
rec('cur.nonzero.in', function(){ return x.isPointInPath(5,5); });
rec('cur.evenodd.ring', function(){ return x.isPointInPath(1,1,'evenodd'); });
rec('cur.out', function(){ return x.isPointInPath(20,20); });
rec('cur.edge', function(){ return x.isPointInPath(10,5); });
x.beginPath(); x.arc(25,25,10,0,Math.PI*2);
rec('arc.in', function(){ return x.isPointInPath(25,25); });
rec('arc.corner', function(){ return x.isPointInPath(16,16); });
rec('stroke.on', function(){ x.lineWidth=4; return x.isPointInStroke(35,25); });
// Path2D.
rec('p2d.type', function(){ return typeof Path2D; });
rec('p2d.rect', function(){ var p=new Path2D(); p.rect(0,0,10,10); p.rect(2,2,6,6); return x.isPointInPath(p,5,5,'evenodd')+'/'+x.isPointInPath(p,5,5); });
rec('p2d.svg', function(){ var p=new Path2D('M0 0 L20 0 L20 20 Z'); return x.isPointInPath(p,15,5)+'/'+x.isPointInPath(p,5,15); });
rec('p2d.copy', function(){ var a=new Path2D(); a.rect(30,30,5,5); var b=new Path2D(a); return x.isPointInPath(b,32,32); });
rec('p2d.add', function(){ var a=new Path2D(), b=new Path2D(); b.rect(40,40,5,5); a.addPath(b); return x.isPointInPath(a,42,42); });
rec('p2d.fill', function(){ var p=new Path2D(); p.rect(0,0,4,4); x.fillStyle='#f00'; x.fill(p); return x.getImageData(1,1,1,1).data[0]; });
rec('p2d.stroke', function(){ var p=new Path2D(); p.moveTo(0,45); p.lineTo(50,45); x.lineWidth=2; x.strokeStyle='#0f0'; x.stroke(p); return x.getImageData(20,45,1,1).data[1]; });
rec('p2d.instroke', function(){ var p=new Path2D(); p.moveTo(0,45); p.lineTo(50,45); x.lineWidth=2; return x.isPointInStroke(p,20,45); });
rec('p2d.clip', function(){ x.save(); var p=new Path2D(); p.rect(10,10,2,2); x.clip(p); x.fillStyle='#00f'; x.fillRect(0,0,50,50); x.restore(); return x.getImageData(11,11,1,1).data[2]+','+x.getImageData(30,1,1,1).data[2]; });
rec('p2d.proto', function(){ return ['moveTo','lineTo','arc','arcTo','bezierCurveTo','quadraticCurveTo','ellipse','rect','roundRect','closePath','addPath'].filter(function(m){return typeof Path2D.prototype[m]!=='function';}).join(',')||'all'; });
rec('p2d.badenum', function(){ var p=new Path2D(); return x.isPointInPath(p,1,1,'bogus'); });
rec('p2d.notpath', function(){ return x.isPointInPath({},1,1); });
return r.join('|');
})()"#;

/// Every probe, in order, as Chrome 148 answers it.
const CHROME_148: &[&str] = &[
    "cur.evenodd.in=false",
    "cur.nonzero.in=true",
    "cur.evenodd.ring=true",
    "cur.out=false",
    "cur.edge=true",
    "arc.in=true",
    "arc.corner=false",
    "stroke.on=true",
    "p2d.type=function",
    "p2d.rect=false/true",
    "p2d.svg=true/false",
    "p2d.copy=true",
    "p2d.add=true",
    "p2d.fill=255",
    "p2d.stroke=255",
    "p2d.instroke=true",
    "p2d.clip=255,0",
    "p2d.proto=all",
    "p2d.badenum=!TypeError",
    "p2d.notpath=!TypeError",
];

/// Path2D from SVG path data (relative and absolute commands, H/V, implicit linetos, S/T
/// reflections, arcs with packed flags, stopping at an error), roundRect, addPath with a
/// transform, the errors, the fill rule with a path, and a path under the context's transform.
const SCRIPT_2: &str = r#"(function () {
var r=[]; function rec(k,f){ try { r.push(k+'='+f()); } catch(e) { r.push(k+'=!'+e.name); } }
var c=document.createElement('canvas'); c.width=100; c.height=100; var x=c.getContext('2d');
function hit(p, pts, rule){ return pts.map(function(q){ return x.isPointInPath(p,q[0],q[1],rule)?1:0; }).join(''); }
rec('svg.rel', function(){ return hit(new Path2D('m10 10 l20 0 l0 20 l-20 0 z'), [[20,20],[5,5],[29,29],[31,20]]); });
rec('svg.hv', function(){ return hit(new Path2D('M10 10 H30 V30 H10 Z'), [[20,20],[35,20]]); });
rec('svg.implicit', function(){ return hit(new Path2D('M10 10 30 10 30 30 10 30z'), [[20,20],[5,20]]); });
rec('svg.compact', function(){ return hit(new Path2D('M10,10L30,10L30,30L10,30Z'), [[20,20],[40,40]]); });
rec('svg.err_keeps', function(){ return hit(new Path2D('M10 10 L30 10 L30 30 L10 30 Z M50 50 L90 X 90 90'), [[20,20],[70,80]]); });
rec('svg.nomove', function(){ return hit(new Path2D('L30 10 L30 30 L10 30 Z'), [[20,20]]); });
rec('svg.arc', function(){ return hit(new Path2D('M10 50 A40 40 0 0 1 90 50 Z'), [[50,30],[50,60],[50,12],[15,20]]); });
rec('svg.arc_large', function(){ return hit(new Path2D('M50 10 A40 40 0 1 0 90 50 Z'), [[20,50],[50,85],[80,20]]); });
rec('svg.arc_rel_flags', function(){ return hit(new Path2D('M10 50a40 40 0 01 80 0z'), [[50,30],[50,60]]); });
rec('svg.cubic_s', function(){ return hit(new Path2D('M10 80 C10 10 50 10 50 80 S90 150 90 80 Z'), [[30,50],[70,95],[30,95],[70,50]]); });
rec('svg.quad_t', function(){ return hit(new Path2D('M10 50 Q30 10 50 50 T90 50 Z'), [[30,40],[70,60],[30,60],[70,40]]); });
rec('svg.multi_sub', function(){ return hit(new Path2D('M0 0 h40 v40 h-40 z m10 10 h20 v20 h-20 z'), [[20,20],[5,5]], 'evenodd'); });
rec('rr.hit', function(){ var p=new Path2D(); p.roundRect(10,10,80,80,20); return hit(p,[[50,50],[12,12],[17,17],[11,50],[50,89]]); });
rec('rr.list', function(){ var p=new Path2D(); p.roundRect(10,10,80,80,[0,30]); return hit(p,[[11,11],[89,11],[89,89],[11,89]]); });
rec('rr.neg', function(){ var p=new Path2D(); p.roundRect(0,0,10,10,-1); return 'no'; });
rec('rr.five', function(){ var p=new Path2D(); p.roundRect(0,0,10,10,[1,2,3,4,5]); return 'no'; });
rec('add.xform', function(){ var a=new Path2D(), b=new Path2D(); b.rect(0,0,10,10); a.addPath(b,{a:2,d:2,e:50,f:50}); return hit(a,[[55,55],[65,65],[71,71],[5,5]]); });
rec('add.arc_scaled', function(){ var a=new Path2D(), b=new Path2D(); b.arc(0,0,10,0,Math.PI*2); a.addPath(b,{a:3,d:1,e:50,f:50}); return hit(a,[[75,50],[50,58],[50,62],[85,50]]); });
rec('add.notpath', function(){ new Path2D().addPath({}); return 'no'; });
rec('arc.neg', function(){ new Path2D().arc(0,0,-1,0,1); return 'no'; });
rec('nonfinite', function(){ var p=new Path2D(); p.rect(0,0,NaN,10); p.rect(0,0,10,10); return hit(p,[[5,5]]); });
rec('call.nonew', function(){ Path2D(); return 'no'; });
rec('tostr', function(){ return Object.prototype.toString.call(new Path2D()); });
rec('ellipse.rot', function(){ var p=new Path2D(); p.ellipse(50,50,40,10,Math.PI/2,0,Math.PI*2); return hit(p,[[50,85],[85,50]]); });
rec('instroke.path', function(){ var p=new Path2D('M10 10 L90 10'); x.lineWidth=6; var o=[x.isPointInStroke(p,50,12),x.isPointInStroke(p,50,14)].join(); x.lineWidth=1; return o; });
rec('fill.keeps_current', function(){ x.beginPath(); x.rect(0,0,5,5); var p=new Path2D(); p.rect(50,50,5,5); x.fill(p); return x.isPointInPath(2,2)+'/'+x.isPointInPath(52,52); });
rec('fill.evenodd', function(){ var cc=document.createElement('canvas'); cc.width=40; cc.height=40; var y=cc.getContext('2d'); var p=new Path2D('M0 0h40v40h-40z M10 10h20v20h-20z'); y.fillStyle='#f00'; y.fill(p,'evenodd'); return y.getImageData(20,20,1,1).data[0]+','+y.getImageData(5,5,1,1).data[0]; });
rec('ctx.xform_path', function(){ var p=new Path2D(); p.rect(0,0,10,10); x.save(); x.translate(50,50); var o=x.isPointInPath(p,55,55)+'/'+x.isPointInPath(p,5,5); x.restore(); return o; });
return r.join('|');
})()"#;

/// Every probe of `SCRIPT_2`, in order, as Chrome 148 answers it (`--dump-dom`, 2026-12-09).
const CHROME_148_2: &[&str] = &[
    "svg.rel=1010",
    "svg.hv=10",
    "svg.implicit=10",
    "svg.compact=10",
    "svg.err_keeps=10",
    "svg.nomove=0",
    "svg.arc=1010",
    "svg.arc_large=110",
    "svg.arc_rel_flags=10",
    "svg.cubic_s=1100",
    "svg.quad_t=1100",
    "svg.multi_sub=01",
    "rr.hit=10111",
    "rr.list=1010",
    "rr.neg=!RangeError",
    "rr.five=!RangeError",
    "add.xform=1100",
    "add.arc_scaled=1100",
    "add.notpath=!TypeError",
    "arc.neg=!IndexSizeError",
    "nonfinite=1",
    "call.nonew=!TypeError",
    "tostr=[object Path2D]",
    "ellipse.rot=10",
    "instroke.path=true,false",
    "fill.keeps_current=true/false",
    "fill.evenodd=0,255",
    "ctx.xform_path=true/false",
];

#[test]
fn hit_tests_and_path2d_answer_as_chrome() {
    probe(SCRIPT, CHROME_148);
}

#[test]
fn svg_path_data_round_rect_and_add_path_answer_as_chrome() {
    probe(SCRIPT_2, CHROME_148_2);
}

/// Review of #1817 (R1 HOLD): member `length`s and `roundRect` with a negative width or height.
/// Chrome 148 answers for each probe (`--dump-dom`, 2026-12-09). Not probed here, listed as
/// follow-ups: `{x, y}` elliptical radii, `arcTo` kept round under a translation or uniform scale.
const SCRIPT_3: &str = r#"(function () {
var r=[]; function rec(k,f){ try { r.push(k+'='+f()); } catch(e) { r.push(k+'=!'+e.name); } }
var c=document.createElement('canvas'); c.width=100; c.height=100; var x=c.getContext('2d');
function hit(p, pts, rule){ return pts.map(function(q){ return x.isPointInPath(p,q[0],q[1],rule)?1:0; }).join(''); }
var P=Path2D.prototype, X=CanvasRenderingContext2D.prototype;
rec('len.ctor', function(){ return Path2D.length; });
['fill','stroke','clip','isPointInPath','isPointInStroke'].forEach(function(k){ rec('len.ctx.'+k, function(){ return X[k].length; }); });
['addPath','closePath','moveTo','lineTo','quadraticCurveTo','bezierCurveTo','arcTo','arc','ellipse','rect','roundRect'].forEach(function(k){ rec('len.p2d.'+k, function(){ return P[k].length; }); });
rec('name.p2d', function(){ return ['addPath','roundRect','arc'].map(function(k){ return P[k].name; }).join(','); });
rec('rr.negw', function(){ var p=new Path2D(); p.roundRect(90,10,-80,80,[30,0,0,0]); return hit(p,[[12,12],[88,12],[88,88],[12,88]]); });
rec('rr.negh', function(){ var p=new Path2D(); p.roundRect(10,90,80,-80,[30,0,0,0]); return hit(p,[[12,12],[88,12],[88,88],[12,88]]); });
rec('rr.negwh', function(){ var p=new Path2D(); p.roundRect(90,90,-80,-80,[30,0,0,0]); return hit(p,[[12,12],[88,12],[88,88],[12,88]]); });
rec('rr.negw.list4', function(){ var p=new Path2D(); p.roundRect(90,10,-80,80,[30,20,10,0]); return hit(p,[[12,12],[88,12],[88,88],[12,88],[50,10.5]]); });
rec('rr.winding', function(){ var p=new Path2D(); p.rect(0,0,100,100); p.roundRect(80,20,-60,60,0); return hit(p,[[50,50],[5,5]]); });
rec('rr.winding.evenodd', function(){ var p=new Path2D(); p.rect(0,0,100,100); p.roundRect(80,20,-60,60,0); return hit(p,[[50,50],[5,5]],'evenodd'); });
rec('rr.pos.winding', function(){ var p=new Path2D(); p.rect(0,0,100,100); p.roundRect(20,20,60,60,0); return hit(p,[[50,50],[5,5]]); });
rec('rr.zerosum', function(){ var p=new Path2D(); p.roundRect(10,10,0.5,80,[0,0.4,0,0]); return hit(p,[[10.4,10.1],[10.1,50]]); });
rec('add.num', function(){ var a=new Path2D(), b=new Path2D(); b.rect(0,0,5,5); a.addPath(b,5); return 'no'; });
rec('add.str', function(){ var a=new Path2D(), b=new Path2D(); b.rect(0,0,5,5); a.addPath(b,'x'); return 'no'; });
rec('add.null', function(){ var a=new Path2D(), b=new Path2D(); b.rect(10,10,10,10); a.addPath(b,null); return hit(a,[[15,15]]); });
rec('add.conflict', function(){ var a=new Path2D(), b=new Path2D(); b.rect(0,0,5,5); a.addPath(b,{a:2,m11:3}); return 'no'; });
rec('add.same', function(){ var a=new Path2D(), b=new Path2D(); b.rect(0,0,5,5); a.addPath(b,{a:2,m11:2}); return hit(a,[[8,2],[12,2]]); });

return r.join('|');
})()"#;

const CHROME_148_3: &[&str] = &[
    "len.ctor=0",
    "len.ctx.fill=0",
    "len.ctx.stroke=0",
    "len.ctx.clip=0",
    "len.ctx.isPointInPath=2",
    "len.ctx.isPointInStroke=2",
    "len.p2d.addPath=1",
    "len.p2d.closePath=0",
    "len.p2d.moveTo=2",
    "len.p2d.lineTo=2",
    "len.p2d.quadraticCurveTo=4",
    "len.p2d.bezierCurveTo=6",
    "len.p2d.arcTo=5",
    "len.p2d.arc=5",
    "len.p2d.ellipse=7",
    "len.p2d.rect=4",
    "len.p2d.roundRect=4",
    "name.p2d=addPath,roundRect,arc",
    "rr.negw=1011",
    "rr.negh=1110",
    "rr.negwh=1101",
    "rr.negw.list4=00101",
    "rr.winding=01",
    "rr.winding.evenodd=01",
    "rr.pos.winding=11",
    "rr.zerosum=01",
    "add.num=!TypeError",
    "add.str=!TypeError",
    "add.null=1",
    "add.conflict=!TypeError",
    "add.same=10",
];

#[test]
fn member_lengths_and_mirrored_round_rects_answer_as_chrome() {
    probe(SCRIPT_3, CHROME_148_3);
}

/// #1817 follow-up (b): overload resolution of `isPointInPath` and `isPointInStroke` when the first
/// argument is not a Path2D. Three arguments to `isPointInPath` are `(x, y, rule)` (an object
/// is a number, NaN); four, and any three to `isPointInStroke`, need a Path2D. Chrome 148
/// answers for each probe (`--dump-dom`, 2026-12-09).
const SCRIPT_4: &str = r#"(function () {
var r=[]; function rec(k,f){ try { r.push(k+'='+f()); } catch(e) { r.push(k+'=!'+e.name); } }
var c=document.createElement('canvas'); c.width=100; c.height=100; var x=c.getContext('2d');
x.beginPath(); x.rect(0,0,50,50);
rec('ipp.obj.rule', function(){ return x.isPointInPath({},1,'nonzero'); });
rec('ipp.obj.evenodd', function(){ return x.isPointInPath({valueOf:function(){return 5;}},5,'evenodd'); });
rec('ipp.obj.num', function(){ return x.isPointInPath({},1,1); });
rec('ipp.obj.2', function(){ return x.isPointInPath({},1); });
rec('ipp.null.rule', function(){ return x.isPointInPath(null,1,'nonzero'); });
rec('ipp.str.rule', function(){ return x.isPointInPath('5',5,'nonzero'); });
rec('ipp.obj.4', function(){ return x.isPointInPath({},1,1,'nonzero'); });
rec('ips.obj.2', function(){ return x.isPointInStroke({},1); });
rec('ips.obj.3', function(){ return x.isPointInStroke({},1,1); });
rec('ips.null.3', function(){ return x.isPointInStroke(null,1,1); });
rec('ipp.p2d.rule', function(){ return x.isPointInPath(new Path2D(),1,'nonzero'); });
return r.join('|');
})()"#;

const CHROME_148_4: &[&str] = &[
    "ipp.obj.rule=false",
    "ipp.obj.evenodd=true",
    "ipp.obj.num=!TypeError",
    "ipp.obj.2=false",
    "ipp.null.rule=true",
    "ipp.str.rule=true",
    "ipp.obj.4=!TypeError",
    "ips.obj.2=false",
    "ips.obj.3=!TypeError",
    "ips.null.3=!TypeError",
    "ipp.p2d.rule=false",
];

#[test]
fn point_tests_pick_their_overload_as_chrome_does() {
    probe(SCRIPT_4, CHROME_148_4);
}

/// #1817 R1 nit 3: a `{x, y}` radius is an elliptical corner (a missing member is 0), scaled with
/// the others (x radii against the width, y radii against the height), mirrored under a negative size.
/// Chrome 148 answers for each probe (`--dump-dom`, 2026-12-09).
const SCRIPT_5: &str = r#"(function () {
var r=[]; function rec(k,f){ try { r.push(k+'='+f()); } catch(e) { r.push(k+'=!'+e.name); } }
var c=document.createElement('canvas'); c.width=100; c.height=100; var x=c.getContext('2d');
function hit(p, pts){ return pts.map(function(q){ return x.isPointInPath(p,q[0],q[1])?1:0; }).join(''); }
var G=[[11,11],[13,17],[17,13],[12,12],[20,12],[12,20],[50,50],[88,12],[88,88],[12,88]];
rec('e.tl', function(){ var p=new Path2D(); p.roundRect(10,10,80,80,[{x:30,y:5}]); return hit(p,G); });
rec('e.tall', function(){ var p=new Path2D(); p.roundRect(10,10,80,80,[{x:5,y:30}]); return hit(p,G); });
rec('e.default', function(){ var p=new Path2D(); p.roundRect(10,10,80,80,[{x:30}]); return hit(p,G); });
rec('e.ydefault.only', function(){ var p=new Path2D(); p.roundRect(10,10,80,80,[{y:30}]); return hit(p,G); });
rec('e.four', function(){ var p=new Path2D(); p.roundRect(10,10,80,80,[{x:40,y:10},{x:10,y:40},{x:40,y:10},{x:10,y:40}]); return hit(p,G); });
rec('e.scaled', function(){ var p=new Path2D(); p.roundRect(10,10,80,80,[{x:100,y:20}]); return hit(p,[[11,11],[50,12],[12,50],[50,50],[12,30],[30,12]]); });
rec('e.scaled.y', function(){ var p=new Path2D(); p.roundRect(10,10,80,80,[{x:20,y:100}]); return hit(p,[[11,11],[50,12],[12,50],[50,50],[12,30],[30,12]]); });
rec('e.negw', function(){ var p=new Path2D(); p.roundRect(90,10,-80,80,[{x:30,y:5},0,0,0]); return hit(p,G); });
rec('e.negh', function(){ var p=new Path2D(); p.roundRect(10,90,80,-80,[{x:30,y:5},0,0,0]); return hit(p,G); });
rec('e.neg.val', function(){ var p=new Path2D(); p.roundRect(10,10,80,80,[{x:-1,y:5}]); return 'no'; });
rec('e.neg.y', function(){ var p=new Path2D(); p.roundRect(10,10,80,80,{x:5,y:-1}); return 'no'; });
rec('e.single.obj', function(){ var p=new Path2D(); p.roundRect(10,10,80,80,{x:30,y:5}); return hit(p,G); });
rec('e.nan', function(){ var p=new Path2D(); p.roundRect(10,10,80,80,[{x:NaN,y:5}]); return hit(p,[[11,11],[50,50]]); });
return r.join('|');
})()"#;

const CHROME_148_5: &[&str] = &[
    "e.tl=0110111000",
    "e.tall=0110111000",
    "e.default=1111111111",
    "e.ydefault.only=1111111111",
    "e.four=0100011000",
    "e.scaled=011111",
    "e.scaled.y=011111",
    "e.negw=1111111011",
    "e.negh=1111111110",
    "e.neg.val=!RangeError",
    "e.neg.y=!RangeError",
    "e.single.obj=0110111000",
    "e.nan=00",
];

#[test]
fn elliptical_round_rect_corners_answer_as_chrome() {
    probe(SCRIPT_5, CHROME_148_5);
}

/// #1817 R1 nit 5: an `arcTo` corner stays round when `addPath`'s transform keeps circles circles
/// (a translation, rotation, uniform scale or flip). A skew or a non-uniform scale makes it an ellipse
/// and is left as a corner. Chrome 148 answers for each probe (`--dump-dom`, 2026-12-09).
const SCRIPT_6: &str = r#"(function () {
var r=[]; function rec(k,f){ try { r.push(k+'='+f()); } catch(e) { r.push(k+'=!'+e.name); } }
var c=document.createElement('canvas'); c.width=200; c.height=200; var x=c.getContext('2d');
function hit(p, pts){ return pts.map(function(q){ return x.isPointInPath(p,q[0],q[1])?1:0; }).join(''); }
function corner(){ var b=new Path2D(); b.moveTo(10,90); b.arcTo(10,10,90,10,40); b.lineTo(90,90); b.closePath(); return b; }
function through(m){ var a=new Path2D(); a.addPath(corner(), m); return a; }
var S=Math.sin(Math.PI/6), C=Math.cos(Math.PI/6);
rec('id', function(){ return hit(through({}),[[11,11],[12,12],[16,16],[60,60]]); });
rec('translate', function(){ return hit(through({e:20,f:30}),[[31,41],[32,42],[36,46],[80,90]]); });
rec('scale2', function(){ return hit(through({a:2,d:2}),[[22,22],[24,24],[32,32],[120,120]]); });
rec('scale.half', function(){ return hit(through({a:.5,d:.5}),[[5.5,5.5],[6,6],[8,8],[30,30]]); });
rec('rot90', function(){ return hit(through({a:0,b:1,c:-1,d:0,e:100,f:0}),[[89,11],[88,12],[84,16],[50,60]]); });
rec('rot30', function(){ return hit(through({a:C,b:S,c:-S,d:C,e:50,f:0}),[[50+C*11-S*11,S*11+C*11],[50+C*12-S*12,S*12+C*12],[50+C*16-S*16,S*16+C*16],[50+C*60-S*60,S*60+C*60]]); });
rec('flipx', function(){ return hit(through({a:-1,e:100}),[[89,11],[88,12],[84,16],[40,60]]); });
rec('rot.scale', function(){ return hit(through({a:0,b:2,c:-2,d:0,e:200,f:0}),[[178,22],[176,24],[168,32],[100,120]]); });
return r.join('|');
})()"#;

const CHROME_148_6: &[&str] = &[
    "id=0001",
    "translate=0001",
    "scale2=0001",
    "scale.half=0001",
    "rot90=0001",
    "rot30=0001",
    "flipx=0001",
    "rot.scale=0001",
];

#[test]
fn an_arc_to_corner_stays_round_under_a_similarity_transform() {
    probe(SCRIPT_6, CHROME_148_6);
}

/// Runs `script` on a blank page and names each answer that is not Chrome 148's.
fn probe(script: &str, chrome: &[&str]) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 300 }).expect("view");
    engine.load_html(view, "<html><head></head><body></body></html>").expect("load_html");
    let got = engine.execute_script(view, script).expect("probe");
    let got = got.trim_start_matches("String(\"").trim_end_matches("\")");
    let got: Vec<&str> = got.split('|').collect();
    let wrong: Vec<String> = chrome
        .iter()
        .zip(got.iter().chain(std::iter::repeat(&"<missing>")))
        .filter(|(want, got)| want != got)
        .map(|(want, got)| format!("{got} (Chrome 148: {want})"))
        .collect();
    assert!(wrong.is_empty(), "{} of {} differ from Chrome 148:\n  {}", wrong.len(), chrome.len(), wrong.join("\n  "));
}
