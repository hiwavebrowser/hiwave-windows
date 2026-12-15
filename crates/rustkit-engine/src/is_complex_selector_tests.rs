//! Complex selectors (with a combinator) as arguments of `:is()`,
//! `:where()`, `:not()` and `:has()` (Selectors 4 §4.2-4.4, §4.5). ebay's
//! `:is(.home-item-carousel .carousel__container) .carousel__viewport`
//! (the deals carousel's full-bleed width) never matched. Expected values
//! are Chrome for Testing 148.0.7778.216's on this page (headless,
//! 800 x 600): each probe's `offsetWidth`; `kN a>b` is before and after a
//! class change on an ancestor; `qs` is `querySelectorAll` and `matches`.

use super::*;
use crate::script_net_tests::serve_routes;

const PAGE: &str = r#"<!DOCTYPE html><html><head><style>
body { margin: 0 }
.t { width: 10px; height: 2px }
:is(.a1 .b1) .t { width: 101px }
:is(.a2 > .b2) .t { width: 102px }
:is(.a3 + .b3) .t { width: 103px }
:is(.a4 ~ .b4) .t { width: 104px }
.t:is(.a5 .t) { width: 105px }
:where(.a6 .b6) .t { width: 106px }
:is(.zz, .a7 .b7) > .t { width: 107px }
:is(#s8 .b8) .t { width: 181px }
.p8 .q8 .r8 .t { width: 182px }
:where(#s9 .b9) .t { width: 191px }
.b9 .t { width: 192px }
:is(:is(.a10 .b10) .c10) .t { width: 110px }
.t11:not(.a11 .t11) { width: 111px }
.h12:has(.p12 .q12) { width: 112px }
:is(.on .b13) .t { width: 113px }
:is(.a14 .b14) .t { width: 114px }
.x15 :is(.a15 .b15 .t) { width: 115px }
</style></head><body>
<div class="a1"><div><div class="b1"><div class="t" id="k1"></div></div></div></div>
<div class="a2"><div class="b2"><div class="t" id="k2"></div></div></div>
<div class="b2"><div class="t" id="k2n"></div></div>
<div class="a3"></div><div class="b3"><div class="t" id="k3"></div></div>
<div class="a4"></div><div></div><div class="b4"><div class="t" id="k4"></div></div>
<div class="a5"><div class="t" id="k5"></div></div>
<div class="a6"><div class="b6"><div class="t" id="k6"></div></div></div>
<div class="a7"><div class="b7"><div class="t" id="k7"></div></div></div>
<div id="s8" class="p8"><div class="b8 q8"><div class="r8"><div class="t" id="k8"></div></div></div></div>
<div id="s9"><div class="b9"><div class="t" id="k9"></div></div></div>
<div class="a10"><div class="b10"><div class="c10"><div class="t" id="k10"></div></div></div></div>
<div class="a11"><div class="t t11" id="k11a"></div></div><div class="t t11" id="k11"></div>
<div class="h12 t" id="k12"><div class="p12"><span class="q12"></span></div></div>
<div id="a13"><div class="b13"><div class="t" id="k13"></div></div></div>
<div class="a14"><div class="b14"><div class="t" id="k14"></div></div></div>
<div class="x15 a15"><div class="b15"><div class="t" id="k15"></div></div></div>
</body></html>
"#;

const PROBE: &str = r#"String((() => { const ids = ['k1','k2','k2n','k3','k4','k5','k6','k7','k8','k9','k10','k11a','k11','k12']; const o = ids.map(i => i + ' ' + document.getElementById(i).offsetWidth);
 const before = document.getElementById('k13').offsetWidth; document.getElementById('a13').classList.add('on'); o.push('k13 ' + before + '>' + document.getElementById('k13').offsetWidth);
 const b14 = document.getElementById('k14').offsetWidth; document.querySelector('.a14').classList.remove('a14'); o.push('k14 ' + b14 + '>' + document.getElementById('k14').offsetWidth);
 o.push('k15 ' + document.getElementById('k15').offsetWidth);
 o.push('qs ' + document.querySelectorAll(':is(.a1 .b1) .t').length + ',' + document.getElementById('k5').matches('.t:is(.a5 .t)'));
 return o.join('|'); })())"#;

fn probe() -> Vec<String> {
    probe_page(PAGE, PROBE)
}

fn probe_page(page: &str, expr: &str) -> Vec<String> {
    let server = serve_routes(vec![("/", "text/html", page.to_string())]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 })
        .expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    let value = engine.execute_script(view, expr).unwrap();
    let value = value
        .strip_prefix("String(\"")
        .and_then(|v| v.strip_suffix("\")"))
        .unwrap_or(&value)
        .to_string();
    value.split('|').map(str::to_string).collect()
}

#[test]
fn complex_selectors_inside_is_where_not_has_match_as_chrome() {
    let got = probe();
    let want = [
        "k1 101",   // :is(.a .b) .t, descendant
        "k2 102",   // :is(.a > .b) .t, child
        "k2n 10",   //   a .b2 with no .a2 parent
        "k3 103",   // :is(.a + .b) .t
        "k4 104",   // :is(.a ~ .b) .t
        "k5 105",   // .t:is(.a .t), on the subject
        "k6 106",   // :where(.a .b) .t
        "k7 107",   // :is(.zz, .a .b) > .t, a list
        "k8 181",   // :is(#s .b) .t (1,2,0) beats .p .q .r .t (0,4,0)
        "k9 192",   // :where(#s .b) .t (0,1,0) loses to a later-or-not .b .t (0,2,0)
        "k10 110",  // :is(:is(.a .b) .c) .t, nested
        "k11a 10",  // .t:not(.a .t) inside .a
        "k11 111",  //   and outside it
        "k12 112",  // .h:has(.p .q)
        "k13 10>113", // adding the ancestor's class restyles
        "k14 114>10", // and removing it
        "k15 115",  // .x :is(.a .b .t), the :is() as subject compound with outer context
        "qs 1,true",
    ];
    assert_eq!(got, want);
}

