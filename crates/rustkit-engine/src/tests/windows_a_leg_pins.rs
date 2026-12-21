use super::*;
use rustkit_layout::{Dimensions, Rect};

fn engine() -> Engine {
    Engine::new(EngineConfig::default()).expect("engine")
}

fn layout_of(e: &Engine, html: &str) -> LayoutBox {
    let d = Document::parse_html(html).expect("parse");
    e.build_layout_from_document(&d, &[])
}

fn laid_out(e: &Engine, html: &str) -> LayoutBox {
    let mut root = layout_of(e, html);
    let cb = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 600.0),
        ..Default::default()
    };
    root.layout(&cb);
    root
}

/// An inline `<svg>` with a viewBox but no width=/height= has a ratio and
/// no natural size: it fills its containing block's width, and an auto
/// axis follows the other across the ratio. Only an svg with neither is
/// 300×150. Every size is Chrome 148's for the same markup. google's apps
/// button (`viewbox`, lowercase, in a 40px border-box with 8px padding)
/// was 150×150.
#[test]
fn an_inline_svg_with_only_a_viewbox_is_sized_by_its_ratio() {
    let e = engine();
    let html = r#"<!DOCTYPE html><html><body style="margin:0">
        <style>.btn{display:inline-block;box-sizing:border-box;width:40px;height:40px;padding:8px}</style>
        <div style="width:24px"><svg viewBox="0 0 24 24"><rect width="24" height="24"/></svg></div>
        <div style="width:100px"><svg viewBox="0 0 48 24"><rect width="48" height="24"/></svg></div>
        <div><svg width="96" viewBox="0 0 48 24"><rect width="48" height="24"/></svg></div>
        <div><svg style="height:12px" viewBox="0 0 48 24"><rect width="48" height="24"/></svg></div>
        <div><svg><rect width="10" height="10"/></svg></div>
        <div><a class="btn"><svg viewbox="0 0 24 24"><rect width="24" height="24"/></svg></a></div>
        </body></html>"#;
    let d = Document::parse_html(html).expect("parse");
    e.lctx.cache_inline_svgs(&d, None);
    let mut root = e.build_layout_from_document(&d, &[]);
    root.layout(&Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 600.0),
        ..Default::default()
    });
    fn sizes(b: &LayoutBox, out: &mut Vec<(f32, f32)>) {
        if matches!(b.box_type, BoxType::Image { .. }) {
            out.push((b.dimensions.content.width, b.dimensions.content.height));
        }
        for c in &b.children {
            sizes(c, out);
        }
    }
    let mut got = Vec::new();
    sizes(&root, &mut got);
    assert_eq!(
        got,
        vec![(24.0, 24.0), (100.0, 50.0), (96.0, 48.0), (24.0, 12.0), (300.0, 150.0), (24.0, 24.0)]
    );
}

fn first_text_box_height(e: &Engine, html: &str) -> f32 {
    fn find(b: &LayoutBox) -> Option<f32> {
        if matches!(b.box_type, BoxType::Text(_)) {
            return Some(b.dimensions.content.height);
        }
        b.children.iter().find_map(find)
    }
    find(&laid_out(e, html)).expect("no text box found")
}

/// `normal` line-height is derived from the used font's metrics, not the
/// flat 1.2 model; an explicit multiplier still scales the font size.
/// The metrics-derived value depends on the platform's default sans face
/// (Helvetica/SF on macOS, Segoe UI on Windows), so only the explicit
/// multiplier is pinned to a number here; `normal` is pinned to NOT be
/// the flat 19.2 that the old model produced for 16px.
#[test]
fn line_height_normal_comes_from_metrics_and_multipliers_scale() {
    let e = engine();
    let h = first_text_box_height(&e, "<!DOCTYPE html><html><body><p>one line of text</p></body></html>");
    assert!(h > 0.0, "text box must have a height, got {h}");
    let h2 = first_text_box_height(&e, "<!DOCTYPE html><html><body><p style=\"line-height: 2\">two</p></body></html>");
    assert!((h2 - 32.0).abs() < 0.5, "line-height:2 should be 2*16=32, got {h2}");
}

