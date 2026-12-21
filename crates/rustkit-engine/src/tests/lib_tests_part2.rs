#[test]
fn test_button_ua_display_inline_block_one_line() {
    // Chrome's UA sheet computes inline-block for form controls; RustKit's
    // Display default is Block, which sent every control down the block
    // path — css-selectors §6 stacked its three buttons vertically
    // (h=124.6 vs Chrome 39), the whitespace runs between them each
    // taking their own line. Drive the real engine: three sibling
    // buttons must share one line box.
    let html = r#"<!DOCTYPE html>
        <html><body>
          <div>
            <button>One</button>
            <button>Two</button>
            <button>Three</button>
          </div>
        </body></html>"#;
    let document = Rc::new(Document::parse_html(html).expect("Failed to parse HTML"));

    let compositor = match crate::test_compositor() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Skipping test: GPU not available ({:?})", e);
            return;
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

    let mut layout = engine.build_layout_from_document(&document, &[]);
    let containing_block = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 600.0),
        ..Default::default()
    };
    layout.layout(&containing_block);

    fn collect_controls(b: &LayoutBox, out: &mut Vec<(f32, f32, rustkit_css::Display)>) {
        if matches!(b.box_type, BoxType::FormControl(_)) {
            out.push((
                b.dimensions.content.x,
                b.dimensions.content.y,
                b.style.display,
            ));
        }
        for c in &b.children {
            collect_controls(c, out);
        }
    }
    let mut controls = Vec::new();
    collect_controls(&layout, &mut controls);

    assert_eq!(controls.len(), 3, "three button boxes expected");
    for (_, _, display) in &controls {
        assert_eq!(
            *display,
            rustkit_css::Display::InlineBlock,
            "button UA display must compute to inline-block"
        );
    }
    let y0 = controls[0].1;
    for (i, (_, y, _)) in controls.iter().enumerate() {
        assert!(
            (y - y0).abs() <= 1.0,
            "button {} not on the shared line: y={} vs {}",
            i,
            y,
            y0
        );
    }
    assert!(
        controls[0].0 < controls[1].0 && controls[1].0 < controls[2].0,
        "buttons must advance horizontally: xs {:?}",
        controls.iter().map(|c| c.0).collect::<Vec<_>>()
    );
}

#[test]
fn test_ruby_ua_display_inline() {
    // css-ruby-1 §2.1: an engine without ruby layout must treat the ruby
    // display values as inline. The UA match had no ruby arm, so <ruby>
    // fell to the Block default and filled its container's width — WPT
    // css-inline/empty-span-size-002 rendered its bordered <ruby> as a
    // full-width 2px bar instead of a narrow inline box on a line with
    // height. Drive the real engine: the bordered ruby must be an
    // inline-level box that does not fill the containing block.
    let html = r#"<!DOCTYPE html>
        <html><body>
          <div><ruby style="border: 3px solid"></ruby></div>
        </body></html>"#;
    let document = Rc::new(Document::parse_html(html).expect("Failed to parse HTML"));

    let compositor = match crate::test_compositor() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Skipping test: GPU not available ({:?})", e);
            return;
        }
    };
    let (event_tx, event_rx) = tokio::sync::mpsc::unbounded_channel();
    let engine = Engine {
        live_timer_cap: MAX_LIVE_TIMER_CALLBACKS,
        config: EngineConfig::default(),
        views: HashMap::new(),
        lctx: Rc::new(layout_ctx::LayoutCtx::default()),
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
    };

    let mut layout = engine.build_layout_from_document(&document, &[]);
    let containing_block = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 600.0),
        ..Default::default()
    };
    layout.layout(&containing_block);

    // The ruby is the only box with a 3px border; find it by that.
    fn find_ruby(b: &LayoutBox, out: &mut Vec<(rustkit_css::Display, BoxType, f32)>) {
        if (b.dimensions.border.left - 3.0).abs() < 0.01 {
            out.push((
                b.style.display,
                b.box_type.clone(),
                b.dimensions.border_box().width,
            ));
        }
        for c in &b.children {
            find_ruby(c, out);
        }
    }
    let mut rubies = Vec::new();
    find_ruby(&layout, &mut rubies);

    assert_eq!(rubies.len(), 1, "expected exactly one 3px-bordered box (the ruby)");
    let (display, box_type, border_width) = &rubies[0];
    assert_eq!(
        *display,
        rustkit_css::Display::Inline,
        "ruby UA display must compute to inline (css-ruby-1 §2.1 fallback)"
    );
    assert!(
        matches!(box_type, BoxType::Inline),
        "ruby must build an inline-level box, got {:?}",
        box_type
    );
    assert!(
        *border_width < 100.0,
        "inline ruby must not fill the containing block: width {}",
        border_width
    );
}

#[test]
fn test_ch_unit_tokenizer_is_narrow() {
    // The substitution must fire on lengths and nothing else — a font
    // name or an identifier that merely contains "ch" is not a length.
    assert!(has_ch_unit("1ch"));
    assert!(has_ch_unit("margin-right: 5ch"));
    assert!(has_ch_unit("calc(2.5ch + 1px)"));
    assert!(!has_ch_unit("1em"));
    assert!(!has_ch_unit("Chalkboard"));
    assert!(!has_ch_unit("2chx"));
    assert!(!has_ch_unit("var(--x1ch)"));

    // 1ch at an 8px advance.
    assert_eq!(substitute_ch_units("1ch", 8.0), "8px");
    assert_eq!(substitute_ch_units("0 5ch", 9.6), "0 48px");
    assert_eq!(substitute_ch_units("10px", 8.0), "10px");
}

#[test]
fn test_word_break_and_line_break_reach_the_line_breaker() {
    // `word-break` was a consumer with no producer: the enum, the
    // ComputedStyle field, the CSS->LineBreaker conversion in
    // rustkit-layout and the break-all algorithm in rustkit-text all
    // existed and were unit-tested, but no declaration ever assigned the
    // field — so it was permanently Normal. `overflow-wrap` / `line-break`
    // had no computed representation at all and LineBreaker's
    // OverflowWrap was hardcoded Normal.
    //
    // Drive the real engine: one long unbreakable word in a narrow block.
    // Under `normal` there is no soft wrap opportunity, so it stays on one
    // line; under break-all / anywhere / break-word it must wrap. Chrome
    // FILLS each line before breaking, so the 34-char word in a 40px box
    // at a ~8-10px monospace advance yields roughly 7-9 lines. Asserting
    // only "taller" cannot fail for the right reason — one-char-per-line
    // (34 lines) is maximally taller — so the test also asserts a line-
    // count ceiling via the height ratio (normal == exactly one line).
    let case = |decl: &str| -> f32 {
        let html = format!(
            r#"<!DOCTYPE html>
            <html><body>
              <div id="probe" style="width: 40px; font-family: monospace; font-size: 16px; {decl}">Supercalifragilisticexpialidocious</div>
            </body></html>"#
        );
        let document = Rc::new(Document::parse_html(&html).expect("Failed to parse HTML"));
        let compositor = crate::test_compositor().expect("compositor");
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
        let mut layout = engine.build_layout_from_document(&document, &[]);
        let containing_block = Dimensions {
            content: Rect::new(0.0, 0.0, 800.0, 600.0),
            ..Default::default()
        };
        layout.layout(&containing_block);

        fn tallest_40px_box(b: &LayoutBox, out: &mut f32) {
            if (b.dimensions.content.width - 40.0).abs() < 0.5 {
                *out = out.max(b.dimensions.content.height);
            }
            for c in &b.children {
                tallest_40px_box(c, out);
            }
        }
        let mut h = 0.0f32;
        tallest_40px_box(&layout, &mut h);
        h
    };

    if crate::test_compositor().is_err() {
        eprintln!("Skipping test: GPU not available");
        return;
    }

    let normal = case("");
    assert!(
        normal > 0.0,
        "setup failed: no 40px-wide box was found, so this test cannot detect anything"
    );
    for decl in [
        "word-break: break-all;",
        "line-break: anywhere;",
        "overflow-wrap: anywhere;",
        "overflow-wrap: break-word;",
        "word-wrap: break-word;",
    ] {
        let wrapped = case(decl);
        assert!(
            wrapped > normal,
            "`{decl}` did not wrap the word: height {wrapped} vs normal {normal} — \
             the property never reached the line breaker"
        );
        // normal is exactly one line, so wrapped/normal is the line count.
        // 34 chars / 40px: filling the line gives <= 12 lines even at a
        // 12px advance; one-grapheme-per-line gives 34. The ceiling is
        // what distinguishes "wraps like Chrome" from "wraps maximally".
        let lines = wrapped / normal;
        assert!(
            (4.0..=12.0).contains(&lines),
            "`{decl}` wrapped to {lines:.1} lines (height {wrapped} vs line \
             height {normal}) — expected ~7-9: >12 means the emergency arm \
             is breaking after one grapheme instead of filling the line, \
             <4 means the 40px width is not being respected"
        );
    }

    // keep-all must NOT introduce opportunities in a word that has none.
    assert_eq!(
        case("word-break: keep-all;"),
        normal,
        "word-break: keep-all changed wrapping of an unbreakable word"
    );
}

