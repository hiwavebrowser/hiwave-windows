
#[test]
fn test_engine_view_id_uniqueness() {
    let id1 = EngineViewId::new();
    let id2 = EngineViewId::new();
    assert_ne!(id1, id2);
}

fn record(tag: &str, id: Option<&str>, classes: &[&str]) -> StyleRecord {
    StyleRecord {
        tag: tag.to_string(),
        id: id.map(str::to_string),
        classes: classes.iter().map(|c| c.to_string()).collect(),
        declarations: Vec::new(),
        computed: Vec::new(),
    }
}

#[test]
fn simple_selector_matches_tag_class_and_id() {
    let hero = record("div", Some("main"), &["hero", "wide"]);

    assert!(SimpleSelector::parse(".hero").unwrap().matches(&hero));
    assert!(SimpleSelector::parse("div").unwrap().matches(&hero));
    assert!(SimpleSelector::parse("#main").unwrap().matches(&hero));
    assert!(SimpleSelector::parse("div.hero").unwrap().matches(&hero));
    // Every class in the query must be present, not just one.
    assert!(SimpleSelector::parse(".hero.wide").unwrap().matches(&hero));
    assert!(!SimpleSelector::parse(".hero.narrow").unwrap().matches(&hero));
    assert!(!SimpleSelector::parse("span.hero").unwrap().matches(&hero));
    assert!(!SimpleSelector::parse("#other").unwrap().matches(&hero));
}

#[test]
fn simple_selector_refuses_what_it_cannot_answer() {
    // Combinators, attribute and pseudo selectors need tree/state context
    // the style trace does not keep. Refusing them is the contract: an
    // approximate match would answer a different question invisibly.
    for unsupported in [
        "div p", "div > p", "div + p", "div ~ p", "a, b", "[type=text]",
        "a:hover", "*", "", "   ", ".", "#",
    ] {
        assert!(
            SimpleSelector::parse(unsupported).is_none(),
            "should have refused {unsupported:?}"
        );
    }
}

#[test]
fn test_engine_config_default() {
    let config = EngineConfig::default();
    assert!(config.javascript_enabled);
    assert!(config.cookies_enabled);
}

#[test]
fn test_engine_builder() {
    let builder = EngineBuilder::new()
        .user_agent("Test/1.0")
        .javascript_enabled(false);

    assert_eq!(builder.config.user_agent, "Test/1.0");
    assert!(!builder.config.javascript_enabled);
}

/// A new document must not inherit the previous document's stylesheets.
///
/// T-RED: with the `load_html` clear removed, this fails — the view still
/// reports the stale sheet after loading unrelated inline content, which
/// is a cross-document style leak (the new page renders under the old
/// page's rules and nothing logs it).
///
/// Reported across the fleet by Athena from hiwave-windows #54 -> #59.
/// This tree is the one that shape was ported FROM, so it had the defect
/// first; the reference tree being wrong is exactly why a port finding
/// has to be checked upstream instead of assumed local.
// REQUIRES: cargo test -p rustkit-engine --features headless
//
// `headless` is not a default feature, and I checked rather than assumed:
// `cargo test --workspace` does NOT compile this test in — feature
// unification from parity-capture does not reach this crate's own lib-test
// target, so the workspace run reports it as "0 tests" with no warning.
// Stated here because a gated test that nobody notices is skipped provides
// the appearance of coverage and none of the substance, which is the same
// defect class as everything else this engine keeps getting caught by.
//
// This is a live argument for the workspace test gate that CI still does
// not have (CI builds one crate of 38 and runs no tests at all).
#[cfg(feature = "headless")]
#[test]
fn load_html_does_not_inherit_the_previous_documents_stylesheets() {
    let mut engine = match EngineBuilder::new().javascript_enabled(false).build() {
        Ok(e) => e,
        Err(_) => return, // no GPU adapter in this environment; nothing to assert
    };
    let bounds = rustkit_viewhost::Bounds {
        x: 0,
        y: 0,
        width: 400,
        height: 300,
    };
    let id = match engine.create_headless_view(bounds) {
        Ok(id) => id,
        Err(_) => return,
    };

    // Stand in for "a previous document brought stylesheets with it".
    // Asserting the setup took effect first, so a later green cannot come
    // from the field having been empty all along — that would make this
    // test pass for the wrong reason.
    engine
        .views
        .get_mut(&id)
        .expect("view exists")
        .external_stylesheets = Rc::new(vec![Stylesheet::default()]);
    assert_eq!(
        engine.views[&id].external_stylesheets.len(),
        1,
        "setup failed: the stale sheet was never installed, so this test would be vacuous"
    );

    engine
        .load_html(id, "<html><body><p>unrelated</p></body></html>")
        .expect("inline load succeeds");

    assert!(
        engine.views[&id].external_stylesheets.is_empty(),
        "load_html left {} stylesheet(s) from the previous document on the view — \
         cross-document style leak",
        engine.views[&id].external_stylesheets.len()
    );
}

/// An engine with nothing but what layout needs.
///
/// `None` means this machine has no GPU adapter. Callers must NOT treat
/// that as a pass on a platform where an adapter is guaranteed — see
/// `a_replaced_element_is_built_with_its_element_identity`.
fn layout_only_engine() -> Option<Engine> {
    let compositor = crate::test_compositor().ok()?;
    let (event_tx, event_rx) = tokio::sync::mpsc::unbounded_channel();
    Some(Engine {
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
        loader: Arc::new(
            ResourceLoader::new(LoaderConfig::default()).expect("Failed to create loader"),
        ),
        event_tx,
        event_rx: Some(event_rx),
        lctx: Rc::new(layout_ctx::LayoutCtx::default()),
    })
}

