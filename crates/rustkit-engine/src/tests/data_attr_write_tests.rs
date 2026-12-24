//! CNN-REPLAY-30S: a `data-*` attribute write that no rule reads changes no style, so a read after
//! it forces no build. cnn's script marks each of 137 article links with `data-zion-processed`
//! and then reads the link's `innerText`; every write forced a whole-page build (~120 ms each,
//! 16 s of the replay). A rule that reads the attribute (`[data-p]`), or `attr()` in a value, keeps
//! the build.

use super::*;

fn engine_with(page: &str) -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 200 }).expect("view");
    engine.load_html(view, page).expect("load_html");
    (engine, view)
}

fn read(engine: &mut Engine, view: EngineViewId, expr: &str) -> String {
    let value = engine.execute_script(view, &format!("String({expr})")).unwrap();
    value.strip_prefix("String(\"").and_then(|v| v.strip_suffix("\")")).unwrap_or(&value).to_string()
}

fn forced(engine: &Engine, view: EngineViewId) -> u64 {
    engine.relayout_stats(view).unwrap().forced_layouts
}

/// Five links; an `@container` rule makes a style read lay out, as on cnn.
fn page(css: &str) -> String {
    format!(
        "<html><head><style>body{{margin:0}} main{{container-type:inline-size}} @container (min-width: 10px) {{ a {{ color: red }} }} {css}</style></head>\
         <body><main>{}</main></body></html>",
        (0..5).map(|i| format!("<a href='#{i}'>link <span>{i}</span></a> ")).collect::<String>()
    )
}

const LOOP: &str = "var out = []; document.querySelectorAll('a').forEach(function (a) { \
    a.setAttribute('data-p', '1'); out.push(a.innerText); }); window.__t = out.join('|');";

#[test]
fn unread_data_writes_reuse_the_published_frame() {
    let (mut engine, view) = engine_with(&page(""));
    let before = engine.views[&view].frame_generation;
    let layouts = engine.relayout_stats(view).unwrap().relayouts;
    engine.execute_script(view, LOOP).unwrap();
    assert_eq!(engine.relayout_stats(view).unwrap().relayouts, layouts);
    assert_eq!(engine.views[&view].frame_generation, before);
    assert_eq!(read(&mut engine, view, "document.querySelector('a').dataset.p"), "1");
}

#[test]
fn plain_inline_style_keeps_metadata_off_the_layout_path() {
    for (style, css, changes_layout) in [
        ("height:25px", "", false),
        ("height:25px", "[aria-label=seen] {width:42px}", true),
        ("--text:attr(data-step)", "", true),
    ] {
        let (mut engine, view) = engine_with(&format!("<style>{css}</style><div id=t style='{style}'>x</div>"));
        let before = engine.views[&view].frame_generation;
        engine.execute_script(view,
            "var t=document.getElementById('t'); t.dataset.step='1'; t.setAttribute('aria-label','seen');").unwrap();
        assert_eq!(engine.views[&view].frame_generation != before, changes_layout, "{css} {style}");
        if !css.is_empty() {
            assert_eq!(read(&mut engine, view, "t.offsetWidth"), "42");
        }
    }
}

#[test]
fn aria_geometry_reads_respect_css_dependencies() {
    for (css, expected) in [("", "40"), ("[aria-label=wide]{width:90px}", "90")] {
        let (mut engine, view) = engine_with(&format!(
            "<style>div{{width:40px}}{css}</style><div id=t style='height:10px'></div>"));
        let before = forced(&engine, view);
        let width = read(&mut engine, view,
            "(document.getElementById('t').setAttribute('aria-label','wide'), document.getElementById('t').offsetWidth)");
        assert_eq!(width, expected);
        assert_eq!(forced(&engine, view) > before, !css.is_empty());
        assert_eq!(read(&mut engine, view, "document.getElementById('t').getBoundingClientRect().width"), expected);
        assert_eq!(forced(&engine, view) > before, !css.is_empty());
    }
}

#[test]
fn an_unread_write_still_delivers_observers() {
    let (mut engine, view) = engine_with("<div id=t>hello</div>");
    let before = engine.views[&view].frame_generation;
    engine.execute_script(view, "
        var t = document.getElementById('t'), reported = false;
        new ResizeObserver(function () { reported = true; }).observe(t);
        t.setAttribute('data-tick', '1');
    ").unwrap();
    assert_eq!(engine.views[&view].frame_generation, before);
    assert_eq!(read(&mut engine, view, "reported"), "true");
}

#[test]
fn unread_writes_do_not_swallow_other_changes() {
    for action in [
        "t.innerHTML = '<b>new content</b>'; void t.offsetHeight;",
        "t.style.backgroundColor = 'blue';",
        "document.getElementById('s').scrollTop = 40;",
        "document.getElementById('c').getContext('2d').fillRect(0, 0, 20, 20);",
    ] {
        let (mut engine, view) = engine_with(
            "<div id=s style='height:50px;overflow:auto'><div style='height:500px'></div></div>
             <canvas id=c width=50 height=50></canvas><p id=t>old</p>"
        );
        let before = engine.views[&view].frame_generation;
        engine.execute_script(view, &format!(
            "var t = document.getElementById('t'); {action} t.setAttribute('data-tick', '1');"
        )).unwrap();
        assert!(engine.views[&view].frame_generation > before, "{action}");
    }
}

#[test]
fn a_data_attribute_no_rule_reads_forces_no_build() {
    let (mut engine, view) = engine_with(&page(""));
    let before = forced(&engine, view);
    engine.execute_script(view, LOOP).unwrap();
    assert_eq!(read(&mut engine, view, "window.__t"), "link 0|link 1|link 2|link 3|link 4");
    assert_eq!(forced(&engine, view) - before, 0, "no rule reads data-p");
}

#[test]
fn a_data_attribute_a_selector_reads_still_builds() {
    let (mut engine, view) = engine_with(&page("a[data-p] span { display: none }"));
    let before = forced(&engine, view);
    engine.execute_script(view, LOOP).unwrap();
    let text = read(&mut engine, view, "window.__t");
    assert!(!text.contains(char::is_numeric), "the spans are hidden: {text}");
    assert!(forced(&engine, view) - before > 0);
}

/// `attr()` reads an attribute no selector names: `attr(data-p)` keeps the build, `attr()` of
/// another name does not (cnn's ad slots use `attr(data-ad-label-text, ..)`).
#[test]
fn a_data_attribute_an_attr_function_reads_still_builds() {
    for (css, builds) in [
        ("a::after { content: attr(data-p) }", true),
        ("a::after { content: attr(data-other, 'x') }", false),
        ("a::after { content: attr( DATA-P ) }", true),
    ] {
        let (mut engine, view) = engine_with(&page(css));
        let before = forced(&engine, view);
        engine.execute_script(view, LOOP).unwrap();
        assert_eq!(forced(&engine, view) - before > 0, builds, "{css}");
    }
}
