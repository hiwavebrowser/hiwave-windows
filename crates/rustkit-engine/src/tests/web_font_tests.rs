use super::*;

const AHEM: &[u8] = include_bytes!("../../../rustkit-text/tests/fixtures/Ahem.ttf");

fn ahem_data_uri() -> String {
    use base64::Engine as _;
    format!(
        "data:font/ttf;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(AHEM)
    )
}

#[test]
fn a_remote_document_never_reads_the_local_filesystem() {
    let http = Url::parse("https://example.com/page.html").unwrap();
    assert!(matches!(
        resolve_font_source(Some(&http), "file:///etc/hosts"),
        FontSource::Blocked(_)
    ));
    assert!(matches!(
        resolve_font_source(Some(&http), "/fonts/a.ttf"),
        FontSource::Remote(u) if u.as_str() == "https://example.com/fonts/a.ttf"
    ));
    assert!(matches!(
        resolve_font_source(Some(&http), "../x.woff2"),
        FontSource::Remote(_)
    ));
}

#[test]
fn a_local_document_may_read_local_font_files() {
    // about:blank is what load_html uses; parity-capture and the WPT
    // runner hand us absolute paths that way (staged from /fonts/...).
    let about = Url::parse("about:blank").unwrap();
    // An absolute path is absolute on the platform under test:
    // `/tmp/Ahem.ttf` has no drive letter and is relative on Windows.
    #[cfg(not(windows))]
    let staged = "/tmp/Ahem.ttf";
    #[cfg(windows)]
    let staged = r"C:\tmp\Ahem.ttf";
    assert!(matches!(
        resolve_font_source(Some(&about), staged),
        FontSource::File(p) if p == std::path::Path::new(staged)
    ));
    assert!(matches!(
        resolve_font_source(Some(&about), "fonts/Ahem.ttf"),
        FontSource::Blocked(_)
    ), "a relative path has nothing to resolve against for inline content");
    // A file: document resolves relative sources against its own
    // directory. The URL must be a valid local path on the platform
    // under test: `file:///srv/...` has no drive letter, and
    // Url::to_file_path() rightly refuses it on Windows.
    #[cfg(not(windows))]
    let (file, expected) = (
        Url::parse("file:///srv/site/index.html").unwrap(),
        std::path::PathBuf::from("/srv/site/fonts/Ahem.ttf"),
    );
    #[cfg(windows)]
    let (file, expected) = (
        Url::parse("file:///C:/srv/site/index.html").unwrap(),
        std::path::PathBuf::from(r"C:\srv\site\fonts\Ahem.ttf"),
    );
    assert!(matches!(
        resolve_font_source(Some(&file), "fonts/Ahem.ttf"),
        FontSource::File(p) if p == expected
    ));
}

#[test]
fn data_uris_decode_in_both_encodings() {
    assert_eq!(
        decode_data_url("data:font/ttf;base64,AAEC").as_deref(),
        Some(&[0u8, 1, 2][..])
    );
    assert_eq!(
        decode_data_url("data:,%00%01x").as_deref(),
        Some(&[0u8, 1, b'x'][..])
    );
    assert!(decode_data_url("data:font/ttf;base64,!!!").is_none());
    assert!(matches!(
        resolve_font_source(None, &ahem_data_uri()),
        FontSource::Data(b) if b == AHEM
    ));
}

/// Fetch serializes a data: URL without its fragment, so the fragment is
/// not part of the payload — the rule `rustkit_net::decode_data_url`
/// already follows (#712).
#[test]
fn a_data_uri_fragment_is_not_part_of_the_payload() {
    assert_eq!(
        decode_data_url("data:font/ttf;base64,AAEC#ignored").as_deref(),
        Some(&[0u8, 1, 2][..])
    );
    assert_eq!(
        decode_data_url("data:,%00%01x#tail").as_deref(),
        Some(&[0u8, 1, b'x'][..])
    );
    assert_eq!(
        decode_data_url("data:text/plain,a%23b#c").as_deref(),
        Some(b"a#b".as_slice())
    );
    assert!(matches!(
        resolve_font_source(None, "data:font/ttf;base64,AAEC#frag"),
        FontSource::Data(b) if b.as_ref() == [0u8, 1, 2]
    ));
}

/// The laid-out advance of the probe text run "XXXX".
fn widest_inline_block(b: &LayoutBox, out: &mut f32) {
    if matches!(&b.box_type, BoxType::Text(t) if t.trim() == "XXXX") {
        *out = out.max(b.dimensions.content.width);
    }
    for c in &b.children {
        widest_inline_block(c, out);
    }
}