/// Replaced elements and form controls are built by branches that return
/// BEFORE the general element path, so they carried no identity: every
/// `<img>` and `<input>` in the corpus reached the geometry oracle as a
/// `missing_box` join failure and was never compared at all.
///
/// The export-side tests above did not catch it — they hand-set an
/// identity and asserted the JSON carries it, which it always did. Only
/// the production build path can say whether one is ever set.
///
/// A GPU-less machine cannot build a layout tree, so this returns early
/// there rather than pretending. On macOS — the platform this campaign
/// measures, and the one the parity swarm runs on in CI — a missing
/// adapter FAILS: a guard that skips itself is not a pass.
///
/// The skip is LOUD, and that is the point rather than politeness. A
/// mutation sweep on 2026-09-01 recorded this guard as a SURVIVOR —
/// deleting the `attach_identity` call on the `<img>` build path left the
/// whole suite green — and the survival was an artefact of the runner:
/// the trench seat has a software Vulkan adapter (SwiftShader, shipped
/// with the bundled Playwright Chromium) that `cargo test` does not see
/// unless `VK_ICD_FILENAMES` points at it. With
///
/// ```sh
/// VK_ICD_FILENAMES=/opt/pw-browsers/chromium-1194/chrome-linux/vk_swiftshader_icd.json \
///     cargo test -p rustkit-engine --lib
/// ```
///
/// the same probe is RED. A silently-skipped guard and a passing guard
/// print the same word, so the run says which one it was.
#[test]
fn a_replaced_element_is_built_with_its_element_identity() {
    let engine = match layout_only_engine() {
        Some(engine) => engine,
        None => {
            if cfg!(target_os = "macos") {
                panic!(
                    "no GPU adapter on a macOS runner — this guard cannot \
                     report a pass without building a layout tree"
                );
            }
            eprintln!(
                "SKIPPED a_replaced_element_is_built_with_its_element_identity: \
                 no GPU adapter, so no layout tree was built and NOTHING was \
                 asserted. Re-run with VK_ICD_FILENAMES set to a software \
                 Vulkan ICD to make this guard actually execute."
            );
            return;
        }
    };

    let html = r#"<!DOCTYPE html><html><body>
        <div class="container">
          <img class="test-img" src="data:image/gif;base64,R0lGODlhAQABAAAAACw=">
        </div>
        <input type="text" name="q">
        <button>Go</button>
        <select><option>a</option></select>
        <textarea>t</textarea>
    </body></html>"#;
    let document = Rc::new(Document::parse_html(html).expect("parse"));
    let layout = engine.build_layout_from_document(&document, &[]);

    let mut found: Vec<(String, String)> = Vec::new();
    fn collect(b: &LayoutBox, out: &mut Vec<(String, String)>) {
        if matches!(
            b.box_type,
            BoxType::Image { .. } | BoxType::FormControl(_)
        ) {
            let identity = b
                .identity()
                .unwrap_or_else(|| panic!("replaced/form-control box built with no identity — the geometry oracle cannot join it"));
            out.push((identity.tag.clone(), identity.selector.clone()));
        }
        for c in &b.children {
            collect(c, out);
        }
    }
    collect(&layout, &mut found);

    // An identity with an EMPTY selector is worse than none: it joins
    // nothing, and the box is then reported as a phantom Chrome collapsed
    // rather than excluded. Boxes above `body` have no Chrome-side path.
    fn assert_no_empty_key(b: &LayoutBox) {
        if let Some(identity) = b.identity() {
            assert!(
                !identity.selector.is_empty(),
                "a box was stamped with an empty join key (tag {:?})",
                identity.tag
            );
        }
        for c in &b.children {
            assert_no_empty_key(c);
        }
    }
    assert_no_empty_key(&layout);

    let tags: Vec<&str> = found.iter().map(|(t, _)| t.as_str()).collect();
    for expected in ["img", "input", "button", "select", "textarea"] {
        assert!(
            tags.contains(&expected),
            "<{expected}> produced no identified box; found {found:?}"
        );
    }
    let img = found
        .iter()
        .find(|(t, _)| t == "img")
        .expect("img identity");
    assert_eq!(
        img.1, "body > div.container > img.test-img",
        "the image's join key must be the selector Chrome's capture reports"
    );
}

/// An inline `<svg>` is built by its OWN early-return branch, below the
/// `<img>` one and above the general element path, and it carried no
/// identity on either of its two exits. So the one case in the gating
/// corpus with an inline svg — `shelf` — reached the geometry oracle with
/// its `<svg>` filed as a `missing_box` join failure and never compared,
/// while the box RustKit actually computed for it was
/// `{x: 29, y: 67.5, w: 14, h: 14}` — Chrome's rect to the bit
/// (`baselines/chrome-148/builtins/shelf/layout-rects.json`). The
/// geometry was already right; the instrument could not see it.
///
/// The branch has TWO exits and they need separate cover: a cache HIT
/// builds `BoxType::Image` (sized from the parsed document), a MISS
/// builds `BoxType::Block`. `a_replaced_element_is_built_with_its_element_identity`
/// cannot stand in for either — it collects `Image | FormControl` boxes,
/// so the miss path's `Block` is invisible to it, and with an empty
/// `svg_cache` the miss path is the only one an engine built by
/// `layout_only_engine()` ever takes.
///
/// The skip is LOUD for the same reason as the guard above: on macOS a
/// missing adapter FAILS, because a guard that skips itself prints the
/// same word as one that passed.
#[test]
fn an_inline_svg_is_built_with_its_element_identity() {
    let engine = match layout_only_engine() {
        Some(engine) => engine,
        None => {
            if cfg!(target_os = "macos") {
                panic!(
                    "no GPU adapter on a macOS runner — this guard cannot \
                     report a pass without building a layout tree"
                );
            }
            eprintln!(
                "SKIPPED an_inline_svg_is_built_with_its_element_identity: \
                 no GPU adapter, so no layout tree was built and NOTHING was \
                 asserted. Re-run with VK_ICD_FILENAMES set to a software \
                 Vulkan ICD to make this guard actually execute."
            );
            return;
        }
    };

    // `shelf`'s markup, which is what the corpus measures.
    let html = r#"<!DOCTYPE html><html><body>
        <div class="command-palette">
          <div class="command-input-wrapper">
            <svg class="command-input-icon" width="14" height="14" viewBox="0 0 24 24">
              <circle cx="11" cy="11" r="8"/>
              <path d="M21 21l-4.35-4.35"/>
            </svg>
          </div>
        </div>
    </body></html>"#;
    let document = Rc::new(Document::parse_html(html).expect("parse"));

    const EXPECTED: &str = "body > div.command-palette > div.command-input-wrapper > svg";

    fn svg_identities(b: &LayoutBox, out: &mut Vec<(String, String)>) {
        if let Some(identity) = b.identity() {
            if identity.tag == "svg" {
                out.push((identity.selector.clone(), format!("{:?}", b.box_type)));
            }
        }
        for c in &b.children {
            svg_identities(c, out);
        }
    }

    // Exit 1: cache MISS — nothing has parsed the subtree, so the branch
    // builds a plain Block. An empty svg_cache is the default state of
    // `layout_only_engine()`.
    assert!(
        engine.lctx.svg_cache.borrow().is_empty(),
        "this half of the guard is only meaningful on a cache miss"
    );
    let miss = engine.build_layout_from_document(&document, &[]);
    let mut found = Vec::new();
    svg_identities(&miss, &mut found);
    assert_eq!(
        found.len(),
        1,
        "a cache-miss inline <svg> must still produce exactly one \
         identified box; the geometry oracle cannot join it otherwise \
         (found {found:?})"
    );
    assert_eq!(
        found[0].0, EXPECTED,
        "the svg's join key must be the selector Chrome's capture reports"
    );

    // Exit 2: cache HIT — the pre-pass has parsed the subtree, so the
    // branch builds an Image sized from the viewBox. This is the exit the
    // real engine takes on every relayout, and the one the `shelf`
    // capture went through.
    engine.lctx.cache_inline_svgs(&document, None);
    assert!(
        !engine.lctx.svg_cache.borrow().is_empty(),
        "the pre-pass did not parse the subtree, so the cache-hit exit \
         was never entered and this half asserted nothing"
    );
    let hit = engine.build_layout_from_document(&document, &[]);
    let mut found = Vec::new();
    svg_identities(&hit, &mut found);
    assert_eq!(
        found.len(),
        1,
        "a cached inline <svg> must produce exactly one identified box \
         (found {found:?})"
    );
    assert_eq!(
        found[0].0, EXPECTED,
        "the svg's join key must be the selector Chrome's capture reports"
    );
    assert!(
        found[0].1.starts_with("Image"),
        "the cache-hit exit must be the one under test — a Block here \
         means the subtree did not parse and the miss path ran twice \
         (box type {:?})",
        found[0].1
    );

    // An identity with an EMPTY selector joins nothing and is reported as
    // a phantom rather than excluded, so it is worse than none.
    fn assert_no_empty_key(b: &LayoutBox) {
        if let Some(identity) = b.identity() {
            assert!(
                !identity.selector.is_empty(),
                "a box was stamped with an empty join key (tag {:?})",
                identity.tag
            );
        }
        for c in &b.children {
            assert_no_empty_key(c);
        }
    }
    assert_no_empty_key(&hit);
}