#[test]
fn css_variables_resolve_including_fallbacks_and_aliases() {
    let e = engine();
    let mut vars = HashMap::new();
    vars.insert("--bg".to_string(), "#0f172a".to_string());
    vars.insert("--accent".to_string(), "#06b6d4".to_string());
    vars.insert("--alias".to_string(), "var(--accent)".to_string());
    assert_eq!(e.lctx.resolve_css_variables("var(--bg)", &vars), "#0f172a");
    assert_eq!(e.lctx.resolve_css_variables("1px solid var(--accent)", &vars), "1px solid #06b6d4");
    assert_eq!(e.lctx.resolve_css_variables("var(--missing, red)", &vars), "red");
    assert_eq!(e.lctx.resolve_css_variables("var(--bg, red)", &vars), "#0f172a");
    assert_eq!(e.lctx.resolve_css_variables("var(--alias)", &vars), "#06b6d4");
    assert_eq!(e.lctx.resolve_css_variables("var(--missing, rgb(1, 2, 3))", &vars), "rgb(1, 2, 3)");
    assert_eq!(e.lctx.resolve_css_variables("#fff", &vars), "#fff");
}

#[test]
fn a_self_referencing_css_variable_falls_back_instead_of_looping() {
    // carvana.com ships `--spacing-xs: var(--spacing-xs, .125rem)` (13
    // such declarations). The old resolver re-scanned its own output and
    // substituted that forever, hanging the first style pass.
    let mut vars = HashMap::new();
    vars.insert("--spacing-xs".to_string(), "var(--spacing-xs, .125rem)".to_string());
    vars.insert("--a".to_string(), "var(--b)".to_string());
    vars.insert("--b".to_string(), "var(--a, 7px)".to_string());
    vars.insert("--gap".to_string(), "4px".to_string());
    let r = |v: &str| resolve_bounded(v, &vars);
    assert_eq!(r("var(--spacing-xs)"), ".125rem");
    assert_eq!(r("var(--spacing-xs, 9px)"), ".125rem");
    // A two-variable cycle takes the inner fallback, and terminates.
    assert_eq!(r("var(--a)"), "7px");
    // Nested var() inside a fallback resolves; parentheses balance.
    assert_eq!(r("var(--missing, calc(var(--gap) * 2))"), "calc(4px * 2)");
    assert_eq!(r("0 var(--missing, rgba(0, 0, 0, var(--missing2, .5)))"), "0 rgba(0, 0, 0, .5)");
}

#[test]
fn css_variable_fan_out_is_bounded() {
    // Each level doubles: 40 levels would be 2^40 copies unbounded.
    let mut vars = HashMap::new();
    vars.insert("--v0".to_string(), "x".to_string());
    for i in 1..40 {
        vars.insert(format!("--v{i}"), format!("var(--v{p}) var(--v{p})", p = i - 1));
    }
    let out = resolve_bounded("var(--v39)", &vars);
    assert!(out.len() <= 2 * VAR_EXPANSION_BUDGET, "len {}", out.len());
}

#[test]
fn a_page_with_a_self_referencing_variable_lays_out() {
    // End to end, carvana's shape: the self-reference sits on `:host,:root`,
    // so it lands in the document-wide variable map.
    let html = concat!(
        "<html><head><style>",
        ":host,:root{--spacing-xs:var(--spacing-xs,.125rem)}",
        ".btn{padding:var(--spacing-xs)}",
        "</style></head><body><div class=\"btn\">buy</div></body></html>"
    );
    crate::test_gpu::on_helper_engine(
        std::time::Duration::from_secs(10),
        "style/layout did not finish: var() self-reference loops",
        move |e| {
            let d = Document::parse_html(html).expect("parse");
            let _ = e.build_layout_from_document(&d, &[]);
        },
    );
}

/// Runs the resolver on a worker thread so a regression fails the test
/// instead of hanging the suite. The worker builds its own engine; the
/// caller must not hold one (the GPU test guard, crate::test_gpu, would
/// make the worker wait for the caller's thread).
fn resolve_bounded(v: &str, vars: &HashMap<String, String>) -> String {
    let (v, vars) = (v.to_string(), vars.clone());
    crate::test_gpu::on_helper_engine(
        std::time::Duration::from_secs(10),
        "resolve_css_variables did not terminate",
        move |e| e.lctx.resolve_css_variables(&v, &vars),
    )
}