fn probe_width(engine: &Engine, html: &str) -> f32 {
    let document = Rc::new(Document::parse_html(html).expect("parse"));
    // The path load_html takes, minus the view: rules out of the sheets,
    // local sources into the opaque partition, partition installed.
    let rules: Vec<rustkit_css::FontFaceRule> = engine
        .extract_stylesheets(&document)
        .iter()
        .flat_map(|s| s.font_face_rules())
        .collect();
    engine.load_local_web_fonts_from(None, &rules);
    engine.lctx.install_web_fonts_for(&rustkit_layout::TopLevelSite::opaque());
    let mut layout = engine.build_layout_from_document(&document, &[]);
    let containing_block = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 600.0),
        ..Default::default()
    };
    layout.layout(&containing_block);
    let mut w = 0.0f32;
    widest_inline_block(&layout, &mut w);
    w
}

/// An engine plus a lock held for the whole test. `install_web_fonts_for`
/// writes process-global font state, so a test installing
/// `EngineTestAhem` could land between another test's no-@font-face
/// control and its measurement (seen n64: the control read Ahem's 100px
/// in two of three full-suite runs once one more Engine test existed).
struct LockedEngine {
    engine: Engine,
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl std::ops::Deref for LockedEngine {
    type Target = Engine;
    fn deref(&self) -> &Engine {
        &self.engine
    }
}

static WEB_FONT_STATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn test_engine() -> Option<LockedEngine> {
    // GPU guard first, then the web-font lock, always in that order. The
    // guard stays with this thread after the engine is dropped, so a test
    // that asks for a second engine would otherwise hold the guard and
    // wait for the lock while a neighbour holds the lock and waits for
    // the guard.
    crate::test_gpu::hold_for_this_test();
    let guard = WEB_FONT_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let compositor = match crate::test_compositor() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Skipping test: GPU not available ({:?})", e);
            return None;
        }
    };
    let (event_tx, event_rx) = tokio::sync::mpsc::unbounded_channel();
    let engine = Engine {
        live_timer_cap: MAX_LIVE_TIMER_CALLBACKS,
        config: EngineConfig::default(),
        views: HashMap::new(),
        presenter: Some(Presenter::layout_only(compositor)),
        page_commits: HashMap::new(),
        media_backend: None,
        dialogs: Rc::default(),
        nav_seq: Arc::new(AtomicU64::new(0)),
        host_reentry_override: None,
        clipboard: MemoryClipboard::shared(),
        clipboard_readers: Default::default(),
        loader: Arc::new(ResourceLoader::new(LoaderConfig::default()).expect("loader")),
        event_tx,
        event_rx: Some(event_rx),
        lctx: Rc::new(layout_ctx::LayoutCtx::default()),
    };
    Some(LockedEngine {
        engine,
        _guard: guard,
    })
}

#[test]
#[cfg(target_os = "macos")]
fn line_break_anywhere_fills_the_line_even_under_keep_all() {
    // WPT line-break-anywhere-004: "XX XXX" in a 4ch Ahem box with
    // `word-break: keep-all; line-break: anywhere` must render as
    // "XX X" / "XX" — the line is filled to the last character that
    // fits. Mapping `line-break: anywhere` onto overflow-wrap's
    // emergency arm gave "XX" / "XXX": "XXX" fits a line by itself, so
    // no emergency ever fired and the space was the only opportunity.
    let Some(engine) = test_engine() else { return };
    let html = format!(
        r#"<!DOCTYPE html><html><head><style>
        @font-face {{ font-family: "EngineTestAhem"; src: url({}); }}
        #probe {{ font-family: EngineTestAhem; font-size: 25px; line-height: 1;
                  width: 100px; word-break: keep-all; line-break: anywhere; }}
        </style></head><body><div id="probe">XX XXX</div></body></html>"#,
        ahem_data_uri()
    );
    let document = Rc::new(Document::parse_html(&html).expect("parse"));
    let rules: Vec<rustkit_css::FontFaceRule> = engine
        .extract_stylesheets(&document)
        .iter()
        .flat_map(|s| s.font_face_rules())
        .collect();
    engine.load_local_web_fonts_from(None, &rules);
    engine.lctx.install_web_fonts_for(&rustkit_layout::TopLevelSite::opaque());
    let mut layout = engine.build_layout_from_document(&document, &[]);
    layout.layout(&Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 600.0),
        ..Default::default()
    });

    fn lines_of(b: &LayoutBox, out: &mut Vec<Vec<String>>) {
        if let Some(lines) = &b.text_lines {
            out.push(lines.iter().map(|l| l.text.trim_end().to_string()).collect());
        }
        for c in &b.children {
            lines_of(c, out);
        }
    }
    let mut found = Vec::new();
    lines_of(&layout, &mut found);
    let probe = found
        .iter()
        .find(|ls| ls.concat().replace(' ', "").starts_with("XXXXX"))
        .cloned()
        .unwrap_or_default();
    assert_eq!(
        probe,
        vec!["XX X".to_string(), "XX".to_string()],
        "line-break: anywhere must fill the first line (all line records: {found:?})"
    );
}

