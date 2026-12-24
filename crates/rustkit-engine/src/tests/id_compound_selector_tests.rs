use super::*;

/// The text left painted after `css` hides what it matches.
fn painted(css: &str, body: &str) -> String {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 300 })
        .expect("view");
    let html = format!("<html><head><style>{css}</style></head><body>{body}</body></html>");
    engine.load_html(view, &html).expect("load");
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

const BODY: &str = "<p id=a class=x data-k=1>one</p><p id=b class=y>two</p>";

#[test]
fn an_id_followed_by_a_class_matches() {
    assert_eq!(painted("#a.x{display:none}", BODY), "two");
    assert_eq!(painted("#a.y{display:none}", BODY), "one two");
    assert_eq!(painted("p#a.x{display:none}", BODY), "two");
}

#[test]
fn an_id_followed_by_an_attribute_or_pseudo_class_matches() {
    assert_eq!(painted("#a[data-k]{display:none}", BODY), "two");
    assert_eq!(painted("#b[data-k]{display:none}", BODY), "one two");
    assert_eq!(painted("#a:first-child{display:none}", BODY), "two");
    assert_eq!(painted("#b:first-child{display:none}", BODY), "one two");
}

#[test]
fn an_id_compound_matches_inside_is_and_not() {
    assert_eq!(painted(":is(#a.x){display:none}", BODY), "two");
    assert_eq!(painted("p:not(#a.x){display:none}", BODY), "one");
}

#[test]
fn a_bare_and_an_escaped_id_still_match_whole() {
    assert_eq!(painted("#b{display:none}", BODY), "one");
    assert_eq!(
        painted(r"#a\:b{display:none}", "<p id=a:b>one</p><p>two</p>"),
        "two"
    );
}
