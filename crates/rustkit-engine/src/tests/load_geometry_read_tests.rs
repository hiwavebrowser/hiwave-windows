//! Plan row CH2.E11: geometry read by a script during the load. The row's
//! claim was that such a read answers 0 until the engine's first layout
//! (Chart.js on report.html sizing its canvases 0x0). It does not: the
//! document is laid out before its first script runs (`load_html_as`,
//! `load_url`), and a write in the same task lays it out again on the read
//! (forced layout, `DomHost::force_layout_if_written`). These pin that, with
//! the strings Chromium 143.0.7499.4 gives for the same pages at 800x600.
//!
//! report.html's 0x0 canvases come from elsewhere: Chart.js measures its
//! container while `#content` is `display:none` (0 in Chromium too), and
//! resizes from a ResizeObserver callback through `requestAnimationFrame`.
//! That frame callback runs on the live loop's next turn, which the board's
//! `--html-file` capture never turns. The last test pins the pattern.
//!
//! REPORT-CHART-0x0 found the second half: with the live loop turned, the
//! first chart still stayed 0x0, because the ResizeObserver record came in
//! the task that showed the box, before the frame Chart.js's animator had
//! already asked for (the last two tests, against Chrome 148).

use super::*;
use crate::script_net_tests::serve_routes;

const WIDTH: u32 = 800;
const HEIGHT: u32 = 600;

fn view_of(engine: &mut Engine) -> EngineViewId {
    engine
        .create_headless_view(Bounds { x: 0, y: 0, width: WIDTH, height: HEIGHT })
        .expect("view")
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
}

/// What the page's script wrote into `#out`.
fn out(engine: &mut Engine, view: EngineViewId) -> String {
    let got = engine
        .execute_script(view, "document.getElementById('out').textContent")
        .expect("script");
    got.strip_prefix("String(\"")
        .and_then(|v| v.strip_suffix("\")"))
        .unwrap_or(&got)
        .to_string()
}

fn load_html(page: &str) -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = view_of(&mut engine);
    engine.load_html(view, page).expect("load_html");
    (engine, view)
}

/// A sized box, then an inline script in `<body>` that reads it.
const INLINE_READ: &str = "<!doctype html><html><head><style>body{margin:0} \
    #box{width:300px;height:120px;padding:5px;border:2px solid red} #wrap{width:500px}</style></head>\
    <body><div id=wrap><div id=box></div></div><div id=out>x</div>\
    <script>\
    var b=document.getElementById('box'), r=b.getBoundingClientRect(), w=document.getElementById('wrap');\
    var v=['ow='+b.offsetWidth,'oh='+b.offsetHeight,'cw='+b.clientWidth,'ch='+b.clientHeight,\
      'sw='+b.scrollWidth,'gbcr='+r.width+'x'+r.height+'@'+r.x+','+r.y,'gcr='+b.getClientRects().length,\
      'cs='+getComputedStyle(b).width,'wrapcw='+w.clientWidth,'ot='+b.offsetTop,\
      'dw='+document.documentElement.clientWidth,'bodyoh='+document.body.offsetHeight];\
    document.getElementById('out').textContent='R:'+v.join(' ');\
    </script></body></html>";

const INLINE_READ_CHROMIUM: &str =
    "R:ow=314 oh=134 cw=310 ch=130 sw=310 gbcr=314x134@0,0 gcr=1 cs=300px wrapcw=500 ot=0 dw=800 bodyoh=152";

#[test]
fn an_inline_script_reads_the_laid_out_box_in_an_html_load() {
    let (mut engine, view) = load_html(INLINE_READ);
    assert_eq!(out(&mut engine, view), INLINE_READ_CHROMIUM);
}