#[test]
fn preserved_white_space_keeps_its_edge_spaces_through_box_assembly() {
    // css-text §4.1.1: under pre/pre-wrap every space renders. The
    // child-assembly post-pass stripped edge spaces regardless of
    // white-space, so " XX" in a pre-wrap box lost its leading space
    // (WPT word-break-break-all-011: the first line of " <br>X<br>X" is
    // a space-only line, and it vanished).
    let Some(engine) = test_engine() else { return };
    let html = r#"<!DOCTYPE html><html><body>
        <div id="a" style="white-space: pre-wrap"> XX </div>
        <div id="b" style="white-space: pre"> </div>
        <div id="c"> XX </div>
        <div id="d" style="white-space: break-spaces"> Z </div>
        <div id="e">  a&nbsp; b &nbsp;</div>
    </body></html>"#;
    let document = Rc::new(Document::parse_html(html).expect("parse"));
    let layout = engine.build_layout_from_document(&document, &[]);

    fn texts(b: &LayoutBox, out: &mut Vec<String>) {
        if let BoxType::Text(t) = &b.box_type {
            out.push(t.clone());
        }
        for c in &b.children {
            texts(c, out);
        }
    }
    let mut found = Vec::new();
    texts(&layout, &mut found);
    assert_eq!(
        found,
        vec![
            " XX ".to_string(),
            " ".to_string(),
            "XX".to_string(),
            " Z ".to_string(),
            // nbsp is content: it neither collapses nor gets trimmed at
            // the edges; the collapsible spaces around it still do.
            "a\u{a0} b \u{a0}".to_string(),
        ],
        "pre-wrap keeps both edge spaces, pre keeps a space-only run, normal collapses, \
         break-spaces (previously unparsed) preserves, nbsp survives collapsing"
    );
}

#[test]
fn inherited_text_properties_reach_inline_children() {
    // css-text-3: white-space, word-break, overflow-wrap, line-break and
    // text-transform inherit. The element cascade seeded font/color/
    // spacing/text-align from the parent and stopped there, so a
    // `<span>` inside a nowrap block was `normal` — and its TEXT copied
    // `normal` from the span. Pins the element AND its text box.
    let Some(engine) = test_engine() else { return };
    let html = r#"<!DOCTYPE html><html><body>
        <div style="white-space: nowrap; word-break: break-all; overflow-wrap: anywhere; line-break: anywhere; text-transform: uppercase"><span>a b</span></div>
        <div style="white-space: nowrap"><span style="white-space: normal">a b</span></div>
    </body></html>"#;
    let document = Rc::new(Document::parse_html(html).expect("parse"));
    let layout = engine.build_layout_from_document(&document, &[]);

    fn spans<'a>(b: &'a LayoutBox, out: &mut Vec<&'a LayoutBox>) {
        if b.identity.as_ref().map(|id| id.tag == "span").unwrap_or(false) {
            out.push(b);
        }
        for c in &b.children {
            spans(c, out);
        }
    }
    let mut found = Vec::new();
    spans(&layout, &mut found);
    assert_eq!(found.len(), 2, "two spans");

    let s = &found[0].style;
    assert_eq!(s.white_space, rustkit_css::WhiteSpace::Nowrap);
    assert_eq!(s.word_break, rustkit_css::WordBreak::BreakAll);
    assert_eq!(s.overflow_wrap, rustkit_css::OverflowWrap::Anywhere);
    assert_eq!(s.line_break, rustkit_css::LineBreak::Anywhere);
    assert_eq!(s.text_transform, rustkit_css::TextTransform::Uppercase);
    let text = found[0]
        .children
        .iter()
        .find(|c| matches!(c.box_type, BoxType::Text(_)))
        .expect("span text box");
    assert_eq!(text.style.white_space, rustkit_css::WhiteSpace::Nowrap, "the text inside inherits via the span");
    assert_eq!(text.style.text_transform, rustkit_css::TextTransform::Uppercase);

    // An author value on the child still wins over the inherited one.
    assert_eq!(found[1].style.white_space, rustkit_css::WhiteSpace::Normal);
}