#[test]
fn test_ch_width_resolves_against_the_zero_glyph() {
    // CSS Values 3 §5.1.1. parse_length has no font context and returns
    // None for "1ch", so `if let Some(length)` dropped the declaration
    // whole: `width: 1ch` computed to auto and the box filled its
    // container. WPT css-text/line-break/line-break-anywhere-001 styles
    // #test `width: 1ch` and hides it under a 1ch green box — with the
    // width dropped, the text ran on one full-width line and the red
    // showed. Drive the real engine: the box must be about one "0" wide,
    // not the containing block.
    let html = r#"<!DOCTYPE html>
        <html><body>
          <div id="probe" style="width: 1ch; font-family: monospace; font-size: 16px;">x</div>
        </body></html>"#;
    let document = Rc::new(Document::parse_html(html).expect("Failed to parse HTML"));

    let compositor = match crate::test_compositor() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Skipping test: GPU not available ({:?})", e);
            return;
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

    let mut layout = engine.build_layout_from_document(&document, &[]);
    let containing_block = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 600.0),
        ..Default::default()
    };
    layout.layout(&containing_block);

    // The expected width is whatever this platform's monospace "0"
    // advances — assert against the same measurement the engine uses, so
    // the test states the RULE and not a font-specific pixel count.
    let expected = rustkit_layout::measure_text_advanced(
        "0",
        "monospace",
        16.0,
        rustkit_css::FontWeight::NORMAL,
        rustkit_css::FontStyle::Normal,
    )
    .width;
    assert!(
        expected > 0.0,
        "setup failed: monospace \"0\" measured 0px, so this test cannot detect anything"
    );

    fn widths(b: &LayoutBox, out: &mut Vec<f32>) {
        if matches!(b.style.width, rustkit_css::Length::Px(_)) {
            out.push(b.dimensions.content.width);
        }
        for c in &b.children {
            widths(c, out);
        }
    }
    let mut found = Vec::new();
    widths(&layout, &mut found);
    assert!(
        found.iter().any(|w| (w - expected).abs() < 0.5),
        "no box is one ch ({expected}px) wide — ch was dropped again; widths {found:?}"
    );
}

#[test]
fn test_bare_form_control_heights_match_chrome() {
    // form-controls t8 dig (2026-07-17): Chrome CfT-148 builds bare
    // single-line controls as a ~19px border-box (input/button/select at
    // the UA 13.333px font), checkbox 13x13, textarea 15px/row + 2 —
    // RustKit's old blobs measured 28/32/16 and every section below slid
    // by the deficit. Author padding must still compose (DIG-1/DIG-2):
    // a pad-8 button is the 15 px line + 16 + the 4 px UA border (35; CB3b: Chrome CfT 148 measured
    // on Linux and macOS, bare 16px Arial button 24, padding 8px 16px 38).
    let html = r#"<!DOCTYPE html>
        <html><body>
          <div><input type="text" placeholder="bare"></div>
          <div><button>Bare</button></div>
          <div><input type="checkbox"></div>
          <div><textarea placeholder="two rows"></textarea></div>
          <div><button style="padding: 8px 16px;">Padded</button></div>
        </body></html>"#;
    let document = Rc::new(Document::parse_html(html).expect("Failed to parse HTML"));

    let compositor = match crate::test_compositor() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Skipping test: GPU not available ({:?})", e);
            return;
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

    let mut layout = engine.build_layout_from_document(&document, &[]);
    let containing_block = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 600.0),
        ..Default::default()
    };
    layout.layout(&containing_block);

    fn collect_control_heights(b: &LayoutBox, out: &mut Vec<f32>) {
        if matches!(b.box_type, BoxType::FormControl(_)) {
            out.push(b.dimensions.content.height);
        }
        for c in &b.children {
            collect_control_heights(c, out);
        }
    }
    let mut heights = Vec::new();
    collect_control_heights(&layout, &mut heights);
    assert_eq!(heights.len(), 5, "five control boxes expected: {:?}", heights);

    let expect = [
        // SET3: Chrome for Testing 148.0.7778.216 builds a bare text input 21 tall
        // (15 px line + 1 px padding and 2 px border each side), with or without a
        // placeholder or a value. The 19 pinned here before was not Chrome's.
        ("bare text input", 21.0, 0.0),
        ("bare button", 21.0, 0.0),
        ("checkbox", 13.0, 1.0),
        ("default textarea (2 rows)", 32.0, 1.0),
        ("author-padded button", 35.0, 0.0),
    ];
    for ((name, want, tol), got) in expect.iter().zip(&heights) {
        assert!(
            (got - want).abs() <= *tol,
            "{name}: height {got} not within {tol} of Chrome's {want} (all: {heights:?})"
        );
    }
}