#[test]
fn an_inline_script_reads_the_laid_out_box_in_a_url_load() {
    let server = serve_routes(vec![("/", "text/html", INLINE_READ.to_string())]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = view_of(&mut engine);
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    runtime().block_on(engine.load_url(view, url)).expect("load_url");
    assert_eq!(out(&mut engine, view), INLINE_READ_CHROMIUM);
}

#[test]
fn a_script_after_a_linked_sheet_reads_the_box_the_sheet_sized() {
    // Chromium holds a parser-blocking script until the sheets before it
    // have loaded, so the read sees the sheet's 250px (+3px padding).
    let page = "<!doctype html><html><head><style>body{margin:0}</style>\
        <link rel=stylesheet href=sheet.css></head><body><div id=box></div><div id=out>x</div>\
        <script>var b=document.getElementById('box');\
        document.getElementById('out').textContent='R:'+[b.offsetWidth,b.offsetHeight,b.clientWidth,\
          b.getBoundingClientRect().height,getComputedStyle(b).width].join(' ');</script></body></html>";
    let server = serve_routes(vec![
        ("/", "text/html", page.to_string()),
        ("/sheet.css", "text/css", "#box{width:250px;height:40px;padding:3px}".to_string()),
    ]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = view_of(&mut engine);
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    runtime().block_on(engine.load_url(view, url)).expect("load_url");
    assert_eq!(out(&mut engine, view), "R:256 46 256 46 250px");
}

const BEFORE_STYLE: &str = r#"<!doctype html><style>#box{width:10px;color:rgb(10,20,30)}</style>
    <div id=box></div><div id=out></div><script>
    var box=document.getElementById('box'), out=document.getElementById('out');
    var value=[document.styleSheets.length, getComputedStyle(box).color, box.offsetWidth];
    box.style.height=box.offsetWidth+'px';
    </script><style>#box{width:77px;color:rgb(40,50,60)}</style>
    <script>out.textContent=value.concat(document.styleSheets.length,box.offsetWidth,box.offsetHeight).join('|')</script>"#;

#[test]
fn parser_reads_see_only_earlier_sheets_and_later_scripts_see_the_rest() {
    let want = "1|rgb(10, 20, 30)|10|2|77|10";
    let (mut engine, view) = load_html(BEFORE_STYLE);
    assert_eq!(out(&mut engine, view), want, "inline load");

    let server = serve_routes(vec![("/", "text/html", BEFORE_STYLE.to_string())]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = view_of(&mut engine);
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    runtime().block_on(engine.load_url(view, url)).expect("load_url");
    assert_eq!(out(&mut engine, view), want, "URL load");
}

#[test]
fn between_links_a_classic_script_can_add_its_own_sheet_and_defer_sees_both_links() {
    let page = r#"<!doctype html><link rel=stylesheet href=a.css>
        <script defer src=deferred.js></script><div id=box></div><div id=out></div>
        <script>
        var box=document.getElementById('box'), out=document.getElementById('out');
        var before=[document.styleSheets.length,box.offsetWidth];
        var added=document.createElement('style');
        added.textContent='#box{width:33px}';
        document.head.appendChild(added);
        before.push(box.offsetWidth);
        </script><link rel=stylesheet href=b.css>"#;
    let server = serve_routes(vec![
        ("/", "text/html", page.to_string()),
        ("/a.css", "text/css", "#box{width:77px}".to_string()),
        ("/b.css", "text/css", "#box{width:55px}".to_string()),
        ("/deferred.js", "text/javascript",
         "out.textContent=before.concat(document.styleSheets.length,box.offsetWidth).join('|')".to_string()),
    ]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = view_of(&mut engine);
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    runtime().block_on(engine.load_url(view, url)).expect("load_url");
    assert_eq!(out(&mut engine, view), "1|77|33|3|55");
}

#[test]
fn parser_view_is_restored_after_a_read_only_script_throws() {
    let (mut engine, view) = load_html(r#"<!doctype html><style>#box{width:10px}</style>
        <div id=box></div><script>var box=document.getElementById('box');
        var early=box.offsetWidth; throw Error('intentional');</script><style>#box{width:77px}</style>"#);
    let got = engine.execute_script(view, "[early,box.offsetWidth,document.styleSheets.length].join('|')").unwrap();
    assert_eq!(got, "String(\"10|77|2\")");
}

#[test]
fn a_resize_observer_callback_writes_and_reads_once_without_recursing() {
    // The callback writes the box's width and reads it back (a forced layout
    // inside the observer delivery); the observed #wrap keeps its size, so
    // it is delivered once.
    let page = "<!doctype html><html><head><style>body{margin:0} #wrap{width:500px} \
        #box{width:300px;height:20px}</style></head><body><div id=wrap><div id=box></div></div>\
        <div id=out>x</div><script>\
        var n=0,box=document.getElementById('box');\
        new ResizeObserver(function(es){n++;var a=box.offsetWidth;box.style.width='200px';\
          var b=box.offsetWidth,r=box.getBoundingClientRect();\
          document.getElementById('out').textContent='R:'+[n,es[0].contentRect.width,a,b,r.width,\
            document.getElementById('wrap').clientHeight].join(' ');})\
          .observe(document.getElementById('wrap'));\
        </script></body></html>";
    let (mut engine, view) = load_html(page);
    let rt = runtime();
    for _ in 0..4 {
        rt.block_on(engine.pump_live(view, 16));
    }
    assert_eq!(out(&mut engine, view), "R:1 500 300 200 200 20");
}

#[test]
fn a_chart_sized_from_a_resize_observer_frame_callback_gets_its_container_on_the_next_turn() {
    // report.html's shape: the content is hidden while the chart is built
    // (0x0 in Chromium too), shown in the same task, and the chart resizes
    // from ResizeObserver through requestAnimationFrame (Chart.js 4.4's
    // `throttled`).
    let page = "<!doctype html><html><head><style>body{margin:0} .cc{position:relative;height:300px} \
        #content{padding:10px}</style></head><body><div id=loading>Loading</div>\
        <div id=content style='display:none'><div class=cc id=cc><canvas id=c></canvas></div></div>\
        <div id=out>x</div><script>\
        var log=[];function L(s){log.push(s);document.getElementById('out').textContent='R:'+log.join(' ');}\
        var cc=document.getElementById('cc'),c=document.getElementById('c');\
        L('parse='+cc.clientWidth+'x'+cc.clientHeight);\
        document.addEventListener('DOMContentLoaded',function(){\
          document.getElementById('loading').style.display='block';\
          document.getElementById('content').style.display='none';\
          Promise.resolve().then(function(){\
            L('hidden='+cc.clientWidth+'x'+cc.clientHeight+'/'+Math.round(cc.getBoundingClientRect().width));\
            new ResizeObserver(function(es){var r=es[0].contentRect;L('ro='+r.width+'x'+r.height);\
              requestAnimationFrame(function(){c.width=r.width;c.height=r.height;\
                c.style.width=r.width+'px';c.style.height=r.height+'px';\
                L('raf='+c.offsetWidth+'x'+c.offsetHeight);});\
            }).observe(cc);\
            document.getElementById('loading').style.display='none';\
            document.getElementById('content').style.display='block';\
            L('shown='+cc.clientWidth+'x'+cc.clientHeight);\
          });\
        });\
        </script></body></html>";
    let (mut engine, view) = load_html(page);
    // The load itself: the observer has delivered, its frame callback waits
    // for the live loop (the board's capture stops here).
    assert_eq!(
        out(&mut engine, view),
        "R:parse=0x0 hidden=0x0/0 shown=780x300 ro=780x300"
    );
    let rt = runtime();
    for _ in 0..4 {
        rt.block_on(engine.pump_live(view, 16));
    }
    assert_eq!(
        out(&mut engine, view),
        "R:parse=0x0 hidden=0x0/0 shown=780x300 ro=780x300 raf=780x300",
        "Chromium 143 at 800x600"
    );
}

/// CH2.E10b (report x6; docs/diagnostics/2026-11-09/ch2_e10b_canvas_container_size.html):
/// canvases sized from one query of a 40px-high relative parent, the way Chart.js 4.4's
/// getMaximumSize does, at three moments: at parse time, in a microtask after
/// DOMContentLoaded, and by clientWidth/Height and getComputedStyle. Chrome 143 at 800x600:
/// every canvas 800x40.
#[test]
fn canvases_sized_from_a_parent_query_get_the_parent_at_load_with_no_pump() {
    let page = "<!doctype html><html><head><style>body{margin:0}.c{position:relative;height:40px;margin-bottom:4px}\
        canvas{display:block;background:#08f}</style></head><body>\
        <div class=c><canvas id=p></canvas></div><div class=c><canvas id=a></canvas></div>\
        <div class=c><canvas id=b></canvas></div><div class=c><canvas id=g></canvas></div>\
        <div id=out>x</div><script>\
        function size(id,f){var c=document.getElementById(id),w=f(c.parentNode);c.style.width=w[0]+'px';c.style.height=w[1]+'px';c.width=w[0];c.height=w[1];}\
        function rect(p){var r=p.getBoundingClientRect();return[r.width,r.height];}\
        size('p',rect);\
        document.addEventListener('DOMContentLoaded',function(){Promise.resolve().then(function(){\
          size('a',rect);size('b',function(p){return[p.clientWidth,p.clientHeight];});\
          size('g',function(p){var s=getComputedStyle(p);return[parseFloat(s.width),parseFloat(s.height)];});\
          var v=['p','a','b','g'].map(function(i){var c=document.getElementById(i);return i+'='+c.width+'x'+c.height;});\
          document.getElementById('out').textContent='R:'+v.join(' ');});});\
        </script></body></html>";
    let (mut engine, view) = load_html(page);
    assert_eq!(out(&mut engine, view), "R:p=800x40 a=800x40 b=800x40 g=800x40");
}

/// The real Chart.js 4.4 the app ships, with report.html's container CSS, built at parse time and
/// in a microtask after DOMContentLoaded, canvases read at the end of the load with no pump.
#[test]
fn real_chart_js_sizes_its_canvases_from_the_container_at_load() {
    const CHART: &str = include_str!("../../../hiwave-app/src/ui/chart.umd.min.js");
    let page = format!("<!doctype html><html><head><style>body{{margin:0;padding:20px}}\
        .chart-container{{position:relative;height:300px;width:100%}}</style></head><body>\
        <div class=chart-container><canvas id=activityChart></canvas></div>\
        <div class=chart-container><canvas id=protectionChart></canvas></div>\
        <div id=out>x</div><script>{CHART}</script><script>\
        function mk(id){{return new Chart(document.getElementById(id).getContext('2d'),{{type:'line',\
          data:{{labels:['a','b'],datasets:[{{data:[1,2]}}]}},options:{{responsive:true,maintainAspectRatio:false,animation:false}}}});}}\
        mk('activityChart');\
        document.addEventListener('DOMContentLoaded',function(){{Promise.resolve().then(function(){{mk('protectionChart');\
          var v=['activityChart','protectionChart'].map(function(i){{var c=document.getElementById(i);return i+'='+c.width+'x'+c.height+'/'+c.style.width+'x'+c.style.height;}});\
          document.getElementById('out').textContent='R:'+v.join(' ');}});}});\
        </script></body></html>");
    let (mut engine, view) = load_html(&page);
    // 800 wide minus the body's 20px padding each side, 300 high, at parse time and in the microtask.
    assert_eq!(
        out(&mut engine, view),
        "R:activityChart=760x300/760pxx300px protectionChart=760x300/760pxx300px"
    );
}

/// REPORT-CHART-0x0: a ResizeObserver callback runs in the frame after the animation frame
/// callbacks already asked for (HTML "update the rendering": animation frame callbacks, then
/// layout, then resize observations), so a frame it asks for runs one frame later, after the
/// loop's next callback. Chrome for Testing 148.0.7778.216 at 800x600
/// (`tools/parity_oracle/report_chart_resize_log.mjs`,
/// `docs/diagnostics/2026-11-19/report_chart_resize_cft148.json`). RustKit delivered it in the
/// task that showed the box, before the frame: `ro A1 B A2 A3`.
#[test]
fn a_resize_observation_waits_for_the_frame_already_asked_for() {
    let page = "<!doctype html><html><head><style>body{margin:0} #cc{height:300px}</style></head><body>\
        <div id=content style='display:none'><div id=cc></div></div><div id=out>x</div><script>\
        var log=[];function L(s){log.push(s);document.getElementById('out').textContent='R:'+log.join(' ');}\
        var n=0;function A(){n++;L('A'+n);if(n<3)requestAnimationFrame(A);}\
        document.addEventListener('DOMContentLoaded',function(){Promise.resolve().then(function(){\
        requestAnimationFrame(A);\
        new ResizeObserver(function(es){var r=es[0].contentRect;L('ro='+r.width+'x'+r.height);\
        requestAnimationFrame(function(){L('B');});}).observe(document.getElementById('cc'));\
        document.getElementById('content').style.display='block';});});\
        </script></body></html>";
    let (mut engine, view) = load_html(page);
    let rt = runtime();
    for _ in 0..8 {
        rt.block_on(engine.pump_live(view, 16));
    }
    assert_eq!(out(&mut engine, view), "R:A1 ro=800x300 A2 B A3", "Chrome 148 at 800x600");
}

/// REPORT-CHART-0x0 (E10b): report.html's shape with the real Chart.js 4.4 the app ships and its
/// default animation, its default period's data (one label) and its colours: both charts built while `#content` is display:none (0x0, as in Chrome),
/// shown in the same task. Chart.js resizes from its ResizeObserver through a frame; a resize
/// that comes while the chart's animation is running waits for its next draw. Delivered before
/// the animator's frame, the first chart's resize waited for a draw that never came (its
/// animation of a 0x0 chart ended without one): `activityChart=0x0`. Chrome for Testing
/// 148.0.7778.216 at 800x600 (`report_chart_resize_cft148.json`).
#[test]
fn real_chart_js_built_hidden_resizes_both_charts_when_shown() {
    const CHART: &str = include_str!("../../../hiwave-app/src/ui/chart.umd.min.js");
    let page = format!("<!doctype html><html><head><style>body{{margin:0;padding:20px}}\
        .chart-container{{position:relative;height:300px}}</style></head><body>\
        <div id=content style='display:none'><div class=chart-container><canvas id=activityChart></canvas></div>\
        <div class=chart-container><canvas id=protectionChart></canvas></div></div>\
        <div id=out>x</div><script>{CHART}</script><script>\
        function mk(id,type){{return new Chart(document.getElementById(id).getContext('2d'),{{type:type,\
        data:{{labels:['Today'],datasets:[{{data:[42],borderColor:'#06b6d4',backgroundColor:'rgba(6,182,212,0.1)',fill:true,tension:0.4}},\
        {{data:[12],borderColor:'#10b981',backgroundColor:'rgba(16,185,129,0.1)',fill:true,tension:0.4}}]}},\
        options:{{responsive:true,maintainAspectRatio:false,scales:{{y:{{beginAtZero:true}}}}}}}});}}\
        function sizes(){{return ['activityChart','protectionChart'].map(function(i){{var c=document.getElementById(i);\
        return i+'='+c.width+'x'+c.height;}}).join(' ');}}\
        document.addEventListener('DOMContentLoaded',function(){{Promise.resolve().then(function(){{\
        mk('activityChart','line');mk('protectionChart','bar');\
        document.getElementById('content').style.display='block';\
        document.getElementById('out').textContent='R:built '+sizes();\
        setTimeout(function(){{document.getElementById('out').textContent='R:later '+sizes();}},300);}});}});\
        </script></body></html>");
    let (mut engine, view) = load_html(&page);
    let rt = runtime();
    for _ in 0..30 {
        rt.block_on(engine.pump_live(view, 16));
    }
    assert_eq!(
        out(&mut engine, view),
        "R:later activityChart=760x300 protectionChart=760x300",
        "Chrome 148 at 800x600"
    );
}

/// R1 on #1361: an endless frame loop (a spinner, a canvas loop) running while the observed box
/// is shown. The observation waits for the loop's frame; the load itself runs no frame, so at
/// its end the engine runs the frame the observation waits for, and the observation follows it,
/// as in Chrome's first rendering update: a load-only capture (the board, the campaign, MCP,
/// smoke) gets it, after a frame. Chrome for Testing 148.0.7778.216 at 800x600
/// (`report_chart_resize_cft148.json` `endless`). At af94142e it was never delivered ("x").
#[test]
fn a_resize_observation_under_an_endless_frame_loop_is_delivered_in_the_load() {
    let page = "<!doctype html><html><head><style>body{margin:0} #cc{height:300px}</style></head><body>\
        <div id=content style='display:none'><div id=cc></div></div><div id=out>x</div><script>\
        var frames=0;function A(){frames++;requestAnimationFrame(A);}requestAnimationFrame(A);\
        new ResizeObserver(function(es){var r=es[0].contentRect;\
        document.getElementById('out').textContent='R:ro='+r.width+'x'+r.height+' after '+(frames>0?'a frame':'no frame');\
        }).observe(document.getElementById('cc'));\
        document.getElementById('content').style.display='block';\
        </script></body></html>";
    let (mut engine, view) = load_html(page);
    assert_eq!(out(&mut engine, view), "R:ro=800x300 after a frame", "Chrome 148 at 800x600, load only");
}