#[test]
fn text_overflow_parses_and_is_not_inherited() {
    // css-overflow-3 §5.1: `text-overflow` was unparsed (every value fell
    // through), so the chrome's `.tab-title { text-overflow: ellipsis }`
    // family never reached paint. The property is NOT inherited — the
    // block owns its line boxes — so the span inside stays `clip`.
    let Some(engine) = test_engine() else { return };
    let html = r#"<!DOCTYPE html><html><body>
        <div style="text-overflow: ellipsis; overflow: hidden; white-space: nowrap"><span>XX</span></div>
        <div style="text-overflow: clip">XX</div>
        <div style="text-overflow: ELLIPSIS">XX</div>
    </body></html>"#;
    let document = Rc::new(Document::parse_html(html).expect("parse"));
    let layout = engine.build_layout_from_document(&document, &[]);

    fn collect(b: &LayoutBox, out: &mut Vec<(String, rustkit_css::TextOverflow)>) {
        if let Some(id) = &b.identity {
            if id.tag == "div" || id.tag == "span" {
                out.push((id.tag.clone(), b.style.text_overflow));
            }
        }
        for c in &b.children {
            collect(c, out);
        }
    }
    let mut found = Vec::new();
    collect(&layout, &mut found);
    assert_eq!(
        found,
        vec![
            ("div".to_string(), rustkit_css::TextOverflow::Ellipsis),
            ("span".to_string(), rustkit_css::TextOverflow::Clip),
            ("div".to_string(), rustkit_css::TextOverflow::Clip),
            ("div".to_string(), rustkit_css::TextOverflow::Ellipsis),
        ],
        "ellipsis parses (case-insensitively), clip is the initial value, the span does not inherit"
    );
}

#[test]
fn br_is_a_forced_line_break_and_an_empty_br_line_has_height() {
    // `<br>` was an empty inline with no content children, so the tree
    // builder dropped it: "a<br>b" laid out on ONE line on every page.
    // It only ever "worked" where the preceding text happened to fill
    // the container exactly (the WPT .red overlay idiom).
    let Some(engine) = test_engine() else { return };
    let html = r#"<!DOCTYPE html><html><body>
        <div id="a" style="width: 400px; font-size: 16px; line-height: 20px">ab<br>cd</div>
        <div id="b" style="width: 400px; font-size: 16px; line-height: 20px">x<br><br>y</div>
        <div id="c" style="width: 400px; white-space: pre; font-size: 16px; line-height: 20px">p<br>q</div>
    </body></html>"#;
    let document = Rc::new(Document::parse_html(html).expect("parse"));
    let mut layout = engine.build_layout_from_document(&document, &[]);
    layout.layout(&Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 600.0),
        ..Default::default()
    });

    fn text_y(b: &LayoutBox, out: &mut Vec<(String, f32)>) {
        if let BoxType::Text(t) = &b.box_type {
            out.push((t.clone(), b.dimensions.content.y));
        }
        for c in &b.children {
            text_y(c, out);
        }
    }
    let mut ys = Vec::new();
    text_y(&layout, &mut ys);
    let y = |s: &str| {
        ys.iter()
            .find(|(t, _)| t == s)
            .map(|(_, y)| *y)
            .unwrap_or_else(|| panic!("no text run {s:?} in {ys:?}"))
    };
    assert!(
        (y("cd") - y("ab") - 20.0).abs() < 0.5,
        "cd must sit one 20px line below ab: ab@{} cd@{}",
        y("ab"),
        y("cd")
    );
    assert!(
        (y("y") - y("x") - 40.0).abs() < 0.5,
        "<br><br> must leave one EMPTY 20px line between x and y: x@{} y@{}",
        y("x"),
        y("y")
    );
    assert!(
        (y("q") - y("p") - 20.0).abs() < 0.5,
        "a br breaks under white-space: pre too: p@{} q@{}",
        y("p"),
        y("q")
    );
}