/// `<svg><use href="#icon">` whose target lives in ANOTHER, hidden
/// `<svg>` (the sprite-sheet idiom; the 2026-10-06 diagnostics repro).
/// The icon's parse markup must carry the referenced element so the use
/// resolves, and the sprite sheet must paint nothing by itself. Pure
/// markup + rustkit-svg: no GPU engine needed.
#[test]
fn inline_svg_use_resolves_a_target_in_another_svg() {
    let html = r##"<!DOCTYPE html><html><body>
        <svg style="display:none">
          <defs><g id="icon"><circle cx="25" cy="25" r="20" fill="green"/></g></defs>
        </svg>
        <svg width="50" height="50">
          <use href="#icon"/>
        </svg>
    </body></html>"##;
    let document = Rc::new(Document::parse_html(html).expect("parse"));
    let svgs = document.get_elements_by_tag_name("svg");
    assert_eq!(svgs.len(), 2);

    let green = |markup: &str| {
        let svg = rustkit_svg::SvgDocument::parse(markup).expect("svg parses");
        svg.render(0.0, 0.0, 50.0, 50.0)
            .iter()
            .filter(|c| match c {
                rustkit_layout::DisplayCommand::FillPolygon { color, .. }
                | rustkit_layout::DisplayCommand::FillCircle { color, .. } => {
                    (color.r, color.g, color.b) == (0, 128, 0)
                }
                _ => false,
            })
            .count()
    };

    let sheet = Engine::inline_svg_markup(&svgs[0]);
    assert_eq!(green(&sheet), 0, "the sprite sheet's <defs> must not paint: {sheet}");

    let icon = Engine::inline_svg_markup(&svgs[1]);
    assert!(icon.contains(r#"id="icon""#), "the referenced <g> must be appended: {icon}");
    assert!(green(&icon) > 0, "the circle must paint through the <use>: {icon}");
}

/// The same cross-svg reference spelled `xlink:href` (older sprite
/// markup), and an id that names an HTML element: only SVG elements are
/// appended as reference targets.
#[test]
fn inline_svg_use_by_xlink_href_appends_only_svg_targets() {
    let html = r##"<!DOCTYPE html><html><body>
        <div id="box"><p>not svg</p></div>
        <svg style="display:none"><symbol id="s" viewBox="0 0 10 10"><rect width="10" height="10" fill="#00ff00"/></symbol></svg>
        <svg width="20" height="20"><use xlink:href="#s" width="20" height="20"/><use href="#box"/></svg>
    </body></html>"##;
    let document = Rc::new(Document::parse_html(html).expect("parse"));
    let svgs = document.get_elements_by_tag_name("svg");
    let icon = Engine::inline_svg_markup(&svgs[1]);
    assert!(icon.contains(r#"id="s""#), "the xlink:href target must be appended: {icon}");
    assert!(!icon.contains("not svg"), "an HTML element is never a <use> target: {icon}");

    let svg = rustkit_svg::SvgDocument::parse(&icon).expect("svg parses");
    let rects: Vec<_> = svg
        .render(0.0, 0.0, 20.0, 20.0)
        .into_iter()
        .filter_map(|c| match c {
            rustkit_layout::DisplayCommand::FillRect { rect, .. } => Some((rect.x, rect.y, rect.width, rect.height)),
            _ => None,
        })
        .collect();
    assert_eq!(rects, vec![(0.0, 0.0, 20.0, 20.0)], "{icon}");
}

/// An inline `<svg>`'s SHAPE elements reach Chrome's baseline — the
/// capture is `getBoundingClientRect()` over `querySelectorAll('*')`, and
/// a rendered `<circle>` has a rect — but they generate no CSS box, so
/// they are absent from the layout tree by construction. `shelf`'s
/// `svg > circle` and `svg > path` were therefore `missing_box` join
/// failures that no engine fix could ever clear, which capped the metric:
/// the case could not reach geometry-green however correct the engine was.
///
/// This asserts the exported shapes against Chrome's COMMITTED numbers
/// (`baselines/chrome-148/builtins/shelf/layout-rects.json`, run
/// 37096150470 `macos-14`), not against a recomputation of the same
/// arithmetic this exporter does — the test would be circular otherwise.
/// The svg's content box is pinned to the one RustKit actually computed
/// for `shelf` (`{29, 67.5, 14, 14}`, itself bit-identical to Chrome's
/// rect), so what is under test is the viewBox mapping and the join key.
#[test]
fn inline_svg_shapes_are_exported_at_chromes_rects() {
    let engine = match layout_only_engine() {
        Some(engine) => engine,
        None => {
            if cfg!(target_os = "macos") {
                panic!(
                    "no GPU adapter on a macOS runner — this guard cannot \
                     report a pass without building a layout tree"
                );
            }
            eprintln!(
                "SKIPPED inline_svg_shapes_are_exported_at_chromes_rects: \
                 no GPU adapter, so no layout tree was built and NOTHING \
                 was asserted. Re-run with VK_ICD_FILENAMES set to a \
                 software Vulkan ICD to make this guard actually execute."
            );
            return;
        }
    };

    let html = r#"<!DOCTYPE html><html><body>
        <div class="command-palette">
          <div class="command-input-wrapper">
            <svg class="command-input-icon" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2">
              <circle cx="11" cy="11" r="8"/>
              <path d="M21 21l-4.35-4.35"/>
            </svg>
          </div>
        </div>
    </body></html>"#;
    let document = Rc::new(Document::parse_html(html).expect("parse"));
    engine.lctx.cache_inline_svgs(&document, None);
    let index = engine.inline_svg_shape_index(&document);
    assert_eq!(
        index.len(),
        1,
        "the subtree must be indexed under its content hash"
    );

    let mut layout = engine.build_layout_from_document(&document, &[]);

    // Pin the svg's content box to the one the macOS capture recorded, so
    // this guard measures the mapping and not the page's own layout.
    fn pin_svg_content(b: &mut LayoutBox) -> bool {
        if b.identity().map(|i| i.tag == "svg").unwrap_or(false) {
            b.dimensions.content.x = 29.0;
            b.dimensions.content.y = 67.5;
            b.dimensions.content.width = 14.0;
            b.dimensions.content.height = 14.0;
            return true;
        }
        b.children.iter_mut().any(pin_svg_content)
    }
    assert!(pin_svg_content(&mut layout), "no identified svg box");

    let json = layout_box_to_json_under(&layout, None, &index);

    // Collect every exported svg_shape, wherever it sits.
    fn shapes(v: &serde_json::Value, out: &mut Vec<serde_json::Value>) {
        if v.get("type").and_then(|t| t.as_str()) == Some("svg_shape") {
            out.push(v.clone());
        }
        if let Some(children) = v.get("children").and_then(|c| c.as_array()) {
            for c in children {
                shapes(c, out);
            }
        }
    }
    let mut found = Vec::new();
    shapes(&json, &mut found);
    assert_eq!(
        found.len(),
        2,
        "expected the circle and the path; got {found:#?}"
    );

    // Chrome's committed rects, verbatim from the baseline.
    let expected: [(&str, [f64; 4]); 2] = [
        (
            "body > div.command-palette > div.command-input-wrapper > svg > circle",
            [30.75, 69.25, 9.333332061767578, 9.333335876464844],
        ),
        (
            "body > div.command-palette > div.command-input-wrapper > svg > path",
            [
                38.712501525878906,
                77.2125015258789,
                2.5374984741210938,
                2.5374984741210938,
            ],
        ),
    ];

    for (selector, chrome) in expected {
        let shape = found
            .iter()
            .find(|s| s.get("selector").and_then(|v| v.as_str()) == Some(selector))
            .unwrap_or_else(|| {
                panic!("no exported shape joined on {selector}; got {found:#?}")
            });
        // Gate A reads `border_box` and falls back to `rect`; a shape has
        // one geometry and the two must not disagree.
        assert_eq!(
            shape["rect"], shape["border_box"],
            "a shape's two rects must be the same geometry"
        );
        for (axis, want) in ["x", "y", "width", "height"].iter().zip(chrome) {
            let got = shape["rect"][axis].as_f64().expect("numeric axis");
            assert!(
                (got - want).abs() < 0.01,
                "{selector} {axis}: exported {got}, Chrome {want} \
                 (Gate A's tolerance is 0.5px per box per axis)"
            );
        }
    }
}

/// Curved and arc paths get their TIGHT geometry bbox, as Chrome reports
/// it. Expected values are Chrome for Testing 148 `getBBox()` on the same
/// `d` strings (impl-board2 probe, 2026-11-08); they include the chrome
/// board's logo wave and the inspector's refresh and warning icons, which
/// were `missing_box` join failures on every chrome and inspector row.
#[test]
fn curved_and_arc_paths_report_chromes_tight_bbox() {
    let cases: [(&str, [f32; 4]); 9] = [
        ("M10 10 C 20 20, 40 20, 50 10", [10.0, 10.0, 40.0, 7.5]),
        ("M2 13C4 13 6 9 9 9C12 9 14 13 17 13C20 13 22 9 22 9", [2.0, 9.0, 20.0, 4.0]),
        ("M10 50 C 10 70 30 70 30 50 S 50 30 50 50", [10.0, 35.0, 40.0, 30.0]),
        ("M10 80 Q 30 100 50 80 T 90 80", [10.0, 70.0, 80.0, 20.0]),
        ("m10 30 q 20 -20 40 0 t 40 0", [10.0, 20.0, 80.0, 20.0]),
        (
            "M3.51 9a9 9 0 0 1 14.85-3.36L23 10M1 14l4.64 4.36A9 9 0 0 0 20.49 15",
            [1.0, 3.002364, 22.0, 17.995272],
        ),
        (
            "M10.29 3.86L1.82 18a2 2 0 0 0 1.71 3h16.94a2 2 0 0 0 1.71-3L13.71 3.86a2 2 0 0 0-3.42 0z",
            [1.551981, 2.897256, 20.896038, 18.102745],
        ),
        ("M60 60 A 20 10 30 1 1 90 70", [55.914055, 45.310505, 36.05552, 24.689495]),
        // Radii too small for the chord are scaled up (SVG 2 §9.5.1 step 3).
        ("M60 20 A 5 5 0 0 1 80 20", [60.0, 10.0, 20.0, 10.0]),
    ];
    for (d, want) in cases {
        let attrs: rustkit_dom::AttrMap =
            [("d".to_string(), d.to_string())].into_iter().collect();
        let got = svg_shape_user_bbox("path", &attrs)
            .unwrap_or_else(|| panic!("{d}: refused, Chrome reports {want:?}"));
        let got = [got.0, got.1, got.2, got.3];
        for (axis, (g, w)) in ["x", "y", "width", "height"].iter().zip(got.iter().zip(want)) {
            assert!((g - w).abs() < 1e-3, "{d} {axis}: {g} vs Chrome {w}");
        }
    }
}

/// The refusals, which are the load-bearing half: a shape this exporter
/// does not model EXACTLY must produce NO box, leaving Gate A to file it
/// as `missing_box` and score it UNMEASURED. "Unmeasured is never green"
/// is already enforced; a box emitted from arithmetic that is merely
/// close would be compared and believed instead.
#[test]
fn an_unmodelled_svg_shape_is_refused_rather_than_approximated() {
    let engine = match layout_only_engine() {
        Some(engine) => engine,
        None => {
            if cfg!(target_os = "macos") {
                panic!("no GPU adapter on a macOS runner");
            }
            eprintln!(
                "SKIPPED an_unmodelled_svg_shape_is_refused_rather_than_approximated: \
                 no GPU adapter, NOTHING asserted."
            );
            return;
        }
    };

    // An element carrying a transform this walk does not compose, a
    // <text> needing shaped glyph extents, and a <use> rustkit-svg's
    // renderer does not resolve. Plus one cubic Bezier (exported with its
    // TIGHT bbox, which is not its control points' bbox), one
    // straight-line path and one rect, which MUST come through — a
    // refusal that refuses everything would pass this test vacuously.
    let html = r##"<!DOCTYPE html><html><body>
        <svg width="100" height="100" viewBox="0 0 100 100">
          <path class="curve" d="M10 10 C 20 20, 40 20, 50 10"/>
          <rect class="shifted" x="1" y="1" width="5" height="5" transform="translate(3,3)"/>
          <text x="5" y="5">hi</text>
          <use href="#nope" x="1" y="1"/>
          <path class="straight" d="M10 10 L 30 40 Z"/>
          <rect class="plain" x="2" y="4" width="6" height="8"/>
        </svg>
    </body></html>"##;
    let document = Rc::new(Document::parse_html(html).expect("parse"));
    engine.lctx.cache_inline_svgs(&document, None);
    let index = engine.inline_svg_shape_index(&document);
    let entry = index.values().next().expect("one indexed subtree");

    let tags: Vec<&str> = entry.shapes.iter().map(|s| s.tag.as_str()).collect();
    let selectors: Vec<&str> = entry.shapes.iter().map(|s| s.selector.as_str()).collect();

    assert!(
        selectors.contains(&"path:nth-of-type(2)"),
        "the straight-line path must be exported, else this guard is \
         vacuous; got {selectors:?}"
    );
    assert!(
        selectors.contains(&"rect:nth-of-type(2)"),
        "the untransformed rect must be exported; got {selectors:?}"
    );
    let curve = entry
        .shapes
        .iter()
        .find(|s| s.selector == "path:nth-of-type(1)")
        .unwrap_or_else(|| panic!("the cubic path must be exported; got {selectors:?}"));
    // Chrome 148 getBBox(): 10,10 40x7.5 (control points would say 40x10).
    assert_eq!(
        (curve.x, curve.y, curve.width, curve.height),
        (10.0, 10.0, 40.0, 7.5)
    );
    assert!(
        !selectors.contains(&"rect:nth-of-type(1)"),
        "an element with a transform must be refused — this walk \
         composes none; got {selectors:?}"
    );
    assert!(
        !tags.contains(&"text"),
        "<text> needs shaped glyph extents and must be refused; got {tags:?}"
    );
    assert!(
        !tags.contains(&"use"),
        "<use> is unresolved in the renderer and must be refused; got {tags:?}"
    );
    assert_eq!(
        entry.shapes.len(),
        3,
        "exactly the three modelled shapes; got {selectors:?}"
    );

    // The straight path's bbox is the tight one: M10 10 L30 40 spans
    // 20x30 from (10,10). The curve's control-point bbox would have been
    // 40x10 from (10,10) — a box the shape never occupies.
    let straight = entry
        .shapes
        .iter()
        .find(|s| s.selector == "path:nth-of-type(2)")
        .expect("straight path");
    assert_eq!(
        (straight.x, straight.y, straight.width, straight.height),
        (10.0, 10.0, 20.0, 30.0)
    );
}

/// The two quantities `shelf` cannot distinguish, pinned on a case that
/// can. Both of these survived the first mutation sweep for the same
/// reason: `shelf`'s svg has NO padding or border, so its content box and
/// its border box are the same rect, and its `viewBox` is `0 0 24 24`, so
/// the origin shift is a no-op. A guard that only knows `shelf` cannot
/// tell the right implementation from either wrong one.
///
/// - M4: mapping from the BORDER box origin instead of the CONTENT box.
///   The SVG viewport is the content box — it is what `render_image`
///   passes to the painter as its container.
/// - M5: dropping the `viewBox` `min-x`/`min-y` origin shift, so a
///   viewBox that does not start at `0 0` paints offset by its own origin.
///
/// Construction: `viewBox="10 20 24 24"` over a 24x24 content box, so the
/// scale is exactly 1 and the arithmetic is readable. The circle's user
/// bbox is `(10, 20, 4, 4)` — precisely the viewBox's own origin — so the
/// one correct answer is the CONTENT box's origin and nothing else. With
/// M4 it lands at the border origin (left and up by padding+border); with
/// M5 it lands 10 right and 20 down.
#[test]
fn a_shape_at_the_viewbox_origin_paints_at_the_content_origin() {
    let engine = match layout_only_engine() {
        Some(engine) => engine,
        None => {
            if cfg!(target_os = "macos") {
                panic!("no GPU adapter on a macOS runner");
            }
            eprintln!(
                "SKIPPED a_shape_at_the_viewbox_origin_paints_at_the_content_origin: \
                 no GPU adapter, NOTHING asserted."
            );
            return;
        }
    };

    let html = r#"<!DOCTYPE html><html><body>
        <svg width="24" height="24" viewBox="10 20 24 24">
          <circle cx="12" cy="22" r="2"/>
        </svg>
    </body></html>"#;
    let document = Rc::new(Document::parse_html(html).expect("parse"));
    engine.lctx.cache_inline_svgs(&document, None);
    let index = engine.inline_svg_shape_index(&document);

    // The user-space bbox must be the viewBox's own origin, or the test
    // below is measuring something other than what its comment claims.
    let entry = index.values().next().expect("one indexed subtree");
    let circle = entry.shapes.first().expect("the circle");
    assert_eq!(
        (circle.x, circle.y, circle.width, circle.height),
        (10.0, 20.0, 4.0, 4.0),
        "the circle's user bbox must sit exactly at the viewBox origin"
    );

    let mut layout = engine.build_layout_from_document(&document, &[]);
    fn pin(b: &mut LayoutBox) -> bool {
        if b.identity().map(|i| i.tag == "svg").unwrap_or(false) {
            b.dimensions.content.x = 100.0;
            b.dimensions.content.y = 200.0;
            b.dimensions.content.width = 24.0;
            b.dimensions.content.height = 24.0;
            // Make the content box and the border box DIFFERENT rects,
            // which is the whole point of this guard.
            b.dimensions.padding.left = 5.0;
            b.dimensions.padding.top = 7.0;
            b.dimensions.border.left = 2.0;
            b.dimensions.border.top = 3.0;
            return true;
        }
        b.children.iter_mut().any(pin)
    }
    assert!(pin(&mut layout), "no identified svg box");
    let border = layout_border_box_of_svg(&layout);
    assert!(
        (border.x - 100.0).abs() > 0.5 && (border.y - 200.0).abs() > 0.5,
        "the border box must differ from the content box by more than \
         Gate A's tolerance, else M4 is still indistinguishable (border \
         {border:?})"
    );

    let json = layout_box_to_json_under(&layout, None, &index);
    fn first_shape(v: &serde_json::Value) -> Option<serde_json::Value> {
        if v.get("type").and_then(|t| t.as_str()) == Some("svg_shape") {
            return Some(v.clone());
        }
        v.get("children")
            .and_then(|c| c.as_array())
            .and_then(|cs| cs.iter().find_map(first_shape))
    }
    let shape = first_shape(&json).expect("an exported shape");
    for (axis, want) in [("x", 100.0), ("y", 200.0), ("width", 4.0), ("height", 4.0)] {
        let got = shape["rect"][axis].as_f64().expect("numeric axis");
        assert!(
            (got - want).abs() < 0.01,
            "{axis}: exported {got}, expected {want} — a shape at the \
             viewBox origin paints at the CONTENT box origin"
        );
    }
}

/// The svg box's border box, for the guard above.
fn layout_border_box_of_svg(b: &LayoutBox) -> rustkit_layout::Rect {
    if b.identity().map(|i| i.tag == "svg").unwrap_or(false) {
        return b.dimensions.border_box();
    }
    b.children
        .iter()
        .find_map(find_svg_border_box)
        .expect("no identified svg box in the tree")
}

/// A transform on a `<g>` must refuse the shapes BENEATH it too, not just
/// the `<g>` (which has no geometry of its own and so refuses silently
/// either way). Separate from the test above because that one puts the
/// transform on the shape itself, where a subtree bug cannot show.
#[test]
fn a_transformed_group_refuses_the_shapes_beneath_it() {
    let engine = match layout_only_engine() {
        Some(engine) => engine,
        None => {
            if cfg!(target_os = "macos") {
                panic!("no GPU adapter on a macOS runner");
            }
            eprintln!(
                "SKIPPED a_transformed_group_refuses_the_shapes_beneath_it: \
                 no GPU adapter, NOTHING asserted."
            );
            return;
        }
    };

    let html = r#"<!DOCTYPE html><html><body>
        <svg width="100" height="100" viewBox="0 0 100 100">
          <g transform="translate(10,10)"><circle cx="5" cy="5" r="2"/></g>
          <g><circle cx="7" cy="7" r="3"/></g>
        </svg>
    </body></html>"#;
    let document = Rc::new(Document::parse_html(html).expect("parse"));
    engine.lctx.cache_inline_svgs(&document, None);
    let index = engine.inline_svg_shape_index(&document);
    let entry = index.values().next().expect("one indexed subtree");

    let selectors: Vec<&str> = entry.shapes.iter().map(|s| s.selector.as_str()).collect();
    assert_eq!(
        selectors,
        vec!["g:nth-of-type(2) > circle"],
        "only the circle under the UNtransformed group may be exported"
    );
}

#[test]
fn test_layout_tree_from_document() {
    // Parse a simple HTML document
    let html = r#"<!DOCTYPE html>
        <html>
        <head><title>Test</title></head>
        <body>
            <h1>Hello World</h1>
            <p>This is a paragraph.</p>
        </body>
        </html>"#;

    let document = Document::parse_html(html).expect("Failed to parse HTML");
    let document = Rc::new(document);

    // Verify document structure
    assert!(document.body().is_some(), "Document should have a body");

    // Create a dummy engine - skip test if GPU is not available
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
        loader: Arc::new(
            ResourceLoader::new(LoaderConfig::default()).expect("Failed to create loader"),
        ),
        event_tx,
        event_rx: Some(event_rx),
        lctx: Rc::new(layout_ctx::LayoutCtx::default()),
    };

    // Build layout tree from document
    let layout = engine.build_layout_from_document(&document, &[]);

    // Verify layout tree is not empty
    assert!(
        !layout.children.is_empty(),
        "Layout tree should have children from body"
    );

    // The body should contain h1 and p elements
    let body_box = &layout.children[0];

    // Count text boxes (h1 content "Hello World" and p content "This is a paragraph.")
    fn count_text_boxes(layout_box: &LayoutBox) -> usize {
        let mut count = if matches!(layout_box.box_type, BoxType::Text(_)) {
            1
        } else {
            0
        };
        for child in &layout_box.children {
            count += count_text_boxes(child);
        }
        count
    }

    let text_count = count_text_boxes(body_box);
    assert!(
        text_count >= 2,
        "Should have at least 2 text boxes (h1 and p content), got {}",
        text_count
    );
}

/// WPT overflow-wrap-anywhere-005: `<span>XX<br></span>` — the break
/// sat INSIDE the span, where no inline flow closes a line, so the text
/// after it stayed on the same line. The builder now splits the inline
/// around the break (`[span(a)] [br] [span(b)]`), keeping the element
/// identity on the first piece only. T-RED before the split: the div
/// had one inline child holding a LineBreak.
#[test]
fn br_inside_an_inline_is_hoisted_to_the_block_flow() {
    let html = r#"<!DOCTYPE html>
        <html><body><div><span>a<br>b</span>c</div></body></html>"#;
    let document = Document::parse_html(html).expect("Failed to parse HTML");
    let document = Rc::new(document);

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
        loader: Arc::new(
            ResourceLoader::new(LoaderConfig::default()).expect("Failed to create loader"),
        ),
        event_tx,
        event_rx: Some(event_rx),
        lctx: Rc::new(layout_ctx::LayoutCtx::default()),
    };

    let layout = engine.build_layout_from_document(&document, &[]);
    let div = &layout.children[0].children[0];

    fn text_of(b: &LayoutBox) -> String {
        match &b.box_type {
            BoxType::Text(t) => t.clone(),
            _ => b.children.iter().map(text_of).collect(),
        }
    }
    let shape: Vec<(&str, String)> = div
        .children
        .iter()
        .map(|c| {
            let kind = match c.box_type {
                BoxType::Inline => "inline",
                BoxType::LineBreak => "br",
                BoxType::Text(_) => "text",
                _ => "other",
            };
            (kind, text_of(c))
        })
        .collect();
    let expected: Vec<(&str, String)> = vec![
        ("inline", "a".into()),
        ("br", String::new()),
        ("inline", "b".into()),
        ("text", "c".into()),
    ];
    assert_eq!(shape, expected, "the <br> must become a sibling of the split span");
    assert!(
        div.children[0].identity.is_some(),
        "first piece keeps the element identity"
    );
    assert!(
        div.children[2].identity.is_none(),
        "continuation pieces must not duplicate the element identity"
    );
    assert_eq!(div.children[0].node_id, div.children[2].node_id);
}

#[test]
fn test_focus_within_does_not_match_in_the_static_frame() {
    // The shelf's search icon: `.wrapper:focus-within .icon { color: accent }`.
    // Nothing is focused when the frame is captured, so the icon keeps
    // its resting color. `:focus-within` fell through the matcher's
    // unknown-pseudo-class arm, which returns true, and every such icon
    // took its focused color.
    let html = r#"<!DOCTYPE html>
        <html>
        <head><style>
            .icon { color: rgb(148, 163, 184); }
            .wrap:focus-within .icon { color: rgb(34, 211, 238); }
            .wrap:focus-visible { background: rgb(1, 2, 3); }
            .card:hover .title { color: rgb(9, 9, 9); }
            .title { color: rgb(10, 20, 30); }
        </style></head>
        <body>
            <div class="wrap"><input><span class="icon">i</span></div>
            <div class="card"><span class="title">t</span></div>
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
    let wrap = &layout.children[0].children[0];
    let icon = wrap.children.last().expect("icon box");
    let c = icon.style.color;
    assert_eq!(
        (c.r, c.g, c.b),
        (148, 163, 184),
        ":focus-within must not match an unfocused wrapper"
    );
    let bg = wrap.style.background_color;
    assert_ne!(
        (bg.r, bg.g, bg.b),
        (1, 2, 3),
        ":focus-visible must not match in the static frame"
    );

    // The ancestor matcher used to skip every pseudo-class on an
    // ancestor compound, so `.card:hover .title` matched unhovered.
    let card = &layout.children[0].children[1];
    let title = card.children.last().expect("title box");
    let t = title.style.color;
    assert_eq!(
        (t.r, t.g, t.b),
        (10, 20, 30),
        ".card:hover .title must not match an unhovered card"
    );
}

/// Build `<body><div id="row">…</div></body>` from `css` + `row_html`
/// (no whitespace between children) and return the row's child boxes'
/// (r, g, b) background colours in order.
fn swatch_backgrounds(css: &str, row_html: &str) -> Vec<(u8, u8, u8)> {
    let html = format!(
        "<!DOCTYPE html><html><head><style>\
         .sw {{ display: inline-block; width: 40px; height: 40px; background: rgb(0, 0, 255); }}\
         {css}</style></head><body><div id=\"row\">{row_html}</div></body></html>"
    );
    let document = Rc::new(Document::parse_html(&html).expect("parse"));
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let layout = engine.build_layout_from_document(&document, &[]);
    let row = &layout.children[0].children[0];
    row.children
        .iter()
        .map(|b| {
            let c = b.style.background_color;
            (c.r, c.g, c.b)
        })
        .collect()
}

const RED: (u8, u8, u8) = (255, 0, 0);
const BLUE: (u8, u8, u8) = (0, 0, 255);
const GREEN: (u8, u8, u8) = (0, 255, 0);

#[test]
fn test_unknown_pseudo_class_invalidates_the_whole_rule() {
    // Selectors 4 §3.9: `.a:frobnicate, .keep {}` styles NOTHING in
    // Chrome — the unknown pseudo-class invalidates the list. The
    // matcher's `_ => true` arm used to make `.sw:frobnicate` match
    // every element instead.
    let got = swatch_backgrounds(
        ".sw:frobnicate { background: rgb(255, 0, 0); }\
         .sw:frobnicate, .keep { background: rgb(255, 0, 0); }\
         .sw:-moz-focusring { background: rgb(255, 0, 0); }\
         .sw:first-line { background: rgb(255, 0, 0); }",
        r#"<span class="sw"></span><span class="sw keep"></span>"#,
    );
    assert_eq!(got, vec![BLUE, BLUE]);
}

#[test]
fn test_is_and_where_select_only_their_arguments() {
    let got = swatch_backgrounds(
        "#row :is(.pick, .other) { background: rgb(255, 0, 0); }\
         #row :where(.two) { background: rgb(0, 255, 0); }\
         .sw:not(.pick, .two) { background: rgb(9, 9, 9); }",
        r#"<span class="sw pick"></span><span class="sw two"></span><span class="sw"></span>"#,
    );
    assert_eq!(got, vec![RED, GREEN, (9, 9, 9)]);
}

#[test]
fn test_of_type_pseudo_classes_use_the_typed_sibling_index() {
    // `span:first-of-type` matched EVERY span (and `div:nth-of-type(2)`
    // every div) before the typed index existed.
    let got = swatch_backgrounds(
        "#row span:first-of-type { background: rgb(255, 0, 0); }\
         #row span:last-of-type { background: rgb(255, 0, 0); }\
         #row div:nth-of-type(2) { background: rgb(0, 255, 0); }\
         #row div:only-of-type { background: rgb(9, 9, 9); }",
        r#"<span class="sw"></span><span class="sw"></span><span class="sw"></span><div class="sw"></div><div class="sw"></div>"#,
    );
    assert_eq!(got, vec![RED, BLUE, RED, BLUE, GREEN]);
}

#[test]
fn test_link_placeholder_shown_and_empty() {
    let got = swatch_backgrounds(
        ".sw:placeholder-shown { background: rgb(255, 0, 0); }\
         .sw:link { background: rgb(255, 0, 0); }\
         .sw:any-link { background: rgb(255, 0, 0); }\
         .sw:empty { background: rgb(0, 255, 0); }",
        r##"<span class="sw">x</span><a class="sw" href="#x">y</a><span class="sw"></span><span class="sw"> </span>"##,
    );
    // span with text: nothing; a[href]: link; empty span: :empty;
    // whitespace-only span: NOT empty (Selectors 4 §14.5).
    assert_eq!(got, vec![BLUE, RED, GREEN, BLUE]);
}

#[test]
fn test_selector_list_validity_and_top_level_commas() {
    assert!(SelectorMatcher::selector_list_is_valid(
        ".a:hover, li:nth-child(2n+1) > a"
    ));
    assert!(SelectorMatcher::selector_list_is_valid(":is(.a, :frobnicate) .b"));
    assert!(SelectorMatcher::selector_list_is_valid("a[title=\":x\"]::after"));
    assert!(!SelectorMatcher::selector_list_is_valid(".a:frobnicate, .b"));
    assert!(!SelectorMatcher::selector_list_is_valid(".a:not(:frobnicate)"));
    assert!(!SelectorMatcher::selector_list_is_valid("input:-moz-focusring"));
    assert_eq!(
        SelectorMatcher::split_top_level_commas(":is(a, b) c, d[x=\"1,2\"], e"),
        vec![":is(a, b) c", "d[x=\"1,2\"]", "e"]
    );
}

// `SubjectCompound::parse`, `AncestorCompound::parse` and
// `selector_specificity` recurse once per `:is(`/`:not(` level. The
// validity gate, which is iterative and runs first, caps the nesting:
// past it the list is invalid (the rule is dropped, a query throws),
// and nothing recurses on it.
#[test]
fn selector_nesting_past_the_cap_is_invalid_not_a_stack_overflow() {
    let nested = |n: usize| format!("{}.a{}", ":is(".repeat(n), ")".repeat(n));
    let a = rustkit_dom::AttrMap::from([("class".to_string(), "a".to_string())]);
    let none = rustkit_dom::AttrMap::new();
    let ten = nested(10);
    assert!(SelectorMatcher::selector_list_is_valid(&ten));
    assert_eq!(SelectorMatcher.selector_specificity(&ten), (0, 1, 0));
    assert!(SelectorMatcher.selector_matches(&ten, "div", &a, &[], &[], SiblingContext::SOLE));
    assert!(!SelectorMatcher.selector_matches(&ten, "div", &none, &[], &[], SiblingContext::SOLE));
    assert!(SelectorMatcher::selector_list_is_valid(&nested(SelectorMatcher::SELECTOR_NESTING_CAP)));
    for n in [SelectorMatcher::SELECTOR_NESTING_CAP + 1, 40, 4096] {
        let deep = nested(n);
        assert!(!SelectorMatcher::selector_list_is_valid(&deep), "{n} nested");
        assert!(matches!(*SelectorMatcher.prepared_selector(&deep), PreparedSelector::Never), "{n} nested");
        assert!(!SelectorMatcher.selector_matches(&deep, "div", &a, &[], &[], SiblingContext::SOLE));
        // The index scores every rule's selector, dropped or not.
        assert_eq!(SelectorMatcher.selector_specificity(&deep), (0, 0, 0), "{n} nested");
    }
    // `:not(` and a bare `(` count toward the same cap.
    let mixed = format!("{}.a{}", ":not(:is(".repeat(17), "))".repeat(17));
    assert!(!SelectorMatcher::selector_list_is_valid(&mixed));
    assert!(SelectorMatcher::selector_list_is_valid(&format!("{}.a{}", ":not(:is(".repeat(16), "))".repeat(16))));
}

#[test]
fn test_sibling_combinators_and_positional_pseudo_classes() {
    // `+`/`~` and :first-child/:last-child depend on the sibling context that
    // build_layout_from_node_with_parent_style threads into style computation.
    // Before that context existed, every element saw "no previous siblings,
    // index 0 of 1": sibling combinators never matched and :first-child/
    // :last-child matched everything.
    let html = r#"<!DOCTYPE html>
        <html>
        <head><style>
            div, p { background: rgb(200, 200, 200); }
            .a + .b { background: rgb(0, 128, 0); }
            .a ~ .c { background: rgb(0, 0, 255); }
            p:first-child { background: rgb(255, 0, 0); }
            p:last-child { background: rgb(255, 165, 0); }
        </style></head>
        <body>
            <div class="wrap">
                <div class="a">A</div>
                <div class="b">B</div>
                <div class="x">X</div>
                <div class="c">C</div>
            </div>
            <section>
                <p>first</p>
                <p>middle</p>
                <p>last</p>
            </section>
        </body>
        </html>"#;

    let document = Document::parse_html(html).expect("Failed to parse HTML");
    let document = Rc::new(document);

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
        loader: Arc::new(
            ResourceLoader::new(LoaderConfig::default()).expect("Failed to create loader"),
        ),
        event_tx,
        event_rx: Some(event_rx),
        lctx: Rc::new(layout_ctx::LayoutCtx::default()),
    };

    let layout = engine.build_layout_from_document(&document, &[]);
    let body_box = &layout.children[0];
    let wrap = &body_box.children[0];
    let section = &body_box.children[1];

    let bg = |b: &LayoutBox| {
        (
            b.style.background_color.r,
            b.style.background_color.g,
            b.style.background_color.b,
        )
    };

    // .wrap children: a, b, x, c
    assert_eq!(
        bg(&wrap.children[0]),
        (200, 200, 200),
        ".a matches no sibling rule"
    );
    assert_eq!(
        bg(&wrap.children[1]),
        (0, 128, 0),
        ".a + .b should match adjacent sibling"
    );
    assert_eq!(
        bg(&wrap.children[2]),
        (200, 200, 200),
        ".x matches no sibling rule"
    );
    assert_eq!(
        bg(&wrap.children[3]),
        (0, 0, 255),
        ".a ~ .c should match general sibling"
    );

    // section children: p, p, p
    assert_eq!(
        bg(&section.children[0]),
        (255, 0, 0),
        "first p is :first-child"
    );
    assert_eq!(
        bg(&section.children[1]),
        (200, 200, 200),
        "middle p is neither first nor last child"
    );
    assert_eq!(
        bg(&section.children[2]),
        (255, 165, 0),
        "last p is :last-child"
    );
}

#[test]
fn test_display_list_generation() {
    // Parse a document with styled content
    let html = r#"<!DOCTYPE html>
        <html>
        <body style="background-color: white">
            <h1>Title</h1>
        </body>
        </html>"#;

    let document = Document::parse_html(html).expect("Failed to parse HTML");
    let document = Rc::new(document);

    // Skip test if GPU is not available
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
        loader: Arc::new(
            ResourceLoader::new(LoaderConfig::default()).expect("Failed to create loader"),
        ),
        event_tx,
        event_rx: Some(event_rx),
        lctx: Rc::new(layout_ctx::LayoutCtx::default()),
    };

    let mut layout = engine.build_layout_from_document(&document, &[]);

    // Perform layout with a containing block
    let containing_block = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 600.0),
        ..Default::default()
    };
    layout.layout(&containing_block);

    // Generate display list
    let display_list = DisplayList::build(&layout);

    // Display list should have commands (at least background colors)
    assert!(
        !display_list.commands.is_empty(),
        "Display list should have commands, got {:?}",
        display_list.commands
    );
}