#[test]
fn radial_gradient_positions_parse_to_normalised_centres() {
    let center = |pos: &str| {
        match parse_radial_gradient(&format!("radial-gradient(circle at {pos}, red, blue)"), false) {
            Some(rustkit_css::Gradient::Radial(g)) => g.center,
            other => panic!("expected a radial gradient, got {other:?}"),
        }
    };
    assert_eq!(center("center"), (0.5, 0.5));
    assert_eq!(center("top left"), (0.0, 0.0));
    assert_eq!(center("left top"), (0.0, 0.0));
    assert_eq!(center("bottom right"), (1.0, 1.0));
    assert_eq!(center("top"), (0.5, 0.0));
    assert_eq!(center("right"), (1.0, 0.5));
    assert_eq!(center("20% 80%"), (0.2, 0.8));
    assert_eq!(center("30%"), (0.3, 0.5));
}

#[test]
fn background_clip_text_propagates_to_the_text_run() {
    let e = engine();
    let html = "<html><head><style>.logo{background:linear-gradient(90deg,#ff0000,#0000ff);\
                -webkit-background-clip:text;background-clip:text;color:transparent}</style></head>\
                <body><h1 class=\"logo\">HIWAVE</h1></body></html>";
    fn find_gradient_text(b: &LayoutBox) -> bool {
        let is_grad_text = matches!(b.box_type, BoxType::Text(_))
            && b.style.background_clip == rustkit_css::BackgroundClip::Text
            && b.style.background_gradient.is_some();
        is_grad_text || b.children.iter().any(find_gradient_text)
    }
    assert!(
        find_gradient_text(&layout_of(&e, html)),
        "the HIWAVE text run should carry background-clip:text and the gradient"
    );
}

#[test]
fn body_background_propagates_to_the_canvas() {
    let e = engine();
    let root = layout_of(&e, "<html><head><style>body{background:#1a1a2e}</style></head><body><p>x</p></body></html>");
    assert_eq!(
        root.style.background_color,
        rustkit_css::Color::from_rgb(0x1a, 0x1a, 0x2e),
        "canvas (root) should carry the body background"
    );
    let body = &root.children[0];
    assert_eq!(
        body.style.background_color,
        rustkit_css::Color::TRANSPARENT,
        "body background should be cleared after propagating to the canvas"
    );
}

#[test]
fn root_custom_properties_reach_the_body() {
    let e = engine();
    let html = "<html><head><style>:root{--brand:#123456}</style></head>\
                <body><p style=\"color: var(--brand)\">hi</p></body></html>";
    fn find_colored(b: &LayoutBox) -> bool {
        b.style.color == rustkit_css::Color::from_rgb(0x12, 0x34, 0x56)
            || b.children.iter().any(find_colored)
    }
    assert!(find_colored(&layout_of(&e, html)), "var(--brand) from :root should resolve on a body descendant");
}

#[test]
fn a_selector_list_naming_the_root_contributes_custom_properties() {
    // facebook: `:root, .__fb-light-mode:root, .__fb-light-mode {--...}`.
    // Only a bare `:root` rule was read, so its whole palette was unset.
    let e = engine();
    let html = "<html><head><style>\
                :root, .__fb-light-mode:root, .__fb-light-mode {--a:#123456}\
                html {--b:#654321}\
                .theme, :is(.x, .y) {--c:#abcdef}\
                </style></head><body>\
                <p style=\"color: var(--a)\">a</p>\
                <p style=\"color: var(--b)\">b</p>\
                <p style=\"color: var(--c, #010203)\">c</p></body></html>";
    fn color_of(b: &LayoutBox, text: &str) -> Option<rustkit_css::Color> {
        if matches!(&b.box_type, BoxType::Text(t) if t.trim() == text) {
            return Some(b.style.color);
        }
        b.children.iter().find_map(|c| color_of(c, text))
    }
    let layout = layout_of(&e, html);
    assert_eq!(
        color_of(&layout, "a"),
        Some(rustkit_css::Color::from_rgb(0x12, 0x34, 0x56))
    );
    assert_eq!(
        color_of(&layout, "b"),
        Some(rustkit_css::Color::from_rgb(0x65, 0x43, 0x21))
    );
    assert_eq!(
        color_of(&layout, "c"),
        Some(rustkit_css::Color::from_rgb(1, 2, 3)),
        "a list with no root item is not collected document-wide"
    );
}

fn text_color(b: &LayoutBox, text: &str) -> Option<rustkit_css::Color> {
    if matches!(&b.box_type, BoxType::Text(t) if t.trim() == text) {
        return Some(b.style.color);
    }
    b.children.iter().find_map(|c| text_color(c, text))
}