#[test]
fn test_collapsible_space_collapses_across_text_node_boundaries() {
    // css-text §4.1.1: a collapsible space following another collapsible
    // space collapses even across text-node boundaries. Comments (and
    // display:none / hidden elements) split one whitespace run into
    // several DOM text nodes; the boundary strip only looked at the
    // immediate siblings, so `</h1> <!-- --> <!-- --> <h2>` kept its
    // MIDDLE run as a whitespace-only text box between two blocks — a
    // 24px line box that pushed every following block down
    // (images-intrinsic). Between two inline siblings the same shape
    // produced three spaces where Chrome renders one; inside a run,
    // "a <!-- --> b" became "a " + " b".
    let html = r#"<!DOCTYPE html>
        <html><body>
          <h1>Head</h1>

          <!-- first comment -->
          <!-- second comment -->

          <h2>Sub</h2>
          <p>alpha <!-- c --> beta</p>
          <div><span>x</span> <!-- c --> <span>y</span></div>
          <pre style="white-space: pre">one <!-- c --> two</pre>
        </body></html>"#;
    let document = Rc::new(Document::parse_html(html).expect("Failed to parse HTML"));

    let compositor = match crate::test_compositor() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Skipping test: GPU not available ({:?})", e);
            return;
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

    let layout = engine.build_layout_from_document(&document, &[]);

    // Every text box with the box types of its immediate siblings.
    fn collect(b: &LayoutBox, out: &mut Vec<(String, bool, bool)>) {
        for (i, c) in b.children.iter().enumerate() {
            if let BoxType::Text(t) = &c.box_type {
                let prev_block = i > 0
                    && matches!(b.children[i - 1].box_type, BoxType::Block | BoxType::AnonymousBlock);
                let next_block = i + 1 < b.children.len()
                    && matches!(b.children[i + 1].box_type, BoxType::Block | BoxType::AnonymousBlock);
                out.push((t.clone(), prev_block, next_block));
            }
            collect(c, out);
        }
    }
    let mut texts = Vec::new();
    collect(&layout, &mut texts);
    let all: Vec<&str> = texts.iter().map(|(t, _, _)| t.as_str()).collect();

    // No whitespace-only text box may sit next to a block sibling: that
    // is the phantom line box. (The one between the two spans is real —
    // css-text §4.1.3 keeps a single collapsed space between inlines.)
    let phantom: Vec<&(String, bool, bool)> = texts
        .iter()
        .filter(|(t, p, n)| t.trim().is_empty() && (*p || *n))
        .collect();
    assert!(phantom.is_empty(), "whitespace-only text next to a block: {:?} (all: {:?})", phantom, all);
    let ws_only = texts.iter().filter(|(t, _, _)| t.trim().is_empty()).count();
    assert_eq!(ws_only, 1, "exactly one collapsed space (between the spans): {:?}", all);

    // Inside a run the comment must not split (or double) the space.
    assert!(all.contains(&"alpha beta"), "comment inside a run splits it: {:?}", all);
    assert!(!all.iter().any(|t| *t == "alpha " || *t == " beta"), "{:?}", all);

    // Pre-family runs join verbatim — both spaces around the comment stay.
    assert!(all.contains(&"one  two"), "pre run must join verbatim: {:?}", all);
}

#[test]
fn test_inline_svg_is_a_sized_replaced_box_without_child_boxes() {
    // An inline <svg> generated no box of its own: an empty block with
    // no visible styling is dropped, and the shelf's 14×14 search icon
    // existed only as the phantom whitespace line between its <circle>
    // and <path>. A replaced element is sized by its own width=/height=
    // (CSS fallback 300×150), author CSS wins, and its SVG children
    // produce no CSS boxes.
    let html = r#"<!DOCTYPE html>
        <html><body>
          <div style="display: flex">
            <svg width="14" height="14" viewBox="0 0 24 24">
              <circle cx="11" cy="11" r="8"/>
              <path d="M21 21l-4.35-4.35"/>
            </svg>
            <input type="text">
          </div>
          <p><svg></svg></p>
          <p><svg width="40" height="40" style="width: 20px"></svg></p>
        </body></html>"#;
    let document = Rc::new(Document::parse_html(html).expect("Failed to parse HTML"));

    let compositor = match crate::test_compositor() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Skipping test: GPU not available ({:?})", e);
            return;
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

    let layout = engine.build_layout_from_document(&document, &[]);

    // Every childless, sized block box: (width, height, display).
    fn collect(b: &LayoutBox, out: &mut Vec<(rustkit_css::Length, rustkit_css::Length, rustkit_css::Display)>) {
        if matches!(b.box_type, BoxType::Block) && b.children.is_empty() {
            out.push((b.style.width.clone(), b.style.height.clone(), b.style.display));
        }
        for c in &b.children {
            collect(c, out);
        }
    }
    let mut boxes = Vec::new();
    collect(&layout, &mut boxes);
    let px = |w: f32, h: f32| (rustkit_css::Length::Px(w), rustkit_css::Length::Px(h), rustkit_css::Display::InlineBlock);
    // The first svg is a flex item, so it is blockified (Display 3 §2.7).
    let flex_item = (rustkit_css::Length::Px(14.0), rustkit_css::Length::Px(14.0), rustkit_css::Display::Block);
    assert!(boxes.contains(&flex_item), "svg width=/height= box missing: {:?}", boxes);
    assert!(boxes.contains(&px(300.0, 150.0)), "attribute-less svg must fall back to 300x150: {:?}", boxes);
    assert!(boxes.contains(&px(20.0, 40.0)), "author CSS width must win over width=: {:?}", boxes);

    // No <circle>/<path> box, and no whitespace text box, under the svg.
    fn any_text(b: &LayoutBox) -> bool {
        b.children.iter().any(|c| matches!(c.box_type, BoxType::Text(_)) || any_text(c))
    }
    fn svg_like(b: &LayoutBox) -> Option<&LayoutBox> {
        if matches!(b.style.width, rustkit_css::Length::Px(w) if (w - 14.0).abs() < 0.01) {
            return Some(b);
        }
        b.children.iter().find_map(svg_like)
    }
    let svg = svg_like(&layout).expect("svg box");
    assert!(svg.children.is_empty() && !any_text(svg), "svg children must not generate boxes");
}