#[test]
fn test_parse_color() {
    // Test named colors
    assert_eq!(parse_color("black"), Some(rustkit_css::Color::BLACK));
    assert_eq!(parse_color("white"), Some(rustkit_css::Color::WHITE));

    // Test hex colors
    assert_eq!(
        parse_color("#fff"),
        Some(rustkit_css::Color::from_rgb(255, 255, 255))
    );
    assert_eq!(
        parse_color("#000000"),
        Some(rustkit_css::Color::from_rgb(0, 0, 0))
    );
    assert_eq!(
        parse_color("#ff0000"),
        Some(rustkit_css::Color::from_rgb(255, 0, 0))
    );

    // Test rgb colors
    assert_eq!(
        parse_color("rgb(255, 0, 0)"),
        Some(rustkit_css::Color::new(255, 0, 0, 1.0))
    );

    // Extended named colors — the engine-local parser knew only 11 names
    // and silently dropped the rest (bg-solid's coral swatch, 2026-07-08).
    assert_eq!(
        parse_color("coral"),
        Some(rustkit_css::Color::from_rgb(255, 127, 80))
    );
    assert_eq!(
        parse_color("tomato"),
        Some(rustkit_css::Color::from_rgb(255, 99, 71))
    );
    assert_eq!(
        parse_color("Orange"),
        Some(rustkit_css::Color::from_rgb(255, 165, 0))
    );

    // Case-insensitive functional syntax must keep working post-delegation
    assert_eq!(
        parse_color("RGB(0, 128, 0)"),
        Some(rustkit_css::Color::new(0, 128, 0, 1.0))
    );

    // hsl with negative hue wraps (engine semantics preserved)
    assert_eq!(
        parse_color("hsl(-120, 50%, 50%)"),
        parse_color("hsl(240, 50%, 50%)")
    );
}

