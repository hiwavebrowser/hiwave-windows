//! Container query length units (css-contain-3 §8: `cqw`, `cqh`, `cqi`,
//! `cqb`, `cqmin`, `cqmax`). They were not read outside `@container`
//! conditions, so every declaration using one was dropped: ebay's deals
//! carousel (`grid-auto-columns: calc((100cqw - ...) / n)`) laid out
//! `auto` columns. Expected values are Chrome for Testing 148.0.7778.216's
//! on these pages (headless, 800 x 600 unless noted).

use super::*;
use crate::script_net_tests::serve_routes;

/// Loads `page` in a headless view of `width` x `height` and evaluates
/// `expr` (a string-valued expression) in it.
fn eval_on(page: &str, width: u32, height: u32, expr: &str) -> String {
    let server = serve_routes(vec![("/", "text/html", page.to_string())]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width, height })
        .expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    let value = engine.execute_script(view, expr).unwrap();
    value
        .strip_prefix("String(\"")
        .and_then(|v| v.strip_suffix("\")"))
        .unwrap_or(&value)
        .to_string()
}

/// `offsetWidth x offsetHeight` of `#k1`..`#k{count}`, then `font-size`,
/// `padding-left` and `margin-left` as getComputedStyle gives them.
fn probes(page: &str, count: usize) -> Vec<String> {
    let expr = format!(
        "String((function () {{ var o = []; for (var k = 1; k <= {count}; k++) {{ \
         var e = document.getElementById('k' + k); var cs = getComputedStyle(e); \
         o.push(e.offsetWidth + 'x' + e.offsetHeight + ' ' + cs.fontSize + ' ' + cs.paddingLeft + ' ' + cs.marginLeft); }} \
         return o.join('|'); }})())"
    );
    eval_on(page, 800, 600, &expr).split('|').map(str::to_string).collect()
}

const PAGE: &str = r#"<!DOCTYPE html><html><head><style>
body { margin: 0 }
#c { container-type: inline-size; width: 500px; padding: 10px }
#k1 { width: 20cqw; height: 10px }
#k2 { width: 10px; height: 10cqh }
#k3 { width: 10cqi; padding-left: 2cqw; height: 1px }
#k4 { font-size: 4cqw; height: 1px }
#k5 { width: calc(50cqw - 20px); height: 1px }
#k6 { width: 10cqmin; height: 1px }
#k7 { width: 10cqmax; height: 1px }
#g { display: grid; grid-auto-flow: column; grid-auto-columns: calc((100cqw - 20px) / 3); column-gap: 10px }
#k8 { height: 1px }
#s { container-type: size; width: 400px; height: 200px }
#inner { container-type: inline-size; width: 300px }
#k9 { width: 10cqw; height: 1px }
#k10 { width: 10cqb; height: 1px }
#k11 { width: 10cqh; height: 1px }
#k12 { width: 10cqh; height: 10cqw }
#k13 { width: 10cqw; height: 10cqh }
#f { display: flex; width: 600px }
#fi { container-type: inline-size; flex: 1 }
#k14 { width: 50cqw; height: 1px }
#k15 { margin-left: 10cqw; width: 1px; height: 5cqb }
</style></head><body>
<div id="c"><div id="k1"></div><div id="k2"></div><div id="k3"></div><div id="k4"></div><div id="k5"></div><div id="k6"></div><div id="k7"></div>
<div id="g"><div id="k8"></div><div></div><div></div></div></div>
<div id="s"><div id="inner"><div id="k9"></div><div id="k10"></div><div id="k11"></div></div><div id="k12"></div><div id="k15"></div></div>
<div id="k13"></div>
<div id="f"><div id="fi"><div id="k14"></div></div><div style="width:200px;flex-shrink:0"></div></div>
</body></html>"#;

#[test]
fn cq_units_resolve_against_the_nearest_eligible_container() {
    let got = probes(PAGE, 15);
    let want = [
        // #c is a 500px inline-size container.
        "100x10 16px 0px 0px",  // k1 20cqw
        "10x60 16px 0px 0px",   // k2 10cqh: no block-axis container, 10vh
        "60x1 16px 10px 0px",   // k3 10cqi + padding 2cqw
        "500x1 20px 0px 0px",   // k4 font-size 4cqw
        "230x1 16px 0px 0px",   // k5 calc(50cqw - 20px)
        "50x1 16px 0px 0px",    // k6 cqmin: min(500, 600 viewport height)
        "60x1 16px 0px 0px",    // k7 cqmax: max(500, 600)
        "160x1 16px 0px 0px",   // k8 grid-auto-columns calc((100cqw - 20px) / 3)
        // #inner (300px inline-size) inside #s (400 x 200 size).
        "30x1 16px 0px 0px",    // k9 cqw: the nearest, #inner
        "20x1 16px 0px 0px",    // k10 cqb: #inner has no block containment, #s
        "20x1 16px 0px 0px",    // k11 cqh likewise
        "20x40 16px 0px 0px",   // k12 directly in #s
        "80x60 16px 0px 0px",   // k13 no container: the small viewport
        "200x1 16px 0px 0px",   // k14 a flex item container laid out at 400px
        "1x10 16px 0px 40px",   // k15 margin-left 10cqw, height 5cqb in #s
    ];
    assert_eq!(got, want);
}

/// The ebay carousel shape (scratch repro `cq.html`), 1280 x 800: Chrome
/// gives the first item 227.2px and the `20cqw` items 236.8px.
#[test]
fn ebay_carousel_columns_use_the_container_width() {
    const EBAY: &str = r#"<!doctype html><body style="margin:0">
<div style="container-type:inline-size;width:1184px">
<ul id="u1" style="--n:5;--g:12px;margin:0;padding:0;list-style:none;display:grid;grid-auto-flow:column;column-gap:var(--g);grid-auto-columns:calc((100cqw - (var(--n) - 1) * var(--g)) / var(--n))"><li id="l1">a</li><li>b</li></ul>
<ul id="u2" style="margin:0;padding:0;list-style:none;display:grid;grid-auto-flow:column;grid-auto-columns:20cqw"><li id="l2">a</li><li>b</li></ul>
<div style="width:20cqw;height:5px" id="d4"></div>
</div></body>"#;
    let got = eval_on(
        EBAY,
        1280,
        800,
        "String(['l1', 'l2', 'd4'].map(function (id) { \
         return Math.round(document.getElementById(id).getBoundingClientRect().width * 10) / 10; }).join(' '))",
    );
    assert_eq!(got, "227.2 236.8 236.8");
}
