use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;

/// Serve `routes` (path -> body) on 127.0.0.1 until the test exits;
/// anything else is a 404. Paths starting `/slow` answer after 3s, and
/// paths starting `/stall` after 20s (a stall long enough that a bound
/// well clear of the load's own cost still tells it from a dropped one).
/// Each connection gets its own thread, so concurrent fetches overlap.
fn serve(routes: Vec<(&'static str, &'static str, String)>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let routes = std::sync::Arc::new(routes);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let routes = routes.clone();
            std::thread::spawn(move || {
                let mut request = Vec::new();
                let mut buf = [0u8; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => request.extend_from_slice(&buf[..n]),
                    }
                }
                let request = String::from_utf8_lossy(&request);
                let path = request.split_whitespace().nth(1).unwrap_or("/");
                if path.starts_with("/slow") {
                    std::thread::sleep(std::time::Duration::from_secs(3));
                } else if path.starts_with("/stall") {
                    std::thread::sleep(std::time::Duration::from_secs(20));
                }
                let (status, content_type, body) = routes
                    .iter()
                    .find(|(p, _, _)| *p == path)
                    .map(|(_, ct, body)| ("200 OK", *ct, body.clone()))
                    .unwrap_or(("404 Not Found", "text/plain", String::new()));
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    port
}

fn load(config: EngineConfig, port: u16) -> (Engine, EngineViewId) {
    let (engine, view, _) = load_timed(config, port);
    (engine, view)
}

/// Like `load`, plus how long the navigation itself took. Engine and view
/// construction are outside the timed span: under parallel tests they wait
/// on `crate::test_compositor`'s GPU-init lock, and that wait is not page
/// load time.
fn load_timed(config: EngineConfig, port: u16) -> (Engine, EngineViewId, std::time::Duration) {
    let mut engine = Engine::new(config).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 })
        .expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let started = std::time::Instant::now();
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    let took = started.elapsed();
    (engine, view, took)
}