#[test]
fn test_em_font_size_absolutizes_against_parent() {
    // font-size: 2em must COMPUTE to Px(32) (2 × body's 16px) at style
    // time — layout falls back to 16px on any non-Px font-size, so an
    // unresolved Em(2.0) rendered h1s at body size (bg-solid, 2026-07-08).
    let html = r#"<!DOCTYPE html>
        <html><body>
            <h1 style="font-size: 2em">Em</h1>
            <div style="font-size: 150%">Percent</div>
            <div style="font-size: 1.5rem">Rem</div>
        </body></html>"#;
    let document = Document::parse_html(html).expect("Failed to parse HTML");
    let document = Rc::new(document);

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
        loader: Arc::new(
            ResourceLoader::new(LoaderConfig::default()).expect("Failed to create loader"),
        ),
        event_tx,
        event_rx: Some(event_rx),
        lctx: Rc::new(layout_ctx::LayoutCtx::default()),
    };

    let layout = engine.build_layout_from_document(&document, &[]);

    fn collect_font_sizes(b: &LayoutBox, out: &mut Vec<(String, rustkit_css::Length)>) {
        if let BoxType::Text(t) = &b.box_type {
            out.push((t.clone(), b.style.font_size.clone()));
        }
        for c in &b.children {
            collect_font_sizes(c, out);
        }
    }
    let mut sizes = Vec::new();
    collect_font_sizes(&layout, &mut sizes);

    let get = |needle: &str| {
        sizes
            .iter()
            .find(|(t, _)| t.contains(needle))
            .map(|(_, s)| s.clone())
            .unwrap_or_else(|| panic!("no text box containing {:?}", needle))
    };
    assert_eq!(get("Em"), rustkit_css::Length::Px(32.0), "2em vs body 16px");
    assert_eq!(
        get("Percent"),
        rustkit_css::Length::Px(24.0),
        "150% vs body 16px"
    );
    assert_eq!(
        get("Rem"),
        rustkit_css::Length::Px(24.0),
        "1.5rem vs root 16px"
    );
}