#[test]
fn webkit_line_clamp_cuts_a_vertical_webkit_box_after_n_lines() {
    // `display: -webkit-box; -webkit-box-orient: vertical;
    // -webkit-line-clamp: N` was dropped (display unparsed), so every
    // clamped title card showed all its lines. Chrome sizes the box to
    // its first N line boxes; the rest overflow (and `overflow: hidden`
    // hides them). Any one of the three missing: no clamp.
    let Some(engine) = test_engine() else { return };
    let clamp = "display: -webkit-box; -webkit-box-orient: vertical; overflow: hidden";
    let lines = "one<br>two<br>three<br>four<br>five<br>six";
    let html = format!(
        r#"<!DOCTYPE html><html><body style="margin: 0; font: 20px/25px monospace">
        <div id="a" style="{clamp}; -webkit-line-clamp: 2">{lines}</div>
        <div id="b" style="{clamp}; -webkit-line-clamp: none">{lines}</div>
        <div id="c" style="display: -webkit-box; -webkit-line-clamp: 2; overflow: hidden">{lines}</div>
        <div id="d" style="{clamp}; -webkit-line-clamp: 3">one <span>two</span><br>three</div>
        <div id="e" style="-webkit-line-clamp: 1; {clamp}; display: block">{lines}</div>
        <div id="f" style="{clamp}; -webkit-line-clamp: 3">one<br>two<br>three<br>four</div>
    </body></html>"#
    );
    let document = Rc::new(Document::parse_html(&html).expect("parse"));
    let mut layout = engine.build_layout_from_document(&document, &[]);
    layout.layout(&Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 600.0),
        ..Default::default()
    });

    fn heights(b: &LayoutBox, out: &mut Vec<(String, f32, rustkit_css::Display)>) {
        if let Some(id) = b
            .identity
            .as_ref()
            .and_then(|i| i.selector.strip_prefix('#'))
        {
            out.push((id.to_string(), b.dimensions.content.height, b.style.display));
        }
        for c in &b.children {
            heights(c, out);
        }
    }
    let mut found = Vec::new();
    heights(&layout, &mut found);
    let h = |id: &str| {
        found
            .iter()
            .find(|(i, ..)| i == id)
            .map(|(_, h, d)| (*h, *d))
            .unwrap_or_else(|| panic!("no #{id} in {found:?}"))
    };
    use rustkit_css::Display;
    assert_eq!(h("a"), (50.0, Display::Block), "clamped to 2 of 6 lines");
    assert_eq!(h("b").0, 150.0, "line-clamp: none");
    assert_eq!(h("c").0, 150.0, "no -webkit-box-orient: vertical");
    assert_eq!(h("d").0, 50.0, "fewer lines than the clamp: natural height");
    assert_eq!(
        h("e").0,
        150.0,
        "a later display: block drops the -webkit-box"
    );
    assert_eq!(h("f").0, 75.0, "clamped to 3 of 4 lines");
}

#[test]
fn object_position_parses_keywords_percentages_and_lengths() {
    assert_eq!(parse_object_position("center"), ((0.5, 0.5), (0.0, 0.0)));
    assert_eq!(parse_object_position("left top"), ((0.0, 0.0), (0.0, 0.0)));
    assert_eq!(parse_object_position("top"), ((0.5, 0.0), (0.0, 0.0)));
    assert_eq!(parse_object_position("RIGHT bottom"), ((1.0, 1.0), (0.0, 0.0)));
    assert_eq!(parse_object_position("25% 75%"), ((0.25, 0.75), (0.0, 0.0)));
    assert_eq!(parse_object_position("10px 20px"), ((0.0, 0.0), (10.0, 20.0)));
    assert_eq!(
        parse_object_position("right 10px top 5px"),
        ((1.0, 0.0), (-10.0, 5.0))
    );
}

#[test]
fn object_fit_reaches_the_computed_style() {
    // Paint honoured every keyword, but no declaration ever set it:
    // `object-fit: cover` thumbnails painted stretched.
    let Some(engine) = test_engine() else { return };
    let html = r#"<!DOCTYPE html><html><head><style>
        .c { object-fit: cover } .n { object-fit: contain; object-fit: bogus }
    </style></head><body>
        <div class="c">a</div>
        <div class="n">b</div>
        <div style="object-fit: SCALE-DOWN">c</div>
        <div>d</div>
    </body></html>"#;
    let document = Rc::new(Document::parse_html(html).expect("parse"));
    let layout = engine.build_layout_from_document(&document, &[]);
    fn fit_around(b: &LayoutBox, text: &str) -> Option<String> {
        if b.children
            .iter()
            .any(|c| matches!(&c.box_type, BoxType::Text(t) if t.trim() == text))
        {
            return Some(b.style.object_fit.clone());
        }
        b.children.iter().find_map(|c| fit_around(c, text))
    }
    assert_eq!(fit_around(&layout, "a").as_deref(), Some("cover"));
    assert_eq!(fit_around(&layout, "b").as_deref(), Some("contain"), "an invalid value is ignored");
    assert_eq!(fit_around(&layout, "c").as_deref(), Some("scale-down"));
    assert_ne!(fit_around(&layout, "d").as_deref(), Some("cover"));
}