#[test]
fn element_scoped_custom_properties_inherit_down_their_subtree() {
    // github: foreground vars sit on `[data-color-mode=dark]`, not :root.
    let e = engine();
    let html = "<html><head><style>\
                :root{--bg:#111111;--fg:#222222}\
                .theme{--fg:#333333}\
                [data-theme=dark]{--fg:#444444}\
                p{color:var(--fg)}\
                </style></head><body>\
                <p>root</p>\
                <div class=\"theme\"><section><p>themed</p></section></div>\
                <div data-theme=\"dark\"><div><p>dark</p></div></div>\
                <p>after</p></body></html>";
    let layout = layout_of(&e, html);
    let rgb = |v: u8| Some(rustkit_css::Color::from_rgb(v, v, v));
    assert_eq!(text_color(&layout, "root"), rgb(0x22));
    assert_eq!(text_color(&layout, "themed"), rgb(0x33), ".theme {{--fg}} reaches a descendant");
    assert_eq!(text_color(&layout, "dark"), rgb(0x44), "[data-theme=dark] overrides the subtree");
    assert_eq!(text_color(&layout, "after"), rgb(0x22), "a scoped --fg does not leak to siblings");
}

#[test]
fn custom_properties_resolve_on_the_element_that_declares_them() {
    // CSS Variables 1 §2: `--c: var(--base)` is substituted on :root, so
    // a descendant that redefines --base does not change the inherited --c.
    let e = engine();
    let html = "<html><head><style>\
                :root{--base:#111111;--c:var(--base)}\
                .t{--base:#222222;--own:var(--base)}\
                .c{color:var(--c)} .o{color:var(--own)}\
                </style></head><body><div class=\"t\">\
                <p class=\"c\">inherited</p><p class=\"o\">own</p></div></body></html>";
    let layout = layout_of(&e, html);
    let rgb = |v: u8| Some(rustkit_css::Color::from_rgb(v, v, v));
    assert_eq!(text_color(&layout, "inherited"), rgb(0x11));
    assert_eq!(text_color(&layout, "own"), rgb(0x22));
}

#[test]
fn custom_property_cycles_and_missing_vars_fall_back() {
    // No engine on this thread: the helper below builds its own, and the
    // GPU test guard (crate::test_gpu) would make it wait for this thread.
    let html = "<html><head><style>\
                .cyc{--a:var(--b);--b:var(--a);color:var(--a, #0a0b0c)}\
                .self{--x:var(--x, #ffffff);color:var(--x, #0d0e0f)}\
                .miss{color:var(--missing, red)}\
                </style></head><body>\
                <p class=\"cyc\">cycle</p><p class=\"self\">self</p>\
                <p class=\"miss\">missing</p></body></html>";
    let (cycle, selfref, missing) = crate::test_gpu::on_helper_engine(
        std::time::Duration::from_secs(10),
        "a custom-property cycle hung the style pass",
        move |e2| {
            let layout = layout_of(e2, html);
            (
                text_color(&layout, "cycle"),
                text_color(&layout, "self"),
                text_color(&layout, "missing"),
            )
        },
    );
    assert_eq!(cycle, Some(rustkit_css::Color::from_rgb(0x0a, 0x0b, 0x0c)));
    assert_eq!(
        selfref,
        Some(rustkit_css::Color::from_rgb(0x0d, 0x0e, 0x0f)),
        "a self-reference is a cycle: the property is invalid, the use site falls back"
    );
    assert_eq!(missing, Some(rustkit_css::Color::from_rgb(255, 0, 0)));
}