#[test]
fn test_font_weight_numeric_and_relative_values_compute() {
    // css-fonts-4 §2.2: any <number> in [1,1000] plus lighter/bolder
    // against the inherited weight. The old arm accepted only
    // bold/700/800/900 and normal/400 — `font-weight: 300` was silently
    // dropped, so about's .tagline shaped with the Regular face and
    // wrapped where Chrome (Light, 659px < 672px) keeps one line.
    let html = r#"<!DOCTYPE html>
        <html><body>
            <div style="font-weight: 300">W300</div>
            <div style="font-weight: 500">W500</div>
            <div style="font-weight: 600">W600</div>
            <div style="font-weight: bold"><span style="font-weight: lighter">Lighter</span></div>
            <div><span style="font-weight: bolder">Bolder</span></div>
            <div style="font-weight: 1001">Clamp</div>
        </body></html>"#;
    let document = Document::parse_html(html).expect("Failed to parse HTML");
    let document = Rc::new(document);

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
        loader: Arc::new(
            ResourceLoader::new(LoaderConfig::default()).expect("Failed to create loader"),
        ),
        event_tx,
        event_rx: Some(event_rx),
        lctx: Rc::new(layout_ctx::LayoutCtx::default()),
    };

    let layout = engine.build_layout_from_document(&document, &[]);

    fn collect_weights(b: &LayoutBox, out: &mut Vec<(String, u16)>) {
        if let BoxType::Text(t) = &b.box_type {
            out.push((t.clone(), b.style.font_weight.0));
        }
        for c in &b.children {
            collect_weights(c, out);
        }
    }
    let mut weights = Vec::new();
    collect_weights(&layout, &mut weights);

    let get = |needle: &str| {
        weights
            .iter()
            .find(|(t, _)| t.contains(needle))
            .map(|(_, w)| *w)
            .unwrap_or_else(|| panic!("no text box containing {:?}", needle))
    };
    assert_eq!(get("W300"), 300, "numeric 300 must compute, not drop");
    assert_eq!(get("W500"), 500, "numeric 500 must compute, not drop");
    assert_eq!(get("W600"), 600, "numeric 600 must compute, not drop");
    assert_eq!(get("Lighter"), 400, "lighter against inherited 700");
    assert_eq!(get("Bolder"), 700, "bolder against inherited 400");
    assert_eq!(get("Clamp"), 400, "out-of-range weight is invalid, keeps inherited");
}