#[test]
fn test_author_css_paints_inline_svg_children() {
    // Census 6e25ea3a #1 (86 sites): `.i{fill:#e00}` on an inline svg
    // painted black because author CSS never reached SVG children (they
    // get no boxes). Matched paint declarations now ride into the
    // serialized markup's style attribute: inherited from the svg,
    // specificity-ordered, below the element's own style="" and above it
    // when !important.
    let html = r##"<!DOCTYPE html><html><head><style>
        .i { fill: green }
        .i rect { fill: #e00 }
        .i .r { fill: green }
        .imp { fill: green !important }
        </style></head><body>
          <svg class="i" width="40" height="10"><path d="M0 0h10v10H0z"/><rect class="r" x="10" width="10" height="10" fill="red"/><rect x="20" width="10" height="10" style="fill:blue"/><rect class="imp" x="30" width="10" height="10" style="fill:red"/></svg>
        </body></html>"##;
    let document = Rc::new(Document::parse_html(html).expect("Failed to parse HTML"));
    let compositor = match crate::test_compositor() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Skipping test: GPU not available ({:?})", e);
            return;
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
    engine.cache_svg_paint_styles(&document, EngineViewId::new(), Some((800.0, 600.0)));
    engine.lctx.cache_inline_svgs(&document, None);
    let svg_cache = engine.lctx.svg_cache.borrow();
    assert_eq!(svg_cache.len(), 1);
    let doc = svg_cache.values().next().unwrap();
    let fills: Vec<(u8, u8, u8)> = doc
        .render(0.0, 0.0, 40.0, 10.0)
        .iter()
        .filter_map(|c| match c {
            rustkit_layout::DisplayCommand::FillRect { color, .. }
            | rustkit_layout::DisplayCommand::FillPolygon { color, .. } => {
                Some((color.r, color.g, color.b))
            }
            _ => None,
        })
        .collect();
    let green = (0, 128, 0);
    assert_eq!(
        fills,
        vec![green, green, (0, 0, 255), green],
        "inherited .i fill, (0,2,0) beats (0,1,1), own style beats author normal, !important beats own style"
    );
}

/// Paints `html`'s inline svgs through the author paint styles and
/// returns each one's fill and gradient commands, in paint order with
/// runs of one colour collapsed (a gradient paints as strips), as
/// `rgb(r,g,b)` or `gradient`.
fn author_svg_paints(html: &str) -> Vec<String> {
    let document = Rc::new(Document::parse_html(html).expect("Failed to parse HTML"));
    let compositor = match crate::test_compositor() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Skipping test: GPU not available ({:?})", e);
            return vec!["skip".to_string()];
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
    engine.cache_svg_paint_styles(&document, EngineViewId::new(), Some((800.0, 600.0)));
    engine.lctx.cache_inline_svgs(&document, None);
    let mut out = Vec::new();
    for svg in document.get_elements_by_tag_name_shadow_including("svg") {
        let key = Engine::inline_svg_key(&engine.lctx.inline_svg_markup_styled(&svg));
        let svg_cache = engine.lctx.svg_cache.borrow();
        let Some(doc) = svg_cache.get(&key) else {
            out.push("uncached".to_string());
            continue;
        };
        for c in doc.render(0.0, 0.0, 10.0, 10.0) {
            match c {
                rustkit_layout::DisplayCommand::FillRect { color, .. }
                | rustkit_layout::DisplayCommand::FillPolygon { color, .. } => {
                    out.push(format!("rgb({},{},{})", color.r, color.g, color.b))
                }
                other if format!("{other:?}").contains("Gradient") => out.push("gradient".to_string()),
                _ => {}
            }
        }
        out.dedup();
    }
    out
}

#[test]
fn test_author_svg_paint_follows_the_cascade_where_develop_did() {
    // #787 review 5634328533 (Atlas #847): five inputs develop painted
    // as Chrome does and the author paint styles changed.
    let blue = "rgb(0,0,255)";
    let skip = |v: &Vec<String>| v.first().is_some_and(|s| s == "skip");
    // A: the own style's !important beats an author !important.
    let a = author_svg_paints(r#"<!DOCTYPE html><style>.imp{fill:green !important}</style><svg width=10 height=10><rect class=imp width=10 height=10 style="fill:blue !important"/></svg>"#);
    // B, B2: `inherit` / `unset` take the svg's fill="#0000ff".
    let b = author_svg_paints(r##"<!DOCTYPE html><style>svg path{fill:inherit}</style><svg fill="#0000ff" width=10 height=10><path d="M0 0h10v10H0z"/></svg>"##);
    let b2 = author_svg_paints(r##"<!DOCTYPE html><style>svg path{fill:unset}</style><svg fill="#0000ff" width=10 height=10><path d="M0 0h10v10H0z"/></svg>"##);
    // C: a quoted url() names the (blue to blue) gradient.
    let c = author_svg_paints(r##"<!DOCTYPE html><style>.g rect{fill:url("#gr")}</style><svg class=g width=10 height=10><defs><linearGradient id=gr><stop offset=0 stop-color="#0000ff"/><stop offset=1 stop-color="#0000ff"/></linearGradient></defs><rect width=10 height=10 fill="url(#gr)"/></svg>"##);
    // F: document rules do not reach into a shadow tree.
    let f = author_svg_paints(r##"<!DOCTYPE html><style>rect{fill:red}</style><div><template shadowrootmode="open"><svg width=10 height=10><rect width=10 height=10 fill="#0000ff"/></svg></template></div>"##);
    if [&a, &b, &b2, &c, &f].iter().any(|v| skip(v)) {
        return;
    }
    let got = [a, b, b2, c, f];
    let want = [vec![blue], vec![blue], vec![blue], vec![blue], vec![blue]];
    assert_eq!(got.iter().map(|v| v.iter().map(String::as_str).collect::<Vec<_>>()).collect::<Vec<_>>(), want);
}

#[test]
fn author_svg_paint_prefilter_keeps_the_cascades_answer() {
    // The subject-key pre-filter (the main cascade's `subject_keys`)
    // only skips rules the matcher could never admit: a class the
    // element lacks is skipped, a `:is()` list, an attribute subject and
    // the universal selector still reach `node_matches`.
    let blue = "rgb(0,0,255)";
    let got = author_svg_paints(r##"<!DOCTYPE html><style>
        .x rect{fill:red}
        *{fill:red}
        [data-k]{fill:red}
        rect:is(.a,.b){fill:#0000ff}
        </style><svg width=10 height=10><rect class=b data-k width=10 height=10/></svg>"##);
    if got.first().is_some_and(|s| s == "skip") {
        return;
    }
    assert_eq!(got, vec![blue]);
}

/// The cost of `cache_svg_paint_styles` on a page of `SVG_BENCH=icons,rules`
/// (default 500,50) icons of three shapes, each under one of `rules`
/// class rules. `--ignored --nocapture` prints the time per pass.
#[test]
#[ignore]
fn author_svg_paint_matching_bench() {
    let spec = std::env::var("SVG_BENCH").unwrap_or_else(|_| "500,50".to_string());
    let (icons, rules) = spec
        .split_once(',')
        .and_then(|(a, b)| Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?)))
        .unwrap_or((500, 50));
    let mut html = String::from("<!DOCTYPE html><style>");
    for r in 0..rules {
        html.push_str(&format!(".k{r} path{{fill:#0000ff}} .k{r} .s{{stroke:#ff0000;stroke-width:2}}\n"));
    }
    html.push_str("</style>");
    for i in 0..icons {
        html.push_str(&format!(
            r##"<svg class="k{}" width="10" height="10"><path d="M0 0h10v10H0z"/><rect class="s" width="5" height="5"/><circle cx="5" cy="5" r="2"/></svg>"##,
            i % rules
        ));
    }
    let document = Rc::new(Document::parse_html(&html).expect("parse"));
    let Some(engine) = layout_only_engine() else { return };
    let started = std::time::Instant::now();
    for _ in 0..3 {
        engine.cache_svg_paint_styles(&document, EngineViewId::new(), Some((800.0, 600.0)));
    }
    let per_pass = started.elapsed().as_secs_f64() * 1000.0 / 3.0;
    let styled = engine.lctx.svg_paint_styles.borrow().len();
    eprintln!("cache_svg_paint_styles: {icons} icons x {rules} rules: {per_pass:.0} ms per pass, {styled} elements styled");
    assert_eq!(styled, icons * 2, "path and .s rect of every icon take a rule");
}

/// Review 5634328533 (#787): `svg_paint_styles` is one map per engine,
/// not per view, so after another view relaid out, a view's export
/// keyed its svg shapes with that view's map and lost them. The export
/// now recomputes the map for the view it exports.
#[cfg(feature = "headless")]
#[test]
fn a_views_layout_export_keeps_its_svg_shapes_after_another_view_relaid_out() {
    let mut engine = match EngineBuilder::new().javascript_enabled(false).build() {
        Ok(e) => e,
        Err(_) => return, // no GPU adapter; nothing to assert
    };
    let bounds = rustkit_viewhost::Bounds { x: 0, y: 0, width: 400, height: 300 };
    let (Ok(a), Ok(b)) = (engine.create_headless_view(bounds), engine.create_headless_view(bounds)) else {
        return;
    };
    // The same tree in both views (so NodeIds coincide), under different
    // author paint: view b's map, keyed by the same raw ids, would give
    // view a's svg a markup it never cached.
    let page = |class: &str, fill: &str| {
        format!(
            r##"<!DOCTYPE html><html><head><style>.{class} rect{{fill:{fill}}}</style></head><body><svg class="{class}" width="10" height="10" viewBox="0 0 10 10"><rect width="10" height="10"/></svg></body></html>"##
        )
    };
    engine.load_html(a, &page("a", "#0000ff")).expect("load a");
    engine.load_html(b, &page("b", "#ff0000")).expect("load b");
    assert!(engine.views[&a].layout.is_some() && engine.views[&b].layout.is_some(), "both views laid out");

    let dir = std::env::temp_dir().join(format!("rustkit-svg-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("a.json");
    engine.export_layout_json(a, path.to_str().unwrap()).expect("export a");
    let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("json");
    let _ = std::fs::remove_dir_all(&dir);

    fn shapes(v: &serde_json::Value, out: &mut usize) {
        if v.get("type").and_then(|t| t.as_str()) == Some("svg_shape") {
            *out += 1;
        }
        if let Some(children) = v.get("children").and_then(|c| c.as_array()) {
            for c in children {
                shapes(c, out);
            }
        }
    }
    let mut found = 0;
    shapes(&json["root"], &mut found);
    assert_eq!(found, 1, "view a's rect must be exported after view b relaid out");
}

#[test]
fn test_inline_svg_paints_through_the_svg_cache() {
    // n37 gave the inline <svg> a correctly sized box but nothing ever
    // painted into it: only <img src=*.svg> went through svg_cache. The
    // pre-pass serializes the subtree into the cache under a
    // content-hash key and the box becomes an Image box under the same
    // key, so the existing display-list splice paints the vector
    // commands. Identical svgs must share one cache entry, and a
    // cache miss must leave the n37 unpainted block behavior.
    let html = r##"<!DOCTYPE html>
        <html><body>
          <svg class="a" width="200" height="150" viewBox="0 0 200 150">
            <rect fill="#4a90d9" width="200" height="150"/>
          </svg>
          <svg class="a" width="200" height="150" viewBox="0 0 200 150">
            <rect fill="#4a90d9" width="200" height="150"/>
          </svg>
        </body></html>"##;
    let document = Rc::new(Document::parse_html(html).expect("Failed to parse HTML"));

    let compositor = match crate::test_compositor() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Skipping test: GPU not available ({:?})", e);
            return;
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

    engine.lctx.cache_inline_svgs(&document, None);
    // Two identical svgs, one content-addressed entry.
    assert_eq!(engine.lctx.svg_cache.borrow().len(), 1, "identical svgs must share a cache entry");
    let svg_cache = engine.lctx.svg_cache.borrow();
    let (key, doc) = svg_cache.iter().next().unwrap();
    assert!(key.starts_with("inline-svg:"), "cache key must carry the inline-svg scheme: {key}");
    // The parsed document carries the svg's own sizing and its rect.
    assert_eq!(doc.get_size(300.0, 150.0), (200.0, 150.0));
    assert!(
        !doc.render(0.0, 0.0, 200.0, 150.0).is_empty(),
        "parsed inline svg must produce display commands"
    );

    let layout = engine.build_layout_from_document(&document, &[]);
    fn image_boxes<'a>(b: &'a LayoutBox, out: &mut Vec<&'a LayoutBox>) {
        if matches!(b.box_type, BoxType::Image { .. }) {
            out.push(b);
        }
        for c in &b.children {
            image_boxes(c, out);
        }
    }
    let mut found = Vec::new();
    image_boxes(&layout, &mut found);
    assert_eq!(found.len(), 2, "both inline svgs must build Image boxes");
    for b in &found {
        if let BoxType::Image {
            url,
            natural_width,
            natural_height,
        } = &b.box_type
        {
            assert!(engine.lctx.svg_cache.borrow().contains_key(url), "Image box key must hit the cache: {url}");
            assert_eq!((*natural_width, *natural_height), (200.0, 150.0));
        }
        assert!(b.children.is_empty(), "svg children must not generate boxes");
    }
}

#[test]
fn test_line_height_inherits_from_html_through_body() {
    // `line-height` is inherited, but rustkit only inherited it into text nodes, never
    // element->element, and layout began at <body> with no parent — so a value set on
    // <html> (as every parity fixture does via parity-reset.css: `html{line-height:1.5}`)
    // never reached headings/paragraphs, which fell back to Normal (×1.2). Chrome inherits
    // the 1.5 factor to every descendant. Assert both the html->body hop and multi-level
    // element inheritance now carry it, while leaving an unset subtree at Normal.
    let html = r#"<!DOCTYPE html>
        <html style="line-height: 1.5">
          <body>
            <h1>Head</h1>
            <div><p>Para</p></div>
          </body>
        </html>"#;
    let document = Rc::new(Document::parse_html(html).expect("Failed to parse HTML"));

    let compositor = match crate::test_compositor() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Skipping test: GPU not available ({:?})", e);
            return;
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

    let layout = engine.build_layout_from_document(&document, &[]);

    fn collect(b: &LayoutBox, out: &mut Vec<(String, rustkit_css::LineHeight)>) {
        if let BoxType::Text(t) = &b.box_type {
            out.push((t.clone(), b.style.line_height));
        }
        for c in &b.children {
            collect(c, out);
        }
    }
    let mut lhs = Vec::new();
    collect(&layout, &mut lhs);
    let get = |needle: &str| {
        lhs.iter()
            .find(|(t, _)| t.contains(needle))
            .map(|(_, s)| *s)
            .unwrap_or_else(|| panic!("no text box containing {:?}", needle))
    };
    // html -> body -> h1 (unitless factor inherits as the number, re-resolved per font-size)
    assert!(
        matches!(get("Head"), rustkit_css::LineHeight::Number(n) if (n - 1.5).abs() < 1e-4),
        "h1 line-height did not inherit html's 1.5: {:?}",
        get("Head")
    );
    // html -> body -> div -> p (multi-level element inheritance)
    assert!(
        matches!(get("Para"), rustkit_css::LineHeight::Number(n) if (n - 1.5).abs() < 1e-4),
        "p line-height did not inherit through the div: {:?}",
        get("Para")
    );
}

#[test]
fn test_parse_length() {
    // An authored `0` is `0px`; `Length::Zero` is the unset default (CH2.B14).
    assert_eq!(parse_length("0"), Some(rustkit_css::Length::Px(0.0)));
    assert_eq!(parse_length("auto"), Some(rustkit_css::Length::Auto));
    assert_eq!(parse_length("10px"), Some(rustkit_css::Length::Px(10.0)));
    assert_eq!(parse_length("1.5em"), Some(rustkit_css::Length::Em(1.5)));
    assert_eq!(parse_length("2rem"), Some(rustkit_css::Length::Rem(2.0)));
    assert_eq!(
        parse_length("50%"),
        Some(rustkit_css::Length::Percent(50.0))
    );
}

#[test]
fn test_parse_grid_template_auto_repeat_is_not_hardcoded() {
    use rustkit_css::{TrackRepeat, TrackSize};

    // auto-fit / auto-fill are handed to layout as a repeat pattern, never
    // pre-expanded to a fixed count (the old parser emitted 4 tracks).
    let t = parse_grid_template("repeat(auto-fit, minmax(150px, 1fr))").unwrap();
    assert!(t.tracks.is_empty());
    assert_eq!(t.repeats.len(), 1);
    match &t.repeats[0] {
        (0, TrackRepeat::AutoFit(defs)) => {
            assert_eq!(defs.len(), 1);
            assert_eq!(
                defs[0].size,
                TrackSize::MinMax(Box::new(TrackSize::Px(150.0)), Box::new(TrackSize::Fr(1.0)))
            );
        }
        other => panic!("expected auto-fit repeat at 0, got {other:?}"),
    }

    let t = parse_grid_template("repeat(auto-fill, 100px)").unwrap();
    assert!(matches!(t.repeats[0], (0, TrackRepeat::AutoFill(_))));

    // Fixed counts still expand inline, with tracks around them kept in order.
    let t = parse_grid_template("200px repeat(2, 1fr 2fr) auto").unwrap();
    let sizes: Vec<_> = t.tracks.iter().map(|d| d.size.clone()).collect();
    assert_eq!(
        sizes,
        vec![
            TrackSize::Px(200.0),
            TrackSize::Fr(1.0),
            TrackSize::Fr(2.0),
            TrackSize::Fr(1.0),
            TrackSize::Fr(2.0),
            TrackSize::Auto,
        ]
    );
    assert!(t.repeats.is_empty());

    // An auto repeat after explicit tracks records its insert position.
    let t = parse_grid_template("100px repeat(auto-fill, 50px) 100px").unwrap();
    assert_eq!(t.tracks.len(), 2);
    assert_eq!(t.repeats[0].0, 1);

    // Line names attach to the following track; a trailing group is final.
    let t = parse_grid_template("[full-start] 1fr [content-start] 2fr [content-end full-end]").unwrap();
    assert_eq!(t.tracks[0].line_names, vec!["full-start".to_string()]);
    assert_eq!(t.tracks[1].line_names, vec!["content-start".to_string()]);
    assert_eq!(
        t.final_line_names,
        vec!["content-end".to_string(), "full-end".to_string()]
    );
}

#[test]
fn test_parse_min_max_clamp() {
    // Test min()
    if let Some(rustkit_css::Length::Min(pair)) = parse_length("min(100px, 50%)") {
        assert_eq!(pair.0, rustkit_css::Length::Px(100.0));
        assert_eq!(pair.1, rustkit_css::Length::Percent(50.0));
    } else {
        panic!("Failed to parse min()");
    }

    // Test max()
    if let Some(rustkit_css::Length::Max(pair)) = parse_length("max(200px, 30%)") {
        assert_eq!(pair.0, rustkit_css::Length::Px(200.0));
        assert_eq!(pair.1, rustkit_css::Length::Percent(30.0));
    } else {
        panic!("Failed to parse max()");
    }

    // Test clamp()
    if let Some(rustkit_css::Length::Clamp(triple)) = parse_length("clamp(100px, 50%, 300px)") {
        assert_eq!(triple.0, rustkit_css::Length::Px(100.0));
        assert_eq!(triple.1, rustkit_css::Length::Percent(50.0));
        assert_eq!(triple.2, rustkit_css::Length::Px(300.0));
    } else {
        panic!("Failed to parse clamp()");
    }
}

#[test]
fn test_parse_transform() {
    // Test translateX
    let transform = parse_transform("translateX(10px)").unwrap();
    assert_eq!(transform.ops.len(), 1);
    if let rustkit_css::TransformOp::TranslateX(x) = &transform.ops[0] {
        assert_eq!(*x, rustkit_css::Length::Px(10.0));
    } else {
        panic!("Expected TranslateX");
    }

    // Test scale
    let transform = parse_transform("scale(1.5)").unwrap();
    assert_eq!(transform.ops.len(), 1);
    if let rustkit_css::TransformOp::Scale(sx, sy) = transform.ops[0] {
        assert_eq!(sx, 1.5);
        assert_eq!(sy, 1.5);
    } else {
        panic!("Expected Scale");
    }

    // Test rotate
    let transform = parse_transform("rotate(45deg)").unwrap();
    assert_eq!(transform.ops.len(), 1);
    if let rustkit_css::TransformOp::Rotate(angle) = transform.ops[0] {
        assert!((angle - 45.0).abs() < 0.01);
    } else {
        panic!("Expected Rotate");
    }

    // Test multiple transforms
    let transform = parse_transform("translateX(10px) scale(2) rotate(90deg)").unwrap();
    assert_eq!(transform.ops.len(), 3);
}

#[test]
fn test_parse_transform_origin() {
    // Test center
    let origin = parse_transform_origin("center").unwrap();
    assert_eq!(origin.x, rustkit_css::Length::Percent(50.0));
    assert_eq!(origin.y, rustkit_css::Length::Percent(50.0));

    // Test top left
    let origin = parse_transform_origin("top left").unwrap();
    assert_eq!(origin.x, rustkit_css::Length::Percent(0.0));
    assert_eq!(origin.y, rustkit_css::Length::Percent(0.0));

    // Test pixel values
    let origin = parse_transform_origin("10px 20px").unwrap();
    assert_eq!(origin.x, rustkit_css::Length::Px(10.0));
    assert_eq!(origin.y, rustkit_css::Length::Px(20.0));
}

#[test]
fn test_parse_timing_function() {
    assert!(matches!(
        parse_timing_function("ease"),
        rustkit_css::TimingFunction::Ease
    ));
    assert!(matches!(
        parse_timing_function("linear"),
        rustkit_css::TimingFunction::Linear
    ));
    assert!(matches!(
        parse_timing_function("ease-in"),
        rustkit_css::TimingFunction::EaseIn
    ));
    assert!(matches!(
        parse_timing_function("ease-out"),
        rustkit_css::TimingFunction::EaseOut
    ));

    // Test cubic-bezier
    if let rustkit_css::TimingFunction::CubicBezier(x1, y1, x2, y2) =
        parse_timing_function("cubic-bezier(0.1, 0.2, 0.3, 0.4)")
    {
        assert!((x1 - 0.1).abs() < 0.01);
        assert!((y1 - 0.2).abs() < 0.01);
        assert!((x2 - 0.3).abs() < 0.01);
        assert!((y2 - 0.4).abs() < 0.01);
    } else {
        panic!("Expected CubicBezier");
    }
}

#[test]
fn test_engine_config_for_parity() {
    let config = EngineConfig::for_parity_testing();
    assert!(config.disable_animations);
}

#[test]
fn test_parse_linear_gradient() {
    // Test simple linear gradient
    let gradient = parse_gradient("linear-gradient(to right, #ff0000 0%, #0000ff 100%)");
    assert!(gradient.is_some(), "Should parse simple linear gradient");

    if let Some(rustkit_css::Gradient::Linear(linear)) = gradient {
        assert_eq!(linear.direction, rustkit_css::GradientDirection::ToRight);
        assert_eq!(linear.stops.len(), 2);
        assert_eq!(
            linear.stops[0].color,
            rustkit_css::Color::from_rgb(255, 0, 0)
        );
        assert_eq!(
            linear.stops[0].position,
            Some(rustkit_css::StopPosition::Percent(0.0))
        );
        assert_eq!(
            linear.stops[1].color,
            rustkit_css::Color::from_rgb(0, 0, 255)
        );
        assert_eq!(
            linear.stops[1].position,
            Some(rustkit_css::StopPosition::Percent(1.0))
        );
    } else {
        panic!("Expected Linear gradient");
    }

    // Test with angle
    let gradient = parse_gradient("linear-gradient(45deg, red 0%, blue 100%)");
    assert!(gradient.is_some(), "Should parse gradient with angle");

    if let Some(rustkit_css::Gradient::Linear(linear)) = gradient {
        assert!(
            matches!(linear.direction, rustkit_css::GradientDirection::Angle(a) if (a - 45.0).abs() < 0.01)
        );
    } else {
        panic!("Expected Linear gradient with angle");
    }

    // Test default direction (to bottom)
    let gradient = parse_gradient("linear-gradient(#667eea, #764ba2)");
    assert!(
        gradient.is_some(),
        "Should parse gradient without direction"
    );

    if let Some(rustkit_css::Gradient::Linear(linear)) = gradient {
        assert_eq!(linear.direction, rustkit_css::GradientDirection::ToBottom);
    } else {
        panic!("Expected Linear gradient with default direction");
    }
}

#[test]
fn radial_gradient_size_is_parsed() {
    use rustkit_css::{RadialShape as S, RadialSize as Z};
    let cases = [
        ("radial-gradient(ellipse closest-side at top, cyan, blue)", S::Ellipse, Z::ClosestSide),
        ("radial-gradient(ellipse farthest-side at top, cyan, blue)", S::Ellipse, Z::FarthestSide),
        ("radial-gradient(closest-corner, cyan, blue)", S::Ellipse, Z::ClosestCorner),
        ("radial-gradient(circle farthest-side, cyan, blue)", S::Circle, Z::FarthestSide),
        ("radial-gradient(40px, cyan, blue)", S::Circle, Z::Explicit(40.0, 40.0)),
        ("radial-gradient(60px 30px at 10% 20%, cyan, blue)", S::Ellipse, Z::Explicit(60.0, 30.0)),
        ("radial-gradient(at top, cyan, blue)", S::Ellipse, Z::FarthestCorner),
        ("radial-gradient(cyan, blue)", S::Ellipse, Z::FarthestCorner),
    ];
    for (css, shape, size) in cases {
        match parse_gradient(css) {
            Some(rustkit_css::Gradient::Radial(r)) => {
                assert_eq!((r.shape, r.size), (shape, size), "{}", css);
                assert_eq!(r.stops.len(), 2, "{}", css);
            }
            other => panic!("{}: {:?}", css, other),
        }
    }
}

#[test]
fn test_parse_radial_gradient() {
    // Test simple radial gradient
    let gradient =
        parse_gradient("radial-gradient(circle at center, #667eea 0%, #764ba2 100%)");
    assert!(gradient.is_some(), "Should parse radial gradient");

    if let Some(rustkit_css::Gradient::Radial(radial)) = gradient {
        assert_eq!(radial.shape, rustkit_css::RadialShape::Circle);
        assert_eq!(radial.stops.len(), 2);
    } else {
        panic!("Expected Radial gradient");
    }

    // Test ellipse
    let gradient =
        parse_gradient("radial-gradient(ellipse at top left, #f093fb 0%, #f5576c 100%)");
    assert!(gradient.is_some(), "Should parse ellipse radial gradient");

    if let Some(rustkit_css::Gradient::Radial(radial)) = gradient {
        assert_eq!(radial.shape, rustkit_css::RadialShape::Ellipse);
        assert!(
            (radial.center.0 - 0.0).abs() < 0.01,
            "center.0 should be 0.0 for left"
        );
        assert!(
            (radial.center.1 - 0.0).abs() < 0.01,
            "center.1 should be 0.0 for top"
        );
    } else {
        panic!("Expected Radial gradient with ellipse");
    }

    // Regression: `at top right` is an ASYMMETRIC keyword position, so it
    // exposes the axis-routing bug that `top left` (swap-invariant) hides.
    // `top right` must be x=right=1.0, y=top=0.0 — NOT (0.0,1.0)=bottom-left.
    // This is the settings-page body glow (radial ... at top right, #0f172a).
    let center_of = |css: &str| -> (f32, f32) {
        match parse_gradient(css) {
            Some(rustkit_css::Gradient::Radial(r)) => r.center,
            other => panic!("expected radial gradient, got {:?}", other.is_some()),
        }
    };
    let approx =
        |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01;

    let tr = center_of("radial-gradient(circle at top right, #06b6d4, transparent 40%)");
    assert!(
        approx(tr, (1.0, 0.0)),
        "at top right => (1.0,0.0), got {:?}",
        tr
    );

    // Keyword order must not matter: `right top` == `top right`.
    let rt = center_of("radial-gradient(circle at right top, #06b6d4, transparent 40%)");
    assert!(
        approx(rt, (1.0, 0.0)),
        "at right top => (1.0,0.0), got {:?}",
        rt
    );

    // `bottom left` — the other asymmetric pair.
    let bl = center_of("radial-gradient(circle at bottom left, #06b6d4, transparent)");
    assert!(
        approx(bl, (0.0, 1.0)),
        "at bottom left => (0.0,1.0), got {:?}",
        bl
    );

    // `center right` => right-center; `top center` => top-center.
    let cr = center_of("radial-gradient(circle at center right, #06b6d4, transparent)");
    assert!(
        approx(cr, (1.0, 0.5)),
        "at center right => (1.0,0.5), got {:?}",
        cr
    );
    let tc = center_of("radial-gradient(circle at top center, #06b6d4, transparent)");
    assert!(
        approx(tc, (0.5, 0.0)),
        "at top center => (0.5,0.0), got {:?}",
        tc
    );

    // Numeric values stay positional (first = x, second = y).
    let pct = center_of("radial-gradient(circle at 25% 75%, #06b6d4, transparent)");
    assert!(
        approx(pct, (0.25, 0.75)),
        "at 25% 75% => (0.25,0.75), got {:?}",
        pct
    );
}

#[test]
fn test_parse_color_stop() {
    // Test color with percentage position
    let stop = parse_color_stop("#ff0000 50%");
    assert!(stop.is_some());
    let stop = stop.unwrap();
    assert_eq!(stop.color, rustkit_css::Color::from_rgb(255, 0, 0));
    assert_eq!(stop.position, Some(rustkit_css::StopPosition::Percent(0.5)));

    // Test color without position
    let stop = parse_color_stop("blue");
    assert!(stop.is_some());
    let stop = stop.unwrap();
    assert_eq!(stop.color, rustkit_css::Color::from_rgb(0, 0, 255));
    assert_eq!(stop.position, None);

    // Test rgba color with position
    let stop = parse_color_stop("rgba(255, 255, 255, 0.5) 25%");
    assert!(stop.is_some());
    let stop = stop.unwrap();
    assert_eq!(stop.color.r, 255);
    assert_eq!(stop.color.g, 255);
    assert_eq!(stop.color.b, 255);
    assert!((stop.color.a - 0.5).abs() < 0.01);
    assert_eq!(
        stop.position,
        Some(rustkit_css::StopPosition::Percent(0.25))
    );
}

#[test]
fn border_radius_shorthand_expands_one_to_four_values() {
    use rustkit_css::Length::{Percent, Px};
    let circular = |value: &str| {
        parse_border_radius_shorthand(value).map(|corners| {
            corners.map(|c| {
                assert_eq!(
                    c.horizontal, c.vertical,
                    "{value}: no slash, one radius per corner"
                );
                c.horizontal
            })
        })
    };
    assert_eq!(circular("8px"), Some([Px(8.0), Px(8.0), Px(8.0), Px(8.0)]));
    assert_eq!(
        circular("8px 8px 0 0"),
        Some([Px(8.0), Px(8.0), Px(0.0), Px(0.0)])
    );
    assert_eq!(
        circular("1px 2px"),
        Some([Px(1.0), Px(2.0), Px(1.0), Px(2.0)])
    );
    assert_eq!(
        circular("1px 2px 3px"),
        Some([Px(1.0), Px(2.0), Px(3.0), Px(2.0)])
    );
    assert_eq!(parse_border_radius_shorthand("1px 2px 3px 4px 5px"), None);
    assert_eq!(parse_border_radius_shorthand("8px bogus"), None);
    assert_eq!(parse_border_radius_shorthand("-8px"), None);

    // `h / v`: each side of the slash expands on its own.
    let pairs = |value: &str| {
        parse_border_radius_shorthand(value)
            .map(|corners| corners.map(|c| (c.horizontal, c.vertical)))
    };
    assert_eq!(
        pairs("50px / 25px"),
        Some([
            (Px(50.0), Px(25.0)),
            (Px(50.0), Px(25.0)),
            (Px(50.0), Px(25.0)),
            (Px(50.0), Px(25.0)),
        ])
    );
    assert_eq!(
        pairs("1px 2px 3px 4px/50% 6px"),
        Some([
            (Px(1.0), Percent(50.0)),
            (Px(2.0), Px(6.0)),
            (Px(3.0), Percent(50.0)),
            (Px(4.0), Px(6.0)),
        ])
    );
    assert_eq!(parse_border_radius_shorthand("1px / 2px / 3px"), None);
    assert_eq!(parse_border_radius_shorthand("1px /"), None);
    assert_eq!(parse_border_radius_shorthand("/ 1px"), None);
}

#[test]
fn a_corner_longhand_takes_one_or_two_radii() {
    use rustkit_css::Length::{Percent, Px};
    let pair = |value: &str| parse_corner_radius(value).map(|c| (c.horizontal, c.vertical));
    assert_eq!(pair("10px"), Some((Px(10.0), Px(10.0))));
    assert_eq!(pair("10px 20%"), Some((Px(10.0), Percent(20.0))));
    assert_eq!(pair("10px 20px 30px"), None);
    assert_eq!(pair("10px / 20px"), None);
    assert_eq!(pair(""), None);
}

#[test]
fn test_split_by_comma() {
    // Simple case
    let parts = split_by_comma("a, b, c");
    assert_eq!(parts, vec!["a", " b", " c"]);

    // With nested parentheses
    let parts = split_by_comma("rgb(255, 0, 0), blue, rgba(0, 255, 0, 0.5)");
    assert_eq!(parts.len(), 3);
    assert_eq!(parts[0], "rgb(255, 0, 0)");
    assert_eq!(parts[1].trim(), "blue");
    assert_eq!(parts[2].trim(), "rgba(0, 255, 0, 0.5)");
}

#[test]
fn test_selector_specificity() {
    // Test type selector: (0, 0, 1)
    assert_eq!(SelectorMatcher.selector_specificity("div"), (0, 0, 1));
    assert_eq!(SelectorMatcher.selector_specificity("p"), (0, 0, 1));

    // Test class selector: (0, 1, 0)
    assert_eq!(SelectorMatcher.selector_specificity(".class"), (0, 1, 0));
    assert_eq!(SelectorMatcher.selector_specificity(".a.b"), (0, 2, 0));

    // Test ID selector: (1, 0, 0)
    assert_eq!(SelectorMatcher.selector_specificity("#id"), (1, 0, 0));

    // Test combined selectors
    assert_eq!(SelectorMatcher.selector_specificity("div.class"), (0, 1, 1));
    assert_eq!(SelectorMatcher.selector_specificity("div#id"), (1, 0, 1));
    assert_eq!(SelectorMatcher.selector_specificity("#id.class"), (1, 1, 0));

    // Test pseudo-classes: (0, 1, 0) each
    assert_eq!(SelectorMatcher.selector_specificity(":hover"), (0, 1, 0));
    assert_eq!(SelectorMatcher.selector_specificity(":first-child"), (0, 1, 0));
    assert_eq!(SelectorMatcher.selector_specificity("div:first-child"), (0, 1, 1));

    // Test pseudo-elements: (0, 0, 1) each
    assert_eq!(SelectorMatcher.selector_specificity("::before"), (0, 0, 1));
    assert_eq!(SelectorMatcher.selector_specificity("div::before"), (0, 0, 2));

    // Test attribute selectors: (0, 1, 0) each
    assert_eq!(SelectorMatcher.selector_specificity("[type]"), (0, 1, 0));
    assert_eq!(SelectorMatcher.selector_specificity("[type=text]"), (0, 1, 0));
    assert_eq!(SelectorMatcher.selector_specificity("input[type=text]"), (0, 1, 1));

    // Test descendant selectors
    assert_eq!(SelectorMatcher.selector_specificity("body div"), (0, 0, 2));
    assert_eq!(SelectorMatcher.selector_specificity("body .class"), (0, 1, 1));
    assert_eq!(SelectorMatcher.selector_specificity("#id .class div"), (1, 1, 1));

    // Test :not() - adds specificity of argument
    assert_eq!(SelectorMatcher.selector_specificity(":not(.class)"), (0, 1, 0));
    assert_eq!(SelectorMatcher.selector_specificity("div:not(.class)"), (0, 1, 1));

    // Test universal selector: (0, 0, 0)
    assert_eq!(SelectorMatcher.selector_specificity("*"), (0, 0, 0));

    // Test complex selectors
    assert_eq!(SelectorMatcher.selector_specificity("div.a.b#id:hover"), (1, 3, 1));

    // Test ID beats multiple classes
    let id_spec = SelectorMatcher.selector_specificity("#test");
    let multi_class_spec = SelectorMatcher.selector_specificity(".a.b.c.d.e");
    assert!(
        id_spec > multi_class_spec,
        "ID should beat multiple classes"
    );
}

#[test]
fn specificity_of_is_and_not_with_whitespace_inside_the_parens() {
    // nytimes: newlines inside `:is(...)`. The old splitter cut on the
    // comma inside the parens, then on the whitespace, and panicked on
    // the `:is(` fragment.
    assert_eq!(SelectorMatcher.selector_specificity(":is( a, b)"), (0, 0, 1));
    assert_eq!(SelectorMatcher.selector_specificity(":is(
  #a,
  .b
) c"), (1, 0, 1));
    assert_eq!(SelectorMatcher.selector_specificity(":not( .x )"), (0, 1, 0));
    assert_eq!(SelectorMatcher.selector_specificity(":where( #a, .b )"), (0, 0, 0));
    // Descendants and combinators still count, with any spacing.
    assert_eq!(SelectorMatcher.selector_specificity("div  >  .a ~ #b"), (1, 1, 1));
    assert_eq!(SelectorMatcher.selector_specificity("ul li a"), (0, 0, 3));
    // A list still takes its most specific member, split at the top level.
    assert_eq!(SelectorMatcher.selector_specificity(":is(a, b), #c"), (1, 0, 0));
}

#[test]
fn an_unclosed_functional_pseudo_class_does_not_panic() {
    // Malformed input must not take the whole page down.
    assert_eq!(SelectorMatcher.selector_specificity(":is("), (0, 0, 0));
    assert_eq!(SelectorMatcher.selector_specificity(":not("), (0, 0, 0));
    // The unclosed argument is dropped, not counted; only the `a` remains.
    assert_eq!(SelectorMatcher.selector_specificity("a :is( b"), (0, 0, 1));
}

#[test]
fn a_list_scores_the_max_of_its_member_specificities() {
    // build_rule_index takes a list's specificity from the members it
    // has already scored instead of rescanning the whole selector.
    for sel in [
        "a, .b, #c",
        " ul li ,  .x > .y ",
        ":is(a, b), #c",
        ":is( #a, .b ) c, d",
        "[data-x=\"a,b\"], .c",
        "a:not(.x, .y), b",
        "a,,b",
    ] {
        let members = SelectorMatcher.list_member_specificity(sel.trim());
        let max = members.iter().map(|&(_, spec)| spec).max();
        assert_eq!(max, Some(SelectorMatcher.selector_specificity(sel)), "{sel}");
    }
    // A single selector has no members and is scored whole.
    assert!(SelectorMatcher.list_member_specificity(":is(a, b)").is_empty());
    assert!(SelectorMatcher.list_member_specificity("div > p").is_empty());
}