/// Structural pseudo-classes and `:has()` on a complex member's subject
/// read the element's real place: `.bN` is the second of three children
/// and has one child (`.t`), except in s15/s16 where it is an only child.
const STRUCTURAL_PAGE: &str = r#"<!DOCTYPE html><html><head><style>
body { margin: 0 }
.t { width: 10px; height: 2px }
:is(.p1 .b1:first-child) .t { width: 101px }
:is(.p2 > .b2:last-child) .t { width: 102px }
:is(.a3 + .b3:first-child) .t { width: 103px }
:is(.a4 + .b4:last-child) .t { width: 104px }
:is(.p5 .b5:nth-child(2)) .t { width: 105px }
:is(.p6 .b6:nth-child(1)) .t { width: 106px }
:is(.p7 .b7:nth-last-child(2)) .t { width: 107px }
:is(.p8 .b8:only-child) .t { width: 108px }
:is(.p9 .b9:empty) .t { width: 109px }
:is(.p10 .b10:has(> .t)) .t { width: 110px }
:is(.p11 .b11:has(> .zz)) .t { width: 111px }
:is(.p12 .b12:not(:first-child)) .t { width: 112px }
:where(.p13 .b13:last-of-type) .t { width: 113px }
:is(.p14 .b14:nth-of-type(2)) .t { width: 114px }
:is(.p15 .b15:only-child) .t { width: 115px }
:is(.p16 .b16:first-child:last-child) .t { width: 116px }
</style></head><body>
<div class="p1"><div class="a1"></div><div class="b1"><div class="t" id="s1"></div></div><div></div></div>
<div class="p2"><div class="a2"></div><div class="b2"><div class="t" id="s2"></div></div><div></div></div>
<div class="p3"><div class="a3"></div><div class="b3"><div class="t" id="s3"></div></div><div></div></div>
<div class="p4"><div class="a4"></div><div class="b4"><div class="t" id="s4"></div></div><div></div></div>
<div class="p5"><div class="a5"></div><div class="b5"><div class="t" id="s5"></div></div><div></div></div>
<div class="p6"><div class="a6"></div><div class="b6"><div class="t" id="s6"></div></div><div></div></div>
<div class="p7"><div class="a7"></div><div class="b7"><div class="t" id="s7"></div></div><div></div></div>
<div class="p8"><div class="a8"></div><div class="b8"><div class="t" id="s8"></div></div><div></div></div>
<div class="p9"><div class="a9"></div><div class="b9"><div class="t" id="s9"></div></div><div></div></div>
<div class="p10"><div class="a10"></div><div class="b10"><div class="t" id="s10"></div></div><div></div></div>
<div class="p11"><div class="a11"></div><div class="b11"><div class="t" id="s11"></div></div><div></div></div>
<div class="p12"><div class="a12"></div><div class="b12"><div class="t" id="s12"></div></div><div></div></div>
<div class="p13"><div class="a13"></div><div class="b13"><div class="t" id="s13"></div></div><div></div></div>
<div class="p14"><div class="a14"></div><div class="b14"><div class="t" id="s14"></div></div><div></div></div>
<div class="p15"><div class="b15"><div class="t" id="s15"></div></div></div>
<div class="p16"><div class="b16"><div class="t" id="s16"></div></div></div>
</body></html>
"#;

#[test]
fn structural_pseudo_classes_in_a_complex_is_member_read_the_real_element() {
    let got = probe_page(
        STRUCTURAL_PAGE,
        "String((() => { const o = []; for (let k = 1; k <= 16; k++) o.push('s' + k + ' ' + document.getElementById('s' + k).offsetWidth); return o.join('|'); })())",
    );
    let want = [
        "s1 10",  // :is(.p .b:first-child) .t, .b second of three
        "s2 10",  // :is(.p > .b:last-child) .t
        "s3 10",  // :is(.a + .b:first-child) .t
        "s4 10",  // :is(.a + .b:last-child) .t
        "s5 105", // :is(.p .b:nth-child(2)) .t
        "s6 10",  // :is(.p .b:nth-child(1)) .t
        "s7 107", // :is(.p .b:nth-last-child(2)) .t
        "s8 10",  // :is(.p .b:only-child) .t
        "s9 10",  // :is(.p .b:empty) .t, .b has a child
        "s10 110", // :is(.p .b:has(> .t)) .t
        "s11 10", // :is(.p .b:has(> .zz)) .t
        "s12 112", // :is(.p .b:not(:first-child)) .t
        "s13 10", // :where(.p .b:last-of-type) .t
        "s14 114", // :is(.p .b:nth-of-type(2)) .t
        "s15 115", // :is(.p .b:only-child) .t, .b an only child
        "s16 116", // :is(.p .b:first-child:last-child) .t, the same
    ];
    assert_eq!(got, want);
}