#[test]
fn the_font_shorthand_sets_every_longhand_it_names() {
    assert_eq!(
        split_font_shorthand("italic bold 20px/1.5 'Foo Bar', serif"),
        Some(FontShorthand {
            prefix: vec!["italic".into(), "bold".into()],
            size: "20px".into(),
            line_height: Some("1.5".into()),
            family: "'Foo Bar', serif".into(),
        })
    );
    assert_eq!(
        split_font_shorthand("20px/1 Ahem").map(|p| (p.size, p.line_height, p.family)),
        Some(("20px".into(), Some("1".into()), "Ahem".into()))
    );
    assert_eq!(
        split_font_shorthand("large Georgia").map(|p| p.size),
        Some("18px".into())
    );
    assert_eq!(split_font_shorthand("menu"), None, "system fonts are not parsed");
    assert_eq!(split_font_shorthand("20px"), None, "a size with no family is invalid");

    let Some(engine) = test_engine() else { return };
    let html = r#"<!DOCTYPE html><html><body>
        <p style="font-weight: 700; line-height: 3; font: italic 20px/1.5 Ahem, serif">x</p>
    </body></html>"#;
    let document = Rc::new(Document::parse_html(html).expect("parse"));
    let layout = engine.build_layout_from_document(&document, &[]);
    fn style_of_x(b: &LayoutBox) -> Option<ComputedStyle> {
        if matches!(&b.box_type, BoxType::Text(t) if t == "x") {
            return Some((*b.style).clone());
        }
        b.children.iter().find_map(style_of_x)
    }
    let s = style_of_x(&layout).expect("text run");
    assert_eq!(s.font_size, rustkit_css::Length::Px(20.0));
    assert_eq!(s.line_height, rustkit_css::LineHeight::Number(1.5));
    assert_eq!(s.font_style, rustkit_css::FontStyle::Italic);
    assert_eq!(s.font_family, "Ahem, serif");
    assert_eq!(
        s.font_weight,
        rustkit_css::FontWeight(400),
        "the shorthand resets an earlier font-weight it does not name"
    );
}

#[test]
fn escaped_class_and_id_selectors_match_the_literal_names() {
    // Tailwind names: `.sm\:text-lg` read as class `sm\` + unknown
    // pseudo-class `:text-lg`, so the list was dropped as invalid; `\/`,
    // `\!` and `\.` never equalled the element's `/`, `!` and `.`. About
    // two thirds of x's, yahoo's and weather's selectors are like this.
    let Some(engine) = test_engine() else { return };
    let html = r#"<!DOCTYPE html><html><head><style>
        .sm\:text-lg { font-size: 21px }
        div.w-1\/2 span { font-size: 22px }
        p.\!big { font-size: 23px }
        #a\.b { font-size: 24px }
        .\31 0x { font-size: 25px }
        .sm { font-size: 30px }
        .hover\:big:hover { font-size: 31px }
    </style></head><body>
        <p class="sm:text-lg">a</p>
        <div class="w-1/2"><span>b</span></div>
        <p class="!big">c</p>
        <p id="a.b">d</p>
        <p class="10x">e</p>
        <p class="hover:big">f</p>
    </body></html>"#;
    let document = Rc::new(Document::parse_html(html).expect("parse"));
    let layout = engine.build_layout_from_document(&document, &[]);
    fn size_of(b: &LayoutBox, text: &str) -> Option<rustkit_css::Length> {
        if matches!(&b.box_type, BoxType::Text(t) if t.trim() == text) {
            return Some(b.style.font_size.clone());
        }
        b.children.iter().find_map(|c| size_of(c, text))
    }
    use rustkit_css::Length::Px;
    assert_eq!(size_of(&layout, "a"), Some(Px(21.0)), "class with \\:");
    assert_eq!(size_of(&layout, "b"), Some(Px(22.0)), "ancestor class with \\/");
    assert_eq!(size_of(&layout, "c"), Some(Px(23.0)), "tag + class with \\!");
    assert_eq!(size_of(&layout, "d"), Some(Px(24.0)), "id with \\.");
    assert_eq!(size_of(&layout, "e"), Some(Px(25.0)), "hex escape");
    assert_ne!(size_of(&layout, "f"), Some(Px(31.0)), "the real :hover still applies");
}