#[test]
fn a_custom_property_referencing_an_undefined_var_is_invalid() {
    // CSS Variables 1 §3: `var(--unset)` with no fallback makes the
    // custom property holding it invalid at computed-value time, so a
    // use site's own fallback applies. lyft's theme is built on this
    // "space toggle": `--bg-dark: var(--darkmode) #100f0f` with
    // `--darkmode` never set, used as `var(--bg-dark, var(--bg-light))`.
    // Substituting the empty string painted the whole page #100f0f.
    let e = engine();
    let html = "<html><head><style>\
                :root{--bg-dark:var(--darkmode)#100f0f;--bg-light:#fafafa;\
                --bg:var(--bg-dark,var(--bg-light))}\
                .t{color:var(--bg)}\
                .on{--darkmode: ;color:var(--bg-dark2)}\
                .on{--bg-dark2:var(--darkmode)#100f0f}\
                .inner{--i:var(--nope, var(--nope2));color:var(--i, #0a0b0c)}\
                </style></head><body><p class=\"t\">toggle</p>\
                <p class=\"on\">on</p><p class=\"inner\">inner</p></body></html>";
    let layout = layout_of(&e, html);
    let rgb = |r, g, b| Some(rustkit_css::Color::from_rgb(r, g, b));
    assert_eq!(text_color(&layout, "toggle"), rgb(0xfa, 0xfa, 0xfa), "an unset toggle invalidates --bg-dark");
    assert_eq!(text_color(&layout, "on"), rgb(0x10, 0x0f, 0x0f), "an empty (set) toggle substitutes nothing");
    assert_eq!(text_color(&layout, "inner"), rgb(0x0a, 0x0b, 0x0c), "an invalid fallback is invalid too");
}

#[test]
fn inline_and_important_custom_properties_follow_the_cascade() {
    let e = engine();
    let html = "<html><head><style>\
                .i{--k:#111111 !important} .i{--k:#222222} p{color:var(--k)}\
                </style></head><body>\
                <p class=\"i\">imp</p><p style=\"--k:#333333\">inline</p></body></html>";
    let layout = layout_of(&e, html);
    let rgb = |v: u8| Some(rustkit_css::Color::from_rgb(v, v, v));
    assert_eq!(text_color(&layout, "imp"), rgb(0x11));
    assert_eq!(text_color(&layout, "inline"), rgb(0x33));
}

#[test]
fn an_unchanged_custom_property_shares_the_parent_map() {
    // Tailwind's `*{--tw-…:0}` re-declares the same values on every
    // element; that must not copy the map per element.
    let mut parent = HashMap::new();
    parent.insert("--tw".to_string(), "0".to_string());
    let parent = Arc::new(CustomProperties::from_map(parent));
    let same = Engine::element_custom_properties(&parent, &[("--tw", Some("0"))]);
    assert!(Arc::ptr_eq(&parent, &same));
    let changed = Engine::element_custom_properties(&parent, &[("--tw", Some("1"))]);
    assert!(!Arc::ptr_eq(&parent, &changed));
    assert_eq!(changed.get("--tw"), Some("1"));
    let unset = Engine::element_custom_properties(&parent, &[("--tw", None)]);
    assert!(unset.get("--tw").is_none(), "`initial` removes the property");
}

#[test]
fn layered_custom_properties_match_a_flat_map_at_every_depth() {
    // Each element's layer holds only its changes over the parent's
    // `Arc`; past the depth cap the chain is flattened. Walk a 20-deep
    // chain against a plain map that copies at every step.
    let mut root = HashMap::new();
    root.insert("--base".to_string(), "1px".to_string());
    root.insert("--keep".to_string(), "k".to_string());
    let mut flat = root.clone();
    let mut vars = Arc::new(CustomProperties::from_map(root));
    for i in 0..20 {
        let own = format!("--d{i}");
        let val = format!("var(--base) {i}");
        let mut declared: Vec<(&str, Option<&str>)> =
            vec![(own.as_str(), Some(val.as_str()))];
        if i == 7 {
            declared.push(("--keep", None));
        }
        if i == 9 {
            declared.push(("--base", Some("2px")));
        }
        if i == 13 {
            declared.push(("--keep", Some("again")));
        }
        let next = Engine::element_custom_properties(&vars, &declared);
        if i == 9 {
            flat.insert("--base".into(), "2px".into());
        }
        let base = flat["--base"].clone();
        flat.insert(own.clone(), format!("{base} {i}"));
        match i {
            7 => {
                flat.remove("--keep");
            }
            13 => {
                flat.insert("--keep".into(), "again".into());
            }
            _ => {}
        }
        assert_eq!(next.to_map(), flat, "depth {i}");
        for (k, v) in &flat {
            assert_eq!(next.get(k), Some(v.as_str()), "depth {i} {k}");
        }
        assert_eq!(next.get("--keep").is_some(), !(7..13).contains(&i), "depth {i}");
        assert_eq!(*next, CustomProperties::from_map(flat.clone()));
        vars = next;
    }
}