/// Scripts see the view's size, and a resize updates it and fires
/// `resize` at `window` (the page's layout choice must not stay frozen
/// at the load size).
#[test]
fn scripts_see_the_view_size_and_a_resize_updates_it() {
    let page = r#"<html><head><script>
var seen = [window.innerWidth + 'x' + window.innerHeight];
window.addEventListener('resize', function () {
seen.push('resize:' + window.innerWidth + 'x' + window.innerHeight);
});
</script></head><body>hi</body></html>"#;
    let port = serve(vec![("/", "text/html", page.to_string())]);
    let (mut engine, view) = load(EngineConfig::default(), port);

    let seen = engine.execute_script(view, "seen.join(',')").unwrap();
    assert_eq!(seen, r#"String("200x100")"#);

    engine
        .resize_view(view, Bounds { x: 0, y: 0, width: 640, height: 480 })
        .expect("resize");
    let seen = engine.execute_script(view, "seen.join(',')").unwrap();
    assert_eq!(seen, r#"String("200x100,resize:640x480")"#);
}

/// HTML §8.1.8.2.1: `<body onload>` and `<body onresize>` are the
/// Window's handlers (BW1). `load` fires at the Window only, so the body's
/// attribute must be compiled into the Window's slot for it to run at
/// all; `document.body.onresize = f` is `window.onresize = f` and runs on
/// a resize of the view.
#[test]
fn body_onload_and_onresize_are_the_windows_handlers() {
    let html = r#"<html><head><script>
var seen = [];
</script></head><body onload="seen.push('load:' + (this === window) + ':' + document.readyState)"
onresize="seen.push('attr-resize:' + window.innerWidth)">hi</body></html>"#;
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 })
        .expect("view");
    engine.load_html(view, html).expect("load");

    let seen = engine.execute_script(view, "seen.join(',')").unwrap();
    assert_eq!(seen, r#"String("load:true:complete")"#);

    engine
        .execute_script(
            view,
            "document.body.onresize = function () { seen.push('resize:' + window.innerWidth + ':' + (this === window)); }; \
             window.onresize === document.body.onresize",
        )
        .map(|v| assert_eq!(v, "Boolean(true)"))
        .unwrap();
    engine
        .resize_view(view, Bounds { x: 0, y: 0, width: 640, height: 480 })
        .expect("resize");
    let seen = engine.execute_script(view, "seen.join(',')").unwrap();
    assert_eq!(seen, r#"String("load:true:complete,resize:640:true")"#);
}

#[test]
fn page_scripts_run_in_order_with_lifecycle_events_and_timers() {
    let page = r#"<html><head>
<script>
var order = ['inline1'];
document.addEventListener('DOMContentLoaded', function () { order.push('dcl:' + document.readyState); });
window.addEventListener('load', function () {
order.push('load:' + document.readyState);
setTimeout(function () { order.push('timer'); }, 1000);
});
</script>
<script src="/async.js" async></script>
<script src="/defer.js" defer></script>
<script src="/classic.js"></script>
<script type="module">order.push('module');</script>
<script type="application/ld+json">{"not": "a script"}</script>
<script nomodule>order.push('nomodule');</script>
<script>order.push('inline2'); missingFunction();</script>
<script src="/missing.js"></script>
</head><body>hi</body></html>"#;
    let port = serve(vec![
        ("/", "text/html", page.to_string()),
        ("/classic.js", "text/javascript", "order.push('classic');".into()),
        ("/defer.js", "text/javascript", "order.push('defer');".into()),
        ("/async.js", "text/javascript", "order.push('async');".into()),
    ]);
    let (mut engine, view) = load(EngineConfig::default(), port);

    let order = engine.execute_script(view, "order.join(',')").unwrap();
    assert_eq!(
        order,
        r#"String("inline1,classic,inline2,defer,module,async,dcl:interactive,load:complete,timer")"#
    );

    let log = engine.script_log(view).unwrap();
    let outcome = |needle: &str| {
        log.iter()
            .find(|r| r.source.contains(needle))
            .map(|r| r.outcome.clone())
            .unwrap_or_else(|| panic!("no record for {needle}: {log:#?}"))
    };
    assert_eq!(outcome("classic.js"), ScriptOutcome::Ran);
    assert_eq!(
        outcome("missing.js"),
        ScriptOutcome::FetchFailed(FetchFailure::Status(404))
    );
    // A module script runs, deferred, in document order with the defer ones.
    assert_eq!(outcome("inline#5"), ScriptOutcome::Ran);
    assert!(
        matches!(outcome("inline#6"), ScriptOutcome::Nomodule),
        "{log:#?}"
    );
    match outcome("inline#7") {
        ScriptOutcome::Threw(m) => assert!(m.contains("missingFunction"), "{m}"),
        other => panic!("inline#7: {other:?}"),
    }
    // The JSON data block is not a script at all.
    assert_eq!(log.len(), 8, "{log:#?}");
}

#[test]
fn the_script_budget_does_not_cover_fetching() {
    // `/slow.js` answers after 3s. That wait is not the 500 ms script
    // budget: the script runs, and so does the one after it.
    let page = r#"<html><head>
<script src="/slow.js"></script>
<script>var ranAfter = true;</script>
</head><body>hi</body></html>"#;
    let port = serve(vec![
        ("/", "text/html", page.to_string()),
        ("/slow.js", "text/javascript", "var slow = true;".into()),
    ]);
    let config = EngineConfig {
        script_budget_ms: 500,
        ..EngineConfig::default()
    };
    let (mut engine, view, took) = load_timed(config, port);
    assert!(
        took >= std::time::Duration::from_millis(2_500)
            && took < std::time::Duration::from_secs(10),
        "the slow script was cut or the network cap was the script budget: {took:?}"
    );
    let log = engine.script_log(view).unwrap();
    assert_eq!(log[0].outcome, ScriptOutcome::Ran, "{log:#?}");
    assert_eq!(log[1].outcome, ScriptOutcome::Ran, "{log:#?}");
    assert_eq!(
        engine
            .execute_script(view, "slow === true && ranAfter === true")
            .unwrap(),
        "Boolean(true)"
    );
}

/// `document.currentScript` is the classic <script> element while it
/// runs and null otherwise. x.com ends inline scripts with
/// `document.currentScript.remove()`; before this, that threw
/// "cannot convert 'null' or 'undefined' to object" on 5 of its 7
/// scripts, and webpack's `publicPath` detection (cnn) failed the same
/// way.
#[test]
fn document_current_script_names_the_running_script_element() {
    let page = r#"<html><head>
<script id="first">
var seen = [];
seen.push('first:' + document.currentScript.id);
document.currentScript.remove();
</script>
<script id="ext" src="/ext.js"></script>
<script id="third">seen.push('third:' + document.currentScript.tagName);</script>
</head><body><div id="after">x</div></body></html>"#;
    let port = serve(vec![
        ("/", "text/html", page.to_string()),
        (
            "/ext.js",
            "text/javascript",
            "seen.push('ext:' + document.currentScript.id + ':' + /ext[.]js$/.test(document.currentScript.src));".into(),
        ),
    ]);
    let (mut engine, view) = load(EngineConfig::default(), port);

    assert_eq!(
        engine.execute_script(view, "seen.join(',')").unwrap(),
        r#"String("first:first,ext:ext:true,third:SCRIPT")"#
    );
    // Between scripts it is null again.
    assert_eq!(
        engine.execute_script(view, "String(document.currentScript)").unwrap(),
        r#"String("null")"#
    );
    // `remove()` really removed the element, and no script failed.
    assert_eq!(
        engine.execute_script(view, "String(document.getElementById('first'))").unwrap(),
        r#"String("null")"#
    );
    let log = engine.script_log(view).unwrap();
    assert!(
        log.iter().all(|r| r.outcome == ScriptOutcome::Ran),
        "{log:#?}"
    );
}

#[test]
fn scripts_are_fetched_while_the_subresources_load() {
    // A 3s stylesheet and a 3s script: fetched one after the other the
    // load takes 6s; overlapped, 3s.
    let page = r#"<html><head>
<link rel="stylesheet" href="/slow.css">
<script src="/slow.js"></script>
</head><body>hi</body></html>"#;
    let port = serve(vec![
        ("/", "text/html", page.to_string()),
        ("/slow.css", "text/css", "body { color: red }".into()),
        ("/slow.js", "text/javascript", "var slow = true;".into()),
    ]);
    let (mut engine, view, took) = load_timed(EngineConfig::default(), port);
    assert!(
        took < std::time::Duration::from_millis(5_000),
        "script fetch waited for the stylesheet: {took:?}"
    );
    let log = engine.script_log(view).unwrap();
    assert_eq!(log[0].outcome, ScriptOutcome::Ran, "{log:#?}");
    assert_eq!(engine.execute_script(view, "slow").unwrap(), "Boolean(true)");
}

#[test]
fn a_stalled_subresource_is_dropped_at_the_subresource_budget() {
    // apple.com on the real-site board: one stylesheet never answered,
    // and the network client's 30s timeout ate the whole capture.
    let page = r#"<html><head>
<link rel="stylesheet" href="/stall.css">
<link rel="stylesheet" href="/fast.css">
</head><body><img src="/stall.png"><img src="/stall.svg">hi</body></html>"#;
    let port = serve(vec![
        ("/", "text/html", page.to_string()),
        ("/stall.css", "text/css", "body { color: red }".into()),
        ("/fast.css", "text/css", "body { color: blue }".into()),
    ]);
    let config = EngineConfig {
        subresource_budget_ms: 500,
        ..EngineConfig::default()
    };
    let (engine, view, took) = load_timed(config, port);
    // The stalled responses come after 20s, so an engine that waited for
    // them takes 20s or more; one that drops them at the 500 ms budget
    // takes what the load itself costs (about 2.4s in an unoptimised
    // build on a quiet 12-core box, which the old 2.5s bound sat 0.1s
    // above: a slower or busier runner failed it without having waited).
    // 8s is a bound that machine speed does not reach and a wait does.
    assert!(
        took < std::time::Duration::from_secs(8),
        "waited for the stalled subresources: {took:?}"
    );
    // The sheet that did arrive still applies — and it must be the fast
    // one. A count-only assertion would still pass if the stalled red
    // sheet somehow won and blue was dropped.
    let sheets = &engine.views[&view].external_stylesheets;
    assert_eq!(sheets.len(), 1);
    let colors: Vec<&str> = sheets[0]
        .rules
        .iter()
        .flat_map(|r| &r.declarations)
        .filter(|d| d.property == "color")
        .filter_map(|d| match &d.value {
            rustkit_css::PropertyValue::Specified(v) => Some(v.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        colors,
        ["blue"],
        "the fast sheet must be the survivor, not the stalled red one: {sheets:#?}"
    );

    // Image and SVG lanes share the same budget: a hung image must not
    // keep the load open past the deadline, and must not land in cache.
    let base = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
    let slow_png = base.join("/slow.png").unwrap();
    let slow_svg = base.join("/slow.svg").unwrap();
    assert!(
        !engine.image_manager().is_cached(&slow_png),
        "stalled raster image must not be cached after the budget"
    );
    assert!(
        !engine.lctx.svg_cache.borrow().contains_key(slow_svg.as_str()),
        "stalled SVG must not enter the SVG cache after the budget"
    );
}

/// Z row S6 (microsoft on the real window): a sheet still loading at the
/// subresource budget was dropped for good, so a page whose sheets came
/// late stayed unstyled. Chromium never drops a sheet; it applies it
/// when it arrives. The load still ends at the budget; the late sheet is
/// applied on a live turn, in its document-order place (`fast.css`,
/// linked after it, still wins for `color`).
#[test]
fn a_sheet_that_misses_the_budget_applies_when_it_arrives() {
    let page = r#"<html><head>
<link rel="stylesheet" href="/slow.css">
<link rel="stylesheet" href="/fast.css">
</head><body><div id="box">hi</div></body></html>"#;
    let port = serve(vec![
        ("/", "text/html", page.to_string()),
        ("/slow.css", "text/css", "#box { width: 123px; color: red }".into()),
        ("/fast.css", "text/css", "#box { color: blue }".into()),
    ]);
    let config = EngineConfig {
        subresource_budget_ms: 500,
        ..EngineConfig::default()
    };
    let mut engine = Engine::new(config).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 100 })
        .expect("view");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
    let started = std::time::Instant::now();
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    assert!(started.elapsed() < std::time::Duration::from_millis(2_500), "the load waited for the late sheet");
    let width = |engine: &mut Engine| {
        engine
            .execute_script(view, "String(document.getElementById('box').getBoundingClientRect().width)")
            .unwrap()
    };
    assert_ne!(width(&mut engine), r#"String("123")"#, "the late sheet cannot have arrived yet");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline && width(&mut engine) != r#"String("123")"# {
        rt.block_on(engine.pump_live(view, 50));
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(width(&mut engine), r#"String("123")"#, "the late sheet was applied when it arrived");
    assert_eq!(
        engine
            .execute_script(view, "getComputedStyle(document.getElementById('box')).color")
            .unwrap(),
        r#"String("rgb(0, 0, 255)")"#,
        "in document order: the sheet linked after it still wins"
    );
}

/// A hung `@font-face` fetch is cut at `subresource_budget_ms` and marked
/// failed so a later relayout does not retry it forever.
#[test]
fn a_stalled_web_font_is_dropped_at_the_subresource_budget() {
    let port = serve(vec![(
        "/slow.ttf",
        "font/ttf",
        "not-a-real-font".into(),
    )]);
    let html = format!(
        r#"<html><head><style>
@font-face {{ font-family: delayed; src: url(http://127.0.0.1:{port}/slow.ttf); }}
</style></head><body style="font-family: delayed">x</body></html>"#
    );
    let config = EngineConfig {
        subresource_budget_ms: 500,
        ..EngineConfig::default()
    };
    let mut engine = Engine::new(config).expect("engine");
    let view = engine
        .create_headless_view(Bounds {
            x: 0,
            y: 0,
            width: 200,
            height: 100,
        })
        .expect("view");
    engine.load_html(view, &html).expect("load");
    // From about:blank the vet denies 127.0.0.1 at once, which would pass
    // this test without the budget ever cutting a fetch.
    engine.views.get_mut(&view).expect("view").url =
        Some(Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap());

    let rules = engine.view_font_face_rules(view);
    assert_eq!(rules.len(), 1, "inline @font-face must be discovered");
    let partition = Engine::font_partition(engine.views[&view].url.as_ref());
    let face = Engine::layout_font_face(&rules[0]);
    let key = rustkit_layout::FontCacheKey::new(partition.clone(), &face);

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let started = std::time::Instant::now();
    let loaded = rt.block_on(engine.load_remote_web_fonts(view, rules));
    let took = started.elapsed();

    assert_eq!(loaded, 0, "a stalled face must not count as loaded");
    assert!(
        took >= std::time::Duration::from_millis(400),
        "the face failed in {took:?}, before the 500 ms budget could cut it"
    );
    assert!(
        took < std::time::Duration::from_millis(2_500),
        "waited for the stalled web font: {took:?}"
    );
    assert!(
        engine.lctx.font_loader.is_failed(&key),
        "timeout must mark the face failed so relayout stops retrying it"
    );
    assert!(
        engine.lctx.font_loader.faces_for(&partition).is_empty(),
        "no face bytes may be installed after a budget timeout"
    );
}

/// The first layout waits for linked sheets; when none of them arrives,
/// the page must still be laid out (the deferred layout is not skipped).
#[test]
fn a_page_whose_sheets_all_fail_is_still_laid_out() {
    let page = r#"<html><head>
<link rel="stylesheet" href="/missing.css">
</head><body>hi</body></html>"#;
    let port = serve(vec![("/", "text/html", page.to_string())]);
    let (engine, view, _) = load_timed(EngineConfig::default(), port);
    let state = &engine.views[&view];
    assert!(state.external_stylesheets.is_empty());
    assert!(!state.initial_layout_deferred);
    assert!(state.layout.is_some(), "no layout after every sheet failed");
}

#[test]
fn a_page_with_linked_sheets_is_laid_out_with_them() {
    let page = r#"<html><head>
<link rel="stylesheet" href="/a.css">
</head><body>hi</body></html>"#;
    let port = serve(vec![
        ("/", "text/html", page.to_string()),
        ("/a.css", "text/css", "body { color: blue }".into()),
    ]);
    let (engine, view, _) = load_timed(EngineConfig::default(), port);
    let state = &engine.views[&view];
    assert_eq!(state.external_stylesheets.len(), 1);
    assert!(!state.initial_layout_deferred);
    assert!(state.layout.is_some());
}

#[test]
fn a_script_over_16_mib_is_not_started() {
    let page = r#"<html><head>
<script src="/huge.js"></script>
<script>var after = true;</script>
</head><body>hi</body></html>"#;
    let huge = format!("var huge = true;\n{}", "// padding\n".repeat(16 * 1024 * 1024 / 11 + 1));
    assert!(huge.len() > 16 * 1024 * 1024);
    let port = serve(vec![
        ("/", "text/html", page.to_string()),
        ("/huge.js", "text/javascript", huge),
    ]);
    let (mut engine, view) = load(EngineConfig::default(), port);
    let log = engine.script_log(view).unwrap();
    assert!(
        matches!(log[0].outcome, ScriptOutcome::Skipped(why) if why.starts_with("too large")),
        "{log:#?}"
    );
    assert_eq!(engine.execute_script(view, "typeof huge").unwrap(), r#"String("undefined")"#);
    assert_eq!(engine.execute_script(view, "after").unwrap(), "Boolean(true)");
}

/// A bundle the size of YouTube's `kevlar_base` (10.9 MB, one function
/// with thousands of variables) runs. Generated here, not the real one.
#[test]
fn a_youtube_sized_script_runs() {
    let page = r#"<html><head>
<script src="/big.js"></script>
<script>var after = true;</script>
</head><body>hi</body></html>"#;
    let mut big = String::from("var big = (function () {\n");
    for i in 0..9_000 {
        big.push_str(&format!("  var v{i} = {i};\n"));
    }
    big.push_str("  function sum() { return v0 + v4500 + v8999; }\n");
    let target = 10_900_000;
    let line = "  // padding padding padding padding padding padding padding padding\n";
    let tail = "  return sum();\n})();\n";
    while big.len() + line.len() + tail.len() <= target {
        big.push_str(line);
    }
    big.push_str(tail);
    assert!(big.len() > 10_800_000 && big.len() <= target, "{}", big.len());
    let port = serve(vec![
        ("/", "text/html", page.to_string()),
        ("/big.js", "text/javascript", big),
    ]);
    let (mut engine, view) = load(EngineConfig::default(), port);
    let log = engine.script_log(view).unwrap();
    assert!(matches!(log[0].outcome, ScriptOutcome::Ran), "{log:#?}");
    assert_eq!(engine.execute_script(view, "big").unwrap(), "Number(13499.0)");
    assert_eq!(engine.execute_script(view, "after").unwrap(), "Boolean(true)");
}

#[test]
fn a_hung_script_does_not_hang_the_load() {
    let page = r#"<html><head>
<script>var after = false; while (true) {}</script>
<script>after = true; window.addEventListener('load', function () { throw new TypeError('in load'); });</script>
</head><body>hi</body></html>"#;
    let port = serve(vec![("/", "text/html", page.to_string())]);
    let config = EngineConfig {
        script_loop_iteration_limit: 100_000,
        ..EngineConfig::default()
    };
    let (mut engine, view, took) = load_timed(config, port);
    assert!(took < std::time::Duration::from_secs(20), "{took:?}");

    // The next script still ran, and the listener's error was recorded.
    assert_eq!(engine.execute_script(view, "after").unwrap(), "Boolean(true)");
    let log = engine.script_log(view).unwrap();
    assert!(
        matches!(&log[0].outcome, ScriptOutcome::Threw(m) if m.to_lowercase().contains("loop")),
        "{log:#?}"
    );
    assert!(
        log.iter().any(|r| r.source == "event:load"
            && matches!(&r.outcome, ScriptOutcome::Threw(m) if m.contains("in load"))),
        "{log:#?}"
    );
}

#[test]
fn runaway_promise_microtask_does_not_hang_navigation_or_tab_close() {
    let page = r#"<html><head>
<script>
function again() { Promise.resolve().then(again); }
again();
</script>
<script>var after = true;</script>
</head><body><p>alive</p></body></html>"#;
    let port = serve(vec![("/", "text/html", page.to_string())]);
    let config = EngineConfig {
        script_budget_ms: 200,
        ..EngineConfig::default()
    };
    let (mut engine, view, took) = load_timed(config, port);
    // Navigation completed promptly without hanging on runaway promise microtasks
    assert!(took < std::time::Duration::from_secs(5), "navigation hung: {took:?}");

    let log = engine.script_log(view).unwrap();
    // Two forced ends can stop the runaway chain, and both are valid stops: the executor's
    // wall-clock job timeout (the 200 ms budget: "Job queue execution timeout") and the job
    // queue's iteration cap ("Job queue iteration limit (100000) exceeded"). Which one wins
    // depends on engine speed: batch 168's JS speedups ran 100 000 jobs in 195 ms, so the cap
    // won there. The point of this test is that either one ends the chain and the load goes on.
    let by_timeout = matches!(&log[0].outcome, ScriptOutcome::Threw(m) if m.contains("timeout"));
    let by_cap = matches!(&log[0].outcome, ScriptOutcome::Threw(m) if m.contains("iteration limit"));
    assert!(by_timeout || by_cap, "the runaway chain was not ended by either stop: {log:#?}");
    // The script after it: a timeout means the budget is spent, so it is skipped; the cap can
    // end the chain with budget left, and then it runs (or is skipped if the budget ran out
    // by the time it was reached).
    let after_ran = log[1].outcome == ScriptOutcome::Ran;
    if by_timeout {
        assert_eq!(log[1].outcome, ScriptOutcome::OverBudget, "{log:#?}");
    } else {
        assert!(after_ran || log[1].outcome == ScriptOutcome::OverBudget, "{log:#?}");
    }
    if after_ran {
        assert_eq!(engine.execute_script(view, "after").unwrap(), "Boolean(true)");
    }

    // Tab close / destroy_view stays completely responsive
    engine.destroy_view(view).expect("destroy_view / tab close must succeed promptly");
}

// ebay.com, 2026-10-08: a module graph ran inside nested
// `Array.prototype.forEach` callbacks for more than two minutes. No loop
// statement, so the loop-iteration limit never counted it, and the
// budget was only read between scripts: the live app stopped answering.
const SPIN: &str = "var spun = 0; var row = new Array(1500).fill(0);
row.forEach(function () { row.forEach(function () { spun++; if (spun % 4096 === 0) { document.getElementById('p'); } }); });";

#[test]
fn a_script_still_running_at_the_budget_is_stopped_at_its_next_host_call() {
    let page = format!(
        "<html><head><script>{SPIN}</script><script>var after = true;</script></head><body><p>alive</p></body></html>"
    );
    let port = serve(vec![("/", "text/html", page)]);
    let config = EngineConfig {
        script_budget_ms: 200,
        interrupt_scripts_at_budget: true,
        ..EngineConfig::default()
    };
    let (mut engine, view, took) = load_timed(config, port);
    assert!(took < std::time::Duration::from_secs(3), "the script ran on past its budget: {took:?}");
    let log = engine.script_log(view).unwrap();
    assert_eq!(log[0].outcome, ScriptOutcome::OverBudget, "{log:#?}");
    assert_eq!(log[1].outcome, ScriptOutcome::OverBudget, "{log:#?}");
    // The page is still a page: script runs in it again once the load is over.
    assert_eq!(engine.execute_script(view, "typeof after").unwrap(), r#"String("undefined")"#);
    assert_eq!(engine.execute_script(view, "document.title = 'x'; spun > 0").unwrap(), "Boolean(true)");
}

#[test]
fn a_module_still_running_at_the_budget_is_stopped_at_its_next_host_call() {
    let page = format!(
        "<html><head><script type=\"module\">{SPIN}</script><script type=\"module\">window.after = true;</script></head><body><p>alive</p></body></html>"
    );
    let port = serve(vec![("/", "text/html", page)]);
    let config = EngineConfig {
        script_budget_ms: 200,
        interrupt_scripts_at_budget: true,
        ..EngineConfig::default()
    };
    let (mut engine, view, took) = load_timed(config, port);
    assert!(took < std::time::Duration::from_secs(3), "the module ran on past its budget: {took:?}");
    let log = engine.script_log(view).unwrap();
    assert_eq!(log[0].outcome, ScriptOutcome::OverBudget, "{log:#?}");
    assert_eq!(log[1].outcome, ScriptOutcome::OverBudget, "{log:#?}");
    assert_eq!(engine.execute_script(view, "typeof after").unwrap(), r#"String("undefined")"#);
    assert_eq!(engine.execute_script(view, "document.title = 'x'; 1 + 1").unwrap(), "Number(2.0)");
}

// The board's frames are taken with scripts that run to their end.
#[test]
fn without_the_switch_a_script_runs_on_past_the_budget() {
    let page = "<html><head><script>var spun = 0; var row = new Array(150).fill(0);
row.forEach(function () { row.forEach(function () { spun++; document.getElementById('p'); }); });</script>
<script>var after = true;</script></head><body><p>alive</p></body></html>";
    let port = serve(vec![("/", "text/html", page.to_string())]);
    let config = EngineConfig {
        script_budget_ms: 1,
        ..EngineConfig::default()
    };
    assert!(!config.interrupt_scripts_at_budget);
    let (mut engine, view, _) = load_timed(config, port);
    let log = engine.script_log(view).unwrap();
    assert_eq!(log[0].outcome, ScriptOutcome::Ran, "{log:#?}");
    assert_eq!(engine.execute_script(view, "spun").unwrap(), "Number(22500.0)");
}

// CAPTURE-SCRIPT-BUDGET: charged in units of work, the budget is spent by what the scripts did
// (a call per callback here), not by how long they took; and the real-time backstop still
// ends a load whose time went to work the units do not count.
#[test]
fn a_budget_charged_in_units_of_work_is_spent_by_the_work_and_backed_by_real_time() {
    let page = "<html><head><script>var spun = 0; var row = new Array(150).fill(0);
row.forEach(function () { row.forEach(function () { spun++; document.getElementById('p'); }); });</script>
<script>var after = true;</script></head><body><p>alive</p></body></html>";
    let port = serve(vec![("/", "text/html", page.to_string())]);
    let run = |unit_ns: u64, budget_ms: u64, backstop_ms: u64| {
        let config = EngineConfig {
            script_budget_ms: budget_ms,
            script_budget_unit_ns: Some(unit_ns),
            script_budget_wall_backstop_ms: backstop_ms,
            ..EngineConfig::default()
        };
        let (engine, view, _) = load_timed(config, port);
        engine.script_log(view).unwrap().iter().map(|r| r.outcome.clone()).collect::<Vec<_>>()
    };
    // About 45,000 units (two per inner callback) at 1 ns: 45 us, inside 1 ms however slow the run.
    assert_eq!(run(1, 1, 60_000), vec![ScriptOutcome::Ran, ScriptOutcome::Ran]);
    // At 1 ms a unit the first script alone is far past 1 s of budget.
    assert_eq!(run(1_000_000, 1_000, 60_000), vec![ScriptOutcome::Ran, ScriptOutcome::OverBudget]);
    // A backstop of 1 ms of real time is spent by the first script, whatever its units.
    assert_eq!(run(1, 60_000, 1), vec![ScriptOutcome::Ran, ScriptOutcome::OverBudget]);
}

// CAPTURE-SCRIPT-BUDGET (#1495, Atlas 2026-11-29): charged in units of work, the layouts a
// script forces count too, as a count of the elements each forced build laid out, so a script
// whose time goes to layout (squarespace's timers) is stopped by that work and not run on.
#[test]
fn a_budget_charged_in_units_of_work_counts_the_layouts_a_script_forces() {
    let cells = "<div>cell</div>".repeat(400);
    let page = format!(
        "<html><body>{cells}<p id='p'>alive</p><script>var h = 0; var p = document.getElementById('p');
for (var i = 0; i < 20; i++) {{ p.style.width = (100 + i) + 'px'; h += p.offsetWidth; }}</script>
<script>var after = true;</script></body></html>"
    );
    let port = serve(vec![("/", "text/html", page)]);
    let run = |budget_ms: u64| {
        let config = EngineConfig {
            script_budget_ms: budget_ms,
            script_budget_unit_ns: Some(1_000),
            script_budget_wall_backstop_ms: 60_000,
            ..EngineConfig::default()
        };
        let (engine, view, _) = load_timed(config, port);
        let forced = engine.relayout_stats(view).map_or(0, |s| s.forced_layouts);
        (engine.script_log(view).unwrap().iter().map(|r| r.outcome.clone()).collect::<Vec<_>>(), forced)
    };
    // The script's own JavaScript is a few hundred units (a call or back-edge each): well inside
    // 5 ms at 1 us a unit. Its 20 forced layouts of some 400 elements are not.
    let (outcomes, forced) = run(5);
    assert!(forced >= 10, "the first script forces its layouts: {forced}");
    assert_eq!(outcomes, vec![ScriptOutcome::Ran, ScriptOutcome::OverBudget]);
    // With room for the layouts, both run.
    assert_eq!(run(60_000).0, vec![ScriptOutcome::Ran, ScriptOutcome::Ran]);
}

// FLIGHT-RECORDER (work units, #1495 follow-up): a budget counted in units of work records what
// each execution was charged and the budget after it (`work_charged`), and a `budget_stop` at
// the execution that spent it: that budget stops no script mid-run, so without the stop event a
// flight log showed nothing where the load's scripts stopped. On a fixed page the charges are
// the same every run, so two runs' logs part only where their work does.
#[test]
fn a_budget_charged_in_units_of_work_records_each_charge_and_where_it_ran_out() {
    use rustkit_flight::Kind;
    let page = "<html><head><script>var spun = 0; var row = new Array(150).fill(0);
row.forEach(function () { row.forEach(function () { spun++; document.getElementById('p'); }); });</script>
<script>var after = true;</script></head><body><p>alive</p></body></html>";
    let port = serve(vec![("/", "text/html", page.to_string())]);
    let me = std::thread::current().name().unwrap().to_owned();
    let run = || {
        rustkit_flight::set_enabled_on_this_thread(true);
        rustkit_flight::drain();
        let units_before = rustkit_js::work_units();
        let config = EngineConfig {
            script_budget_ms: 1_000,
            script_budget_unit_ns: Some(1_000_000),
            script_budget_wall_backstop_ms: 60_000,
            ..EngineConfig::default()
        };
        let (engine, view, _) = load_timed(config, port);
        let log = engine.script_log(view).unwrap();
        let outcomes: Vec<_> = log.iter().map(|r| r.outcome.clone()).collect();
        let dump = rustkit_flight::drain();
        rustkit_flight::set_enabled_on_this_thread(false);
        let events: Vec<_> = dump
            .events
            .iter()
            .filter(|(t, e)| *t == me && matches!(e.kind, Kind::WorkCharged | Kind::BudgetStop))
            .map(|(_, e)| (e.kind.name(), e.a, e.b, e.detail))
            .collect();
        (outcomes, events, units_before)
    };
    let (outcomes, events, units_before) = run();
    // At 1 ms a unit the first script is far past 1 s of budget (its 22,500 inner callbacks are
    // a unit each before anything they call: about 158,000 units on a Linux lane machine), so the second is
    // skipped.
    assert_eq!(outcomes, vec![ScriptOutcome::Ran, ScriptOutcome::OverBudget]);
    let (first, stop) = (events.first().copied(), events.get(1).copied());
    let Some(("work_charged", units, spent, _)) = first else {
        panic!("no work_charged first: {events:?}")
    };
    // A unit per inner callback at least, before anything the callback calls.
    assert!(units >= 22_500, "the first script's charge: {units} {events:?}");
    assert_eq!(spent, 1_000_000, "the budget after it is all spent (us): {events:?}");
    let Some(("budget_stop", thread_units, stop_spent, "work units")) = stop else {
        panic!("no budget_stop right after the charge that spent the budget: {events:?}")
    };
    assert_eq!(stop_spent, 1_000_000, "{events:?}");
    let thread_ran = thread_units.wrapping_sub(units_before);
    assert!(thread_ran >= units, "the stop carries this thread's units: {events:?}");
    let stops = events.iter().filter(|e| e.0 == "budget_stop").count();
    assert_eq!(stops, 1, "one stop: {events:?}");
    // A second run of the same page charges the same work in the same order (the thread's
    // running total in the stop's `a` is the only number that grows).
    let (_, again, _) = run();
    let strip = |v: &[(&'static str, u64, u64, &'static str)]| {
        v.iter()
            .map(|e| if e.0 == "budget_stop" { (e.0, 0, e.2, e.3) } else { *e })
            .collect::<Vec<_>>()
    };
    assert_eq!(strip(&again), strip(&events));
}

#[test]
fn runaway_promise_microtask_hits_iteration_limit_and_allows_subsequent_scripts() {
    let page = r#"<html><head>
<script>
function again() { Promise.resolve().then(again); }
again();
</script>
<script>var after = true;</script>
</head><body><p>alive</p></body></html>"#;
    let port = serve(vec![("/", "text/html", page.to_string())]);
    let config = EngineConfig {
        script_budget_ms: 5_000,
        script_loop_iteration_limit: 500,
        ..EngineConfig::default()
    };
    let (mut engine, view, took) = load_timed(config, port);
    assert!(took < std::time::Duration::from_secs(5), "navigation hung: {took:?}");

    assert_eq!(engine.execute_script(view, "after").unwrap(), "Boolean(true)");
    let log = engine.script_log(view).unwrap();
    assert!(
        matches!(&log[0].outcome, ScriptOutcome::Threw(m) if m.contains("limit")),
        "{log:#?}"
    );
    // Because the runaway microtask was bounded and aborted promptly by iteration limit,
    // the engine had plenty of budget left to run inline#2:
    assert_eq!(log[1].outcome, ScriptOutcome::Ran);

    // Tab close / destroy_view stays completely responsive
    engine.destroy_view(view).expect("destroy_view / tab close must succeed promptly");
}