#[test]
fn a_none_or_hidden_border_side_has_zero_width_in_either_declaration_order() {
    // Prometheus R1 HOLD on #217: `none`/`hidden` only zeroed the width
    // inside the `border` shorthand, so a width set by an earlier
    // declaration survived `border-style: none` and painted a frame.
    let Some(engine) = test_engine() else { return };
    let html = r#"<!DOCTYPE html><html><body>
        <div style="border: 5px solid red; border-style: none">a</div>
        <div style="border-style: hidden; border-width: 5px">b</div>
        <div style="border: 5px solid red; border-left-style: none">c</div>
        <div style="border: 5px dashed red">d</div>
    </body></html>"#;
    let document = Rc::new(Document::parse_html(html).expect("parse"));
    let layout = engine.build_layout_from_document(&document, &[]);
    fn style_around(b: &LayoutBox, text: &str) -> Option<ComputedStyle> {
        if b.children
            .iter()
            .any(|c| matches!(&c.box_type, BoxType::Text(t) if t.trim() == text))
        {
            return Some((*b.style).clone());
        }
        b.children.iter().find_map(|c| style_around(c, text))
    }
    use rustkit_css::Length::{Px, Zero};
    let widths = |s: &ComputedStyle| {
        [
            s.border_top_width.clone(),
            s.border_right_width.clone(),
            s.border_bottom_width.clone(),
            s.border_left_width.clone(),
        ]
    };
    let a = style_around(&layout, "a").expect("a");
    assert_eq!(widths(&a), [Zero, Zero, Zero, Zero], "style after width");
    let b = style_around(&layout, "b").expect("b");
    assert_eq!(widths(&b), [Zero, Zero, Zero, Zero], "width after style");
    let c = style_around(&layout, "c").expect("c");
    assert_eq!(widths(&c), [Px(5.0), Px(5.0), Px(5.0), Zero], "one side only");
    let d = style_around(&layout, "d").expect("d");
    assert_eq!(widths(&d), [Px(5.0), Px(5.0), Px(5.0), Px(5.0)], "control");
    assert_eq!(d.border_top_style, rustkit_css::BorderStyle::Dashed);
}

#[test]
fn a_select_shows_its_selected_option() {
    let Some(engine) = test_engine() else { return };
    let html = r#"<!DOCTYPE html><html><body>
        <select><option>hours</option><option selected>days</option><option>weeks</option></select>
        <select><option>a</option><option>b</option></select>
    </body></html>"#;
    let document = Rc::new(Document::parse_html(html).expect("parse"));
    let layout = engine.build_layout_from_document(&document, &[]);
    fn selects(b: &LayoutBox, out: &mut Vec<Option<usize>>) {
        if let BoxType::FormControl(rustkit_layout::FormControlType::Select {
            selected_index, ..
        }) = &b.box_type
        {
            out.push(*selected_index);
        }
        for c in &b.children {
            selects(c, out);
        }
    }
    let mut got = Vec::new();
    selects(&layout, &mut got);
    assert_eq!(got, vec![Some(1), Some(0)]);
}

#[test]
fn visibility_is_parsed_and_inherited_and_a_child_can_undo_it() {
    let Some(engine) = test_engine() else { return };
    let html = r#"<!DOCTYPE html><html><head><style>
        .menu { visibility: hidden } .menu .open { visibility: visible }
        .bad { visibility: collapse; visibility: nonsense }
    </style></head><body>
        <div class="menu">a<p>b</p><p class="open">c</p></div>
        <div class="bad">d</div>
        <div>e</div>
    </body></html>"#;
    let document = Rc::new(Document::parse_html(html).expect("parse"));
    let layout = engine.build_layout_from_document(&document, &[]);
    fn vis_of(b: &LayoutBox, text: &str) -> Option<rustkit_css::Visibility> {
        if matches!(&b.box_type, BoxType::Text(t) if t.trim() == text) {
            return Some(b.style.visibility);
        }
        b.children.iter().find_map(|c| vis_of(c, text))
    }
    use rustkit_css::Visibility::*;
    assert_eq!(vis_of(&layout, "a"), Some(Hidden));
    assert_eq!(vis_of(&layout, "b"), Some(Hidden), "inherited");
    assert_eq!(vis_of(&layout, "c"), Some(Visible), "a child can set visible");
    assert_eq!(vis_of(&layout, "d"), Some(Collapse), "an invalid value is ignored");
    assert_eq!(vis_of(&layout, "e"), Some(Visible));
}

