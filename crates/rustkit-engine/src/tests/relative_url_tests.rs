use super::*;

// ---- relative resource URLs (live session, 2026-08-06) ----
//
// Wikipedia painted no images and emitted 1120 `Invalid URL for image`
// warnings in one session. The loader resolves and caches under the
// ABSOLUTE url; layout and paint used the raw attribute. Cached under
// https://www.wikipedia.org/portal/img/logo.png, looked up under
// portal/img/logo.png — a miss every time, plus a parse failure per
// image PER FRAME.

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_relative_image_src_reaches_the_display_list_absolute() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("view");

    // Exactly Wikipedia's shape, including the CSS background that takes
    // a separate path through the parser (which has no base in scope).
    engine
        .load_html(
            id,
            r#"<html><body>
                 <img src="portal/wikipedia.org/assets/img/Wikipedia-logo-v2.png">
                 <div style="background-image: url(portal/wikipedia.org/assets/img/sprite.svg); width:10px; height:10px"></div>
               </body></html>"#,
        )
        .expect("load_html");

    // load_html sets the base to about:blank, which is correct for inline
    // content and useless here. Put the view in the state a real
    // navigation leaves it in — document plus document URL — then rebuild.
    {
        let view = engine.views.get_mut(&id).expect("view");
        view.url = Some(Url::parse("https://www.wikipedia.org/").unwrap());
    }
    engine.relayout(id).expect("relayout");

    let dl = engine
        .views
        .get(&id)
        .unwrap()
        .display_list
        .as_ref()
        .expect("display list");

    let urls: Vec<&str> = dl
        .commands
        .iter()
        .filter_map(|c| match c {
            rustkit_layout::DisplayCommand::Image { url, .. }
            | rustkit_layout::DisplayCommand::BackgroundImage { url, .. } => {
                Some(url.as_str())
            }
            _ => None,
        })
        .collect();

    assert!(!urls.is_empty(), "precondition: the page must emit image commands");
    for u in &urls {
        assert!(
            Url::parse(u).is_ok(),
            "every image URL reaching paint must parse; got {u:?} — a relative \
             key here is both a cache miss and a per-frame warning"
        );
        assert!(
            u.starts_with("https://www.wikipedia.org/portal/"),
            "must resolve against the document base, got {u:?}"
        );
    }
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn an_absolute_src_is_left_alone() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("view");
    {
        let view = engine.views.get_mut(&id).expect("view");
        view.url = Some(Url::parse("https://example.com/a/b").unwrap());
    }
    assert_eq!(
        engine
            .resolve_resource_url_in(id, "https://cdn.example.net/x.png")
            .map(|u| u.to_string())
            .as_deref(),
        Some("https://cdn.example.net/x.png")
    );
    // Root-relative resolves against the ORIGIN, not the directory.
    assert_eq!(
        engine
            .resolve_resource_url_in(id, "/x.png")
            .map(|u| u.to_string())
            .as_deref(),
        Some("https://example.com/x.png")
    );
}
