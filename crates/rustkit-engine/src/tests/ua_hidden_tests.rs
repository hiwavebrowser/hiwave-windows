use super::*;

fn painted(html: &str) -> String {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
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

#[test]
fn hidden_closed_dialogs_closed_popovers_and_templates_are_not_painted() {
    let text = painted(concat!(
        "<html><body><p>shown</p><div hidden>attr</div><dialog>closed</dialog>",
        "<div popover=auto>auto</div><div popover>bare</div>",
        "<template><p>template</p></template></body></html>",
    ));
    assert_eq!(text, "shown");
}

#[test]
fn an_open_dialog_is_painted() {
    assert_eq!(painted("<html><body><dialog open>open</dialog></body></html>"), "open");
}

#[test]
fn an_author_display_overrides_the_ua_hidden_rule() {
    let text = painted(concat!(
        "<html><head><style>.show{display:block}</style></head>",
        "<body><div hidden class=show>author</div></body></html>",
    ));
    assert_eq!(text, "author");
}