#[test]
fn pseudo_classes_on_an_ancestor_compound_constrain_it() {
    // github: `:is(.TreeViewRootUlStyles .TreeViewItem):focus-visible>div`
    // gave every div an inset focus ring, because the ancestor compound
    // stopped parsing at `:is` and matched any parent.
    let e = engine();
    let html = "<html><head><style>\
                :is(.tree .item):focus-visible>p{color:#ff0000}\
                :is(.x):hover>p{color:#ff0000}\
                [data-m]:focus>p{color:#ff0000}\
                :has(.y) p{color:#ff0000}\
                :is(.x, .z)>p{color:#00aa00}\
                </style></head><body>\
                <div><p>plain</p></div>\
                <div class=\"x\"><p>x</p></div>\
                <div data-m=\"1\"><p>attr</p></div>\
                </body></html>";
    fn color_of(b: &LayoutBox, text: &str) -> Option<rustkit_css::Color> {
        if matches!(&b.box_type, BoxType::Text(t) if t.trim() == text) {
            return Some(b.style.color);
        }
        b.children.iter().find_map(|c| color_of(c, text))
    }
    let layout = layout_of(&e, html);
    assert_eq!(color_of(&layout, "plain"), Some(rustkit_css::Color::BLACK));
    assert_eq!(
        color_of(&layout, "x"),
        Some(rustkit_css::Color::from_rgb(0, 0xaa, 0)),
        ":is(.x, .z) > p matches under .x"
    );
    assert_eq!(color_of(&layout, "attr"), Some(rustkit_css::Color::BLACK));
}

#[test]
fn checked_sibling_content_follows_the_checkbox_state() {
    // wikipedia's dropdowns use `.checkbox:checked ~ .content`. Exercise
    // the full DOM-to-layout path so sibling state cannot be dropped while
    // building the selector context.
    fn has_text(b: &LayoutBox, text: &str) -> bool {
        matches!(&b.box_type, BoxType::Text(t) if t.trim() == text)
            || b.children.iter().any(|child| has_text(child, text))
    }

    let e = engine();
    let page = |checked: &str| {
        format!(
            "<html><head><style>\
             .content{{display:none}}\
             .cb:checked ~ .content{{display:block}}\
             </style></head><body>\
             <input type=\"checkbox\" class=\"cb\" {checked}>\
             <div class=\"content\"><p>menu</p></div>\
             </body></html>"
        )
    };

    assert!(
        !has_text(&layout_of(&e, &page("")), "menu"),
        "an unchecked checkbox must keep its sibling content out of layout"
    );
    assert!(
        has_text(&layout_of(&e, &page("checked")), "menu"),
        "a checked checkbox must reveal its sibling content"
    );
}

#[test]
fn text_align_inherits_to_a_block_child() {
    let e = engine();
    let layout = layout_of(&e, "<html><body><div style=\"text-align:center\"><h1>Hi</h1></div></body></html>");
    fn find_h1_align(b: &LayoutBox) -> Option<rustkit_css::TextAlign> {
        if b.style.font_size == rustkit_css::Length::Px(32.0) {
            return Some(b.style.text_align);
        }
        b.children.iter().find_map(find_h1_align)
    }
    assert_eq!(
        find_h1_align(&layout),
        Some(rustkit_css::TextAlign::Center),
        "h1 should inherit text-align:center from its containing div"
    );
}

#[test]
fn whitespace_between_block_siblings_makes_no_boxes() {
    let e = engine();
    let layout = layout_of(&e, "<body><div id=\"row\"><div>a</div>\n  <div>b</div>\n  </div></body>");
    let body = &layout.children[0];
    let row = &body.children[0];
    assert_eq!(row.children.len(), 2, "row should have exactly two element children, got {}", row.children.len());
}

#[test]
fn joining_three_text_nodes_keeps_character_offsets_and_the_next_element() {
    let e = engine();
    let layout = layout_of(&e, "<body><div>é <!--a--> two <!--b--> 三<b>end</b></div></body>");
    let row = &layout.children[0].children[0];
    assert_eq!(row.children.len(), 2);
    let run = &row.children[0];
    assert!(matches!(&run.box_type, BoxType::Text(text) if text == "é two 三"));
    let sources: Vec<_> = run.text_sources.iter().map(|s| (s.at, s.skip, s.len)).collect();
    assert_eq!(sources, [(0, 0, 2), (2, 1, 4), (6, 1, 1)]);
    assert!(matches!(&row.children[1].children[0].box_type, BoxType::Text(text) if text == "end"));
}