#[test]
fn pointer_events_is_parsed_and_inherited_and_a_child_can_undo_it() {
    let Some(engine) = test_engine() else { return };
    let html = r#"<!DOCTYPE html><html><head><style>
        .layer { pointer-events: none } .layer .toast { pointer-events: auto }
        .layer .shape { pointer-events: visiblePainted }
        .bad { pointer-events: none; pointer-events: nonsense }
        .layer .reset { pointer-events: initial } .again { pointer-events: inherit }
    </style></head><body>
        <div class="layer">a<p>b</p><p class="toast">c</p><p class="shape">d</p>
            <p class="reset">f<span class="again">g</span></p></div>
        <div class="bad">e</div>
        <div>h</div>
    </body></html>"#;
    let document = Rc::new(Document::parse_html(html).expect("parse"));
    let layout = engine.build_layout_from_document(&document, &[]);
    fn of(b: &LayoutBox, text: &str) -> Option<rustkit_css::PointerEvents> {
        if matches!(&b.box_type, BoxType::Text(t) if t.trim() == text) {
            return Some(b.style.pointer_events);
        }
        b.children.iter().find_map(|c| of(c, text))
    }
    use rustkit_css::PointerEvents::*;
    assert_eq!(of(&layout, "a"), Some(None));
    assert_eq!(of(&layout, "b"), Some(None), "inherited");
    assert_eq!(of(&layout, "c"), Some(Auto), "a child can set auto");
    assert_eq!(of(&layout, "d"), Some(Auto), "an SVG value is a target");
    assert_eq!(of(&layout, "e"), Some(None), "an invalid value is ignored");
    assert_eq!(of(&layout, "f"), Some(Auto), "initial");
    assert_eq!(of(&layout, "g"), Some(Auto), "inherit, from the reset parent");
    assert_eq!(of(&layout, "h"), Some(Auto));
}

#[test]
fn z_index_reaches_the_layout_box_of_a_positioned_element() {
    // Found under Ahem: the WPT css-text idiom puts red text in an
    // absolutely positioned `z-index: -1` box and green in-flow text
    // over it. The value was parsed into ComputedStyle and never copied
    // to the LayoutBox, so the overlay painted at z 0 — after the
    // in-flow text — and every such test showed red.
    let Some(engine) = test_engine() else { return };
    let html = r#"<!DOCTYPE html><html><body>
        <div style="position: absolute; z-index: -1; color: red">under</div>
        <div style="color: green">over</div>
        <div style="position: absolute; z-index: 7">seven</div>
    </body></html>"#;
    let document = Rc::new(Document::parse_html(html).expect("parse"));
    let layout = engine.build_layout_from_document(&document, &[]);

    fn positioned_z(b: &LayoutBox, out: &mut Vec<i32>) {
        if b.position == Position::Absolute {
            out.push(b.z_index);
        }
        for c in &b.children {
            positioned_z(c, out);
        }
    }
    let mut zs = Vec::new();
    positioned_z(&layout, &mut zs);
    assert_eq!(zs, vec![-1, 7], "positioned boxes must carry their computed z-index");
}

#[test]
#[cfg(target_os = "macos")]
fn a_declared_web_font_is_the_face_the_text_is_measured_in() {
    // Ahem: every glyph is exactly 1em wide, so "XXXX" at 25px is 100px
    // in Ahem and something else in any fallback face. The family name
    // exists nowhere on the system; if the text measures 100px, the
    // bytes the stylesheet declared are what shaped it.
    let Some(engine) = test_engine() else { return };
    let styled = |font_face: &str| {
        format!(
            r#"<!DOCTYPE html><html><head><style>
            {font_face}
            #probe {{ font-family: EngineTestAhem; font-size: 25px; line-height: 1; display: inline-block; }}
            </style></head><body><span id="probe">XXXX</span></body></html>"#
        )
    };

    let control = probe_width(&engine, &styled(""));
    assert!(
        control > 0.0 && (control - 100.0).abs() > 2.0,
        "setup failed: without @font-face the fallback face already measures {control}px, \
         so a 100px reading could not prove the web font loaded"
    );

    let via_data = probe_width(
        &engine,
        &styled(&format!(
            r#"@font-face {{ font-family: "EngineTestAhem"; src: url({}); }}"#,
            ahem_data_uri()
        )),
    );
    assert!(
        (via_data - 100.0).abs() < 0.5,
        "data: @font-face did not reach the shaper: XXXX measured {via_data}px, expected 100"
    );

    // Same face via a filesystem path — the WPT runner's shape. A fresh
    // engine so the data: load above cannot be what satisfies this.
    // (Drop the first one explicitly: it holds the web-font lock.)
    drop(engine);
    let Some(engine) = test_engine() else { return };
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../rustkit-text/tests/fixtures/Ahem.ttf");
    let via_file = probe_width(
        &engine,
        &styled(&format!(
            r#"@font-face {{ font-family: EngineTestAhem; src: url("{path}"); }}"#
        )),
    );
    assert!(
        (via_file - 100.0).abs() < 0.5,
        "file-path @font-face did not reach the shaper: XXXX measured {via_file}px, expected 100"
    );
}
