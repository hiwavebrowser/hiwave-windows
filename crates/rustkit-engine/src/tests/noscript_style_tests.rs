use super::*;

fn painted_by(mut engine: Engine, html: &str) -> String {
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 300 })
        .expect("view");
    engine.load_html(view, html).expect("load");
    let list = engine.views[&view].display_list.as_ref().expect("display list");
    list.commands
        .iter()
        .filter_map(|cmd| match cmd {
            rustkit_layout::DisplayCommand::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn painted(html: &str) -> String {
    painted_by(Engine::new(EngineConfig::default()).expect("engine"), html)
}

#[test]
fn a_style_in_a_head_noscript_is_not_a_sheet_when_scripting_is_on() {
    let text = painted(concat!(
        "<html><head><noscript><style>div,p{display:none}</style></noscript></head>",
        "<body><div><p>shown</p></div></body></html>",
    ));
    assert_eq!(text, "shown");
}

#[test]
fn a_style_in_a_body_noscript_is_not_a_sheet_when_scripting_is_on() {
    let text = painted(concat!(
        "<html><body><noscript><style>div,p{display:none}</style></noscript>",
        "<div><p>shown</p></div></body></html>",
    ));
    assert_eq!(text, "shown");
}

#[test]
fn a_style_nested_deeper_in_a_noscript_is_not_a_sheet_either() {
    let text = painted(concat!(
        "<html><body><noscript><div><style>p{display:none}</style></div></noscript>",
        "<p>shown</p></body></html>",
    ));
    assert_eq!(text, "shown");
}

#[test]
fn a_style_outside_a_noscript_still_applies() {
    let text = painted(concat!(
        "<html><head><noscript><style>p{display:none}</style></noscript>",
        "<style>.gone{display:none}</style></head>",
        "<body><p>shown</p><div class=gone>gone</div></body></html>",
    ));
    assert_eq!(text, "shown");
}

#[test]
fn a_noscript_style_is_a_sheet_when_scripting_is_off() {
    let engine = EngineBuilder::new().javascript_enabled(false).build().expect("engine");
    let text = painted_by(
        engine,
        concat!(
            "<html><head><noscript><style>.gone{display:none}</style></noscript></head>",
            "<body><p>shown</p><div class=gone>gone</div></body></html>",
        ),
    );
    assert_eq!(text, "shown");
}

fn sheet_links(engine: &Engine, html: &str) -> Vec<String> {
    let document = Document::parse_html(html).expect("parse");
    let base = Url::parse("https://example.test/").expect("url");
    engine
        .discover_external_stylesheets(&document, Some(&base))
        .iter()
        .map(|u| u.path().to_string())
        .collect()
}

const LINKS: &str = concat!(
    "<html><head><link rel=stylesheet href=/a.css>",
    "<noscript><link rel=stylesheet href=/noscript.css></noscript></head>",
    "<body><noscript><link rel=stylesheet href=/body.css></noscript></body></html>",
);

#[test]
fn a_stylesheet_link_in_a_noscript_is_not_fetched_when_scripting_is_on() {
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    assert_eq!(sheet_links(&engine, LINKS), ["/a.css"]);
}

#[test]
fn a_stylesheet_link_in_a_noscript_is_fetched_when_scripting_is_off() {
    let engine = EngineBuilder::new().javascript_enabled(false).build().expect("engine");
    assert_eq!(sheet_links(&engine, LINKS), ["/a.css", "/noscript.css", "/body.css"]);
}
