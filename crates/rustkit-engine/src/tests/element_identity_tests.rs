use super::*;

// ---- P0a-0: element identity for the geometry oracle ----
//
// These tests deliberately avoid `build_layout_from_document`, which needs a
// GPU compositor and silently `return`s when none is available. A test that
// skips on the machine running it is a gate that cannot go red, which is the
// instrument failure this campaign exists to end. Everything below runs on
// any machine.

fn attrs(pairs: &[(&str, &str)]) -> rustkit_dom::AttrMap {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// The join key must reproduce Chrome's capture byte-for-byte. Every string
/// asserted here is copied verbatim out of
/// `baselines/chrome-148/websuite/card-grid/layout-rects.json`.
#[test]
#[cfg(target_os = "macos")]
fn ua_form_control_defaults_reach_computed_style() {
    // Gated to macOS because it constructs a real Engine (Compositor::new
    // wants a device) — which the macos-latest CI leg already does for the
    // whole parity swarm, so this is exercised in CI, not vacuous.
    //
    // Why it exists: #83's four per-tag UA arms sat behind a shadowing
    // grouped arm, unreachable from the day they merged, with every test
    // green — the compiler's "unreachable pattern" warning was the only
    // witness until the owner asked what the warnings meant.
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let empty = rustkit_dom::AttrMap::new();
    let vars = HashMap::new();
    let style_of = |tag: &str| {
        engine.lctx.compute_style_for_element(
            tag,
            &empty,
            &[],
            &vars,
            &[],
            &[],
            SiblingContext::SOLE,
            None,
        )
    };

    let input = style_of("input");
    assert_eq!(input.background_color, rustkit_css::Color::WHITE,
        "input must carry the UA white field background");
    assert_eq!(input.display, rustkit_css::Display::InlineBlock);
    assert_eq!(style_of("select").background_color, rustkit_css::Color::WHITE);
    let textarea = style_of("textarea");
    assert_eq!(textarea.background_color, rustkit_css::Color::WHITE);
    assert_eq!(textarea.font_family, "monospace");

    // input=WHITE ∧ button≠WHITE kills BOTH ancestors of this code:
    // the grouped-arm-only version had no backgrounds anywhere, and the
    // dead-arm version can never fire. Buttons are ButtonFace-themed.
    assert_ne!(style_of("button").background_color, rustkit_css::Color::WHITE);
}

#[test]
#[cfg(target_os = "macos")]
fn the_background_shorthand_resets_the_colour_it_does_not_name() {
    // css-backgrounds-3 §3.10: the shorthand first sets every longhand
    // to its initial value. Chrome 148 computes `background-color:
    // rgba(0, 0, 0, 0)` after each of these over an earlier colour.
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let attrs: rustkit_dom::AttrMap =
        [("class".to_string(), "a".to_string())].into_iter().collect();
    let vars = HashMap::new();
    let style_under = |css: &str| {
        let sheet = Stylesheet::parse(css).expect("css");
        engine.lctx.compute_style_for_element(
            "div",
            &attrs,
            &[sheet],
            &vars,
            &[],
            &[],
            SiblingContext::SOLE,
            None,
        )
    };
    let red = rustkit_css::Color::new(255, 0, 0, 1.0);
    let clear = rustkit_css::Color::TRANSPARENT;

    for reset in ["none", "0 0", "unset", "initial", "url(a.png) no-repeat"] {
        let s = style_under(&format!(
            ".a {{ background-color: red }} .a {{ background: {reset} }}"
        ));
        assert_eq!(s.background_color, clear, "`background: {reset}` clears the colour");
    }

    // A colour the shorthand does name is kept, alone or beside an image.
    assert_eq!(style_under(".a { background: red }").background_color, red);
    assert_eq!(
        style_under(".a { background: red url(a.png) no-repeat }").background_color,
        red
    );
    assert_eq!(
        style_under(".a { background: url(a.png) no-repeat red }").background_color,
        red
    );

    // `background-image` is a longhand: it leaves the colour alone.
    assert_eq!(
        style_under(".a { background-color: red } .a { background-image: none }")
            .background_color,
        red
    );

    // A value Chrome cannot parse is dropped whole: the earlier colour
    // and image both stay.
    let s = style_under(
        ".a { background: linear-gradient(red, blue); background-color: red } \
         .a { background: -moz-linear-gradient(top, red, blue) }",
    );
    assert_eq!(s.background_color, red, "a foreign prefix does not reset the colour");
    assert_eq!(s.background_layers.len(), 1, "nor the image");

    // `none` over a gradient removes the gradient.
    let s = style_under(
        ".a { background: linear-gradient(red, blue) } .a { background: none }",
    );
    assert!(s.background_layers.is_empty());
    assert!(s.background_gradient.is_none(), "the gradient goes with its layer");
}

#[test]
#[cfg(target_os = "macos")]
fn a_four_digit_hex_colour_replaces_an_earlier_one() {
    // `#rgba` (css-color-4 §5.2). Minifiers write `transparent` as
    // `#0000`; the declaration was dropped, so the colour under it
    // stayed (weather.com's and squarespace's button resets).
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let attrs: rustkit_dom::AttrMap =
        [("class".to_string(), "a".to_string())].into_iter().collect();
    let vars = HashMap::new();
    let style_under = |css: &str| {
        let sheet = Stylesheet::parse(css).expect("css");
        engine.lctx.compute_style_for_element(
            "div",
            &attrs,
            &[sheet],
            &vars,
            &[],
            &[],
            SiblingContext::SOLE,
            None,
        )
    };
    let clear = rustkit_css::Color::new(0, 0, 0, 0.0);

    let s = style_under(".a { background-color: red } .a { background-color: #0000 }");
    assert_eq!(s.background_color, clear, "`background-color: #0000`");
    let s = style_under(".a { background-color: red } .a { background: #0000 }");
    assert_eq!(s.background_color, clear, "`background: #0000`");
    let s = style_under(".a { color: red } .a { color: #00F8 }");
    assert_eq!(s.color, rustkit_css::Color::new(0, 0, 255, 136.0 / 255.0));
}

#[test]
#[cfg(target_os = "macos")]
fn the_background_shorthand_sets_each_layers_position_size_and_repeat() {
    // css-backgrounds-3 §3.10. Only the image was taken, and only when
    // the layer began with it: `url(a.png) no-repeat` tiled, and
    // `no-repeat url(a.png)` had no image at all.
    use rustkit_css::BackgroundPositionValue::{Percent, Px};
    use rustkit_css::{BackgroundImage, BackgroundRepeat, BackgroundSize};
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let attrs: rustkit_dom::AttrMap =
        [("class".to_string(), "a".to_string())].into_iter().collect();
    let vars = HashMap::new();
    let style_under = |css: &str| {
        let sheet = Stylesheet::parse(css).expect("css");
        engine.lctx.compute_style_for_element(
            "div",
            &attrs,
            &[sheet],
            &vars,
            &[],
            &[],
            SiblingContext::SOLE,
            None,
        )
    };
    let url = |s: &ComputedStyle, i: usize| match &s.background_layers[i].image {
        BackgroundImage::Url(u) => u.clone(),
        other => panic!("layer {i} is not a url: {other:?}"),
    };

    let s = style_under(".a { background: url(a.png) no-repeat center / cover }");
    assert_eq!(s.background_layers.len(), 1);
    let l = &s.background_layers[0];
    assert_eq!(url(&s, 0), "a.png");
    assert_eq!(l.repeat, BackgroundRepeat::NoRepeat);
    assert_eq!((&l.position.x, &l.position.y), (&Percent(0.5), &Percent(0.5)));
    assert_eq!(l.size, BackgroundSize::Cover);

    // No whitespace around the slash, and the image last.
    let s = style_under(".a { background: no-repeat right bottom/contain url(a.png) }");
    let l = &s.background_layers[0];
    assert_eq!(url(&s, 0), "a.png");
    assert_eq!(l.repeat, BackgroundRepeat::NoRepeat);
    assert_eq!((&l.position.x, &l.position.y), (&Percent(1.0), &Percent(1.0)));
    assert_eq!(l.size, BackgroundSize::Contain);

    // A colour beside the image, lengths for position and size.
    let s = style_under(
        ".a { background: #ff0 linear-gradient(blue, blue) no-repeat 20px 10px / 30px 15px }",
    );
    let l = &s.background_layers[0];
    assert!(matches!(l.image, BackgroundImage::Gradient(_)));
    assert_eq!(s.background_color, rustkit_css::Color::new(255, 255, 0, 1.0));
    assert_eq!(l.repeat, BackgroundRepeat::NoRepeat);
    assert_eq!((&l.position.x, &l.position.y), (&Px(20.0), &Px(10.0)));
    assert_eq!(
        l.size,
        BackgroundSize::Explicit { width: Some(30.0), height: Some(15.0) }
    );

    // Each layer keeps its own; the first named is the topmost (last).
    let s = style_under(
        ".a { background: url(a.png) 50% 0 repeat-x, url(b.png) no-repeat }",
    );
    assert_eq!(s.background_layers.len(), 2);
    assert_eq!(url(&s, 1), "a.png");
    assert_eq!(s.background_layers[1].repeat, BackgroundRepeat::RepeatX);
    assert_eq!(s.background_layers[1].position.x, Percent(0.5));
    assert_eq!(url(&s, 0), "b.png");
    assert_eq!(s.background_layers[0].repeat, BackgroundRepeat::NoRepeat);

    // What a layer does not name is the initial value, not the last
    // declaration's.
    let s = style_under(
        ".a { background: url(a.png) no-repeat center } .a { background: url(b.png) }",
    );
    let l = &s.background_layers[0];
    assert_eq!(l.repeat, BackgroundRepeat::Repeat);
    assert_eq!((&l.position.x, &l.position.y), (&Percent(0.0), &Percent(0.0)));

    // A longhand after the shorthand still applies to its layer.
    let s = style_under(
        ".a { background: url(a.png) no-repeat; background-position: 10px 100% }",
    );
    let l = &s.background_layers[0];
    assert_eq!((&l.position.x, &l.position.y), (&Px(10.0), &Percent(1.0)));
    assert_eq!(l.repeat, BackgroundRepeat::NoRepeat);
}

#[test]
fn a_background_position_reads_its_keywords_by_axis() {
    use rustkit_css::BackgroundPositionValue::{Calc, Percent, Px};
    let at = |v: &str| {
        let p = parse_background_position(v);
        (p.x, p.y)
    };
    // One value: the other axis is centred.
    assert_eq!(at("left"), (Percent(0.0), Percent(0.5)));
    assert_eq!(at("bottom"), (Percent(0.5), Percent(1.0)));
    assert_eq!(at("top"), (Percent(0.5), Percent(0.0)));
    assert_eq!(at("25%"), (Percent(0.25), Percent(0.5)));
    // Two keywords in either order.
    assert_eq!(at("top right"), (Percent(1.0), Percent(0.0)));
    assert_eq!(at("right top"), (Percent(1.0), Percent(0.0)));
    assert_eq!(at("center bottom"), (Percent(0.5), Percent(1.0)));
    assert_eq!(at("bottom center"), (Percent(0.5), Percent(1.0)));
    assert_eq!(at("10px 20px"), (Px(10.0), Px(20.0)));
    // Edge and offset: from the near edge, or back from the far one.
    assert_eq!(at("left 10px top 20px"), (Px(10.0), Px(20.0)));
    assert_eq!(
        at("right 5px bottom 5px"),
        (Calc { percent: 1.0, px: -5.0 }, Calc { percent: 1.0, px: -5.0 })
    );
    assert_eq!(at("top 20px left"), (Percent(0.0), Px(20.0)));
}

#[test]
fn a_background_position_keeps_far_edge_offsets_and_calc() {
    // css-backgrounds-3 §3.6: `right 5px` is 5px in from the right edge,
    // and a position may be a `calc()` of a percentage and a length.
    // The far-edge offset was dropped and a `calc()` was split at its
    // spaces. Read as px for a 100x50 image in a 300x200 area.
    let at = |v: &str| {
        let p = parse_background_position(v);
        (p.x.to_px(300.0, 100.0), p.y.to_px(200.0, 50.0))
    };
    assert_eq!(at("right 5px bottom 10px"), (195.0, 140.0));
    assert_eq!(at("bottom 10px right 5px"), (195.0, 140.0));
    assert_eq!(at("right 10% top 20px"), (180.0, 20.0));
    assert_eq!(at("left 5px bottom"), (5.0, 150.0));
    assert_eq!(at("calc(100% - 20px) 0"), (180.0, 0.0));
    assert_eq!(at("10px calc(50% + 4px)"), (10.0, 79.0));
    assert_eq!(at("right calc(10px + 5px) top"), (185.0, 0.0));

    // The shorthand takes them as position tokens too.
    let (_, layer) =
        shorthand_layer_parts("url(a.png) no-repeat right 5px bottom 10px").expect("valid");
    let p = layer.position;
    assert_eq!((p.x.to_px(300.0, 100.0), p.y.to_px(200.0, 50.0)), (195.0, 140.0));
    let (_, layer) =
        shorthand_layer_parts("url(a.png) calc(100% - 20px) 50% / 100px no-repeat")
            .expect("valid");
    let p = &layer.position;
    assert_eq!((p.x.to_px(300.0, 100.0), p.y.to_px(200.0, 50.0)), (180.0, 75.0));
    assert_eq!(
        layer.size,
        rustkit_css::BackgroundSize::Explicit { width: Some(100.0), height: None }
    );
}

#[test]
fn a_shorthand_layers_url_is_taken_whole() {
    // The url ended at the first `)`, which a data: url may contain.
    let (color, layer) = shorthand_layer_parts(
        "url(\"data:image/svg+xml,<svg fill='rgb(0,0,0)'/>\") no-repeat #eee",
    )
    .expect("valid");
    assert_eq!(color, Some(rustkit_css::Color::new(238, 238, 238, 1.0)));
    match layer.image {
        rustkit_css::BackgroundImage::Url(u) => {
            assert_eq!(u, "data:image/svg+xml,<svg fill='rgb(0,0,0)'/>")
        }
        other => panic!("{other:?}"),
    }
    // No image: the layer still carries its longhands (#1813 R2); the
    // colour is still named.
    let (color, layer) = shorthand_layer_parts("none repeat-x red").expect("valid");
    assert_eq!(color, Some(rustkit_css::Color::new(255, 0, 0, 1.0)));
    assert!(matches!(layer.image, rustkit_css::BackgroundImage::None));
}

#[test]
fn split_important_strips_the_flag() {
    assert_eq!(split_important("red !important"), ("red", true));
    assert_eq!(split_important("red ! IMPORTANT "), ("red", true));
    assert_eq!(split_important("red!important"), ("red", true));
    assert_eq!(split_important("red"), ("red", false));
    // `important` without the bang is a value token, not the flag.
    assert_eq!(split_important("important"), ("important", false));
}

/// CSS Cascade 4 §6.1: importance outranks specificity, and inline
/// normal < author important < inline important. Mirrors specificity
/// box 5, which painted green for Chrome's red until n64.
#[test]
#[cfg(target_os = "macos")]
fn important_outranks_specificity_and_inline() {
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let sheet = Stylesheet::parse(
        "#t { background: green; color: green; } \
         .t { background: red !important; } \
         div { color: blue !important; }",
    )
    .expect("sheet");
    let vars = HashMap::new();
    let style_with = |inline: Option<&str>| {
        let mut a = attrs(&[("id", "t"), ("class", "t")]);
        if let Some(s) = inline {
            a.insert("style".to_string(), s.to_string());
        }
        engine.lctx.compute_style_for_element(
            "div",
            &a,
            std::slice::from_ref(&sheet),
            &vars,
            &[],
            &[],
            SiblingContext::SOLE,
            None,
        )
    };
    let red = rustkit_css::Color::new(255, 0, 0, 1.0);
    let blue = rustkit_css::Color::new(0, 0, 255, 1.0);
    let lime = rustkit_css::Color::new(0, 255, 0, 1.0);

    let s = style_with(None);
    assert_eq!(s.background_color, red, "(0,1,0) !important beats (1,0,0)");
    assert_eq!(s.color, blue, "(0,0,1) !important beats (1,0,0)");

    // Inline normal loses to author important.
    let s = style_with(Some("color: lime; background: lime"));
    assert_eq!(s.color, blue);
    assert_eq!(s.background_color, red);

    // Inline important wins over everything, and parses.
    let s = style_with(Some("color: lime !important"));
    assert_eq!(s.color, lime);
}

/// `inherit` copies the parent's computed value even where the UA arm
/// or a lower-specificity rule overwrote the inherited seed.
#[test]
#[cfg(target_os = "macos")]
fn inherit_keyword_takes_the_parent_value_over_ua_and_earlier_rules() {
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let sheet = Stylesheet::parse(
        "a { color: inherit; } \
         input { font-family: inherit; font-size: inherit; } \
         div { border-color: red; } \
         .k { border-color: inherit; }",
    )
    .expect("sheet");
    let vars = HashMap::new();
    let mut parent = ComputedStyle::new();
    parent.color = rustkit_css::Color::new(10, 20, 30, 1.0);
    parent.font_family = "system-ui".to_string();
    parent.font_size = rustkit_css::Length::Px(14.0);
    parent.border_top_color = rustkit_css::Color::new(1, 2, 3, 1.0);
    let style = |tag: &str, a: rustkit_dom::AttrMap| {
        engine.lctx.compute_style_for_element(
            tag,
            &a,
            std::slice::from_ref(&sheet),
            &vars,
            &[],
            &[],
            SiblingContext::SOLE,
            Some(&parent),
        )
    };

    assert_eq!(style("a", attrs(&[])).color, parent.color, "not the UA link blue");
    let input = style("input", attrs(&[]));
    assert_eq!(input.font_family, "system-ui", "not the UA control Arial");
    assert_eq!(input.font_size, rustkit_css::Length::Px(14.0));
    assert_eq!(
        style("div", attrs(&[("class", "k")])).border_top_color,
        parent.border_top_color,
        "a non-inherited property takes the parent's value, not the earlier rule's"
    );
    assert_eq!(
        style("div", attrs(&[("style", "color: inherit")])).color,
        parent.color,
        "inline inherit"
    );
}

#[test]
fn selector_segments_match_committed_chrome_baseline() {
    // `body > div.header:nth-of-type(1)` — two sibling divs, so indexed.
    assert_eq!(
        Engine::selector_segment("div", &attrs(&[("class", "header")]), 1, 2, false),
        "div.header:nth-of-type(1)"
    );
    // `... > h1` — the only h1 among its siblings, so NO nth-of-type.
    assert_eq!(Engine::selector_segment("h1", &attrs(&[]), 1, 1, false), "h1");
    // A unique tag that nonetheless carries a class.
    assert_eq!(
        Engine::selector_segment("div", &attrs(&[("class", "grid")]), 2, 2, false),
        "div.grid:nth-of-type(2)"
    );
}

/// Chrome's capture concatenated the RAW `className` after one dot, so a
/// multi-class element yields `div.card-icon purple` — space and all. It is
/// not valid CSS; it is the committed key, and 572 baseline selectors use
/// this form. Emitting the "correct" `div.card-icon.purple` would join
/// against nothing.
#[test]
fn multi_class_selector_keeps_the_baseline_space_form() {
    assert_eq!(
        Engine::selector_segment("div", &attrs(&[("class", "card-icon purple")]), 1, 1, false),
        "div.card-icon purple"
    );
}

#[test]
fn nth_of_type_is_omitted_for_a_lone_sibling_and_present_otherwise() {
    assert_eq!(Engine::selector_segment("p", &attrs(&[]), 1, 1, false), "p");
    assert_eq!(
        Engine::selector_segment("p", &attrs(&[]), 2, 3, false),
        "p:nth-of-type(2)"
    );
}

/// An id short-circuits the whole path (`#versionBadge` in the about
/// baseline), and body reports `html > body`.
#[test]
fn reported_selector_honors_id_short_circuit_and_body_root() {
    assert_eq!(
        Engine::reported_selector("body > span.badge", &attrs(&[("id", "versionBadge")])),
        "#versionBadge"
    );
    assert_eq!(
        Engine::reported_selector("body", &attrs(&[])),
        "html > body"
    );
    assert_eq!(
        Engine::reported_selector("body > div.header:nth-of-type(1)", &attrs(&[])),
        "body > div.header:nth-of-type(1)"
    );
    // An id on body still wins over the body special case.
    assert_eq!(
        Engine::reported_selector("body", &attrs(&[("id", "top")])),
        "#top"
    );
}

/// The `Option` on identity is load-bearing. Anonymous and text boxes have
/// no originating element; if the export gave them a selector the oracle
/// would pair them with real Chrome elements and report geometry failures
/// that do not exist.
#[test]
fn export_omits_identity_for_anonymous_and_text_boxes() {
    use rustkit_css::ComputedStyle;

    let text = LayoutBox::new(BoxType::Text("hello".into()), ComputedStyle::new());
    let json = layout_box_to_json(&text);
    assert_eq!(json["type"], "text");
    assert!(
        json.get("selector").is_none() && json.get("element_id").is_none(),
        "text box leaked an identity into the export: {json}"
    );

    let anon = LayoutBox::new(BoxType::AnonymousBlock, ComputedStyle::new());
    let json = layout_box_to_json(&anon);
    assert_eq!(json["type"], "anonymous_block");
    assert!(
        json.get("selector").is_none() && json.get("element_id").is_none(),
        "anonymous box leaked an identity into the export: {json}"
    );
}

/// The other half: a box that DOES come from an element must carry all
/// three fields, or the oracle has no join key at all.
#[test]
fn export_emits_identity_for_element_boxes() {
    use rustkit_css::ComputedStyle;

    let mut element = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    element.set_identity(ElementIdentity {
        element_id: 7,
        tag: "div".into(),
        selector: "body > div.header:nth-of-type(1)".into(),
    });

    let json = layout_box_to_json(&element);
    assert_eq!(json["element_id"], 7);
    assert_eq!(json["tag"], "div");
    assert_eq!(json["selector"], "body > div.header:nth-of-type(1)");
}

/// Image and form-control boxes take early-return paths in the export. They
/// are still elements, so they must still be joinable — this is the case a
/// naive "add the fields at the end" change silently misses.
#[test]
fn export_emits_identity_for_image_and_form_control_boxes() {
    use rustkit_css::ComputedStyle;

    let mut image = LayoutBox::new(
        BoxType::Image {
            url: String::new(),
            natural_width: 10.0,
            natural_height: 10.0,
        },
        ComputedStyle::new(),
    );
    image.set_identity(ElementIdentity {
        element_id: 3,
        tag: "img".into(),
        selector: "body > img".into(),
    });
    let json = layout_box_to_json(&image);
    assert_eq!(json["type"], "image");
    assert_eq!(
        json["selector"], "body > img",
        "image box lost its join key"
    );
    assert_eq!(json["element_id"], 3);
}

/// Chrome's baseline is `getBoundingClientRect` — the BORDER box — and the
/// geometry gate falls back to a node's flat `rect` when `border_box` is
/// absent. A replaced element that exports only its CONTENT rect is
/// therefore compared against the wrong box, and reports its own border as
/// a layout defect. Both rects must be present and must differ when the
/// element has a border.
#[test]
fn a_replaced_element_exports_its_border_box_and_not_only_its_content_rect() {
    use rustkit_css::ComputedStyle;

    let mut image = LayoutBox::new(
        BoxType::Image {
            url: String::new(),
            natural_width: 100.0,
            natural_height: 100.0,
        },
        ComputedStyle::new(),
    );
    image.dimensions.content = Rect::new(11.0, 21.0, 100.0, 100.0);
    image.dimensions.border.left = 1.0;
    image.dimensions.border.right = 1.0;
    image.dimensions.border.top = 1.0;
    image.dimensions.border.bottom = 1.0;

    let json = layout_box_to_json(&image);
    assert_eq!(json["rect"]["width"], 100.0, "rect stays the content rect");
    assert_eq!(json["content_rect"]["width"], 100.0);
    assert_eq!(
        json["border_box"]["width"], 102.0,
        "image exported no border box, so the oracle would compare its \
         content rect against Chrome's border box"
    );
    assert_eq!(json["border_box"]["x"], 10.0);
    assert_eq!(json["border_box"]["y"], 20.0);
    assert_eq!(json["margin_box"]["width"], 102.0);

    let mut control = LayoutBox::new(
        BoxType::FormControl(rustkit_layout::FormControlType::Button {
            label: "Go".into(),
            button_type: "button".into(),
        }),
        ComputedStyle::new(),
    );
    control.dimensions.content = Rect::new(5.0, 5.0, 40.0, 20.0);
    control.dimensions.border.left = 2.0;
    control.dimensions.border.right = 2.0;
    let json = layout_box_to_json(&control);
    assert_eq!(json["border_box"]["width"], 44.0);
    assert_eq!(json["rect"]["width"], 40.0);
}

/// An empty selector path means "identity not tracked" — the box is above
/// or outside what Chrome's capture keys (html, head, foreign content).
/// Stamping it anyway produces an identity whose join key is the empty
/// string, which joins nothing and turns the box into a reported phantom
/// instead of an excluded one. It must also not consume an element id.
#[test]
fn an_untracked_path_stamps_no_identity_and_burns_no_id() {
    use rustkit_css::ComputedStyle;

    let ids = Cell::new(7);
    let mut b = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    Engine::attach_identity(&mut b, "", &rustkit_dom::AttrMap::new(), "html", &ids);
    assert!(
        b.identity().is_none(),
        "a box with no Chrome-side path was stamped with a join key"
    );
    assert_eq!(ids.get(), 7, "an untracked box consumed an element id");

    Engine::attach_identity(&mut b, "body > div", &rustkit_dom::AttrMap::new(), "div", &ids);
    assert_eq!(b.identity().map(|i| i.selector.clone()), Some("body > div".into()));
    assert_eq!(ids.get(), 8);
}

/// `set_identity` is the only way in, so `element_id` and `identity` can
/// never disagree — a box either joins or is excluded, never half of each.
#[test]
fn identity_and_element_id_stay_in_lockstep() {
    use rustkit_css::ComputedStyle;

    let mut b = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    assert!(b.identity().is_none() && b.element_id().is_none());

    b.set_identity(ElementIdentity {
        element_id: 42,
        tag: "section".into(),
        selector: "body > section".into(),
    });
    assert_eq!(b.element_id(), Some(42));
    assert_eq!(b.identity().map(|i| i.element_id), Some(42));
}

/// Chrome's `getSelector()` builds body's OWN segment (tag + class) before it
/// reaches `html`, so a classed body reports `html > body.focus-mode`
/// (chrome board, focus_mode rows: Chrome `html > body.focus-mode`, RustKit
/// `html > body`, one missing_box + one phantom_box on every size). Its
/// descendants still hang off a bare `body`.
#[test]
fn reported_selector_keeps_the_class_of_a_classed_body() {
    assert_eq!(
        Engine::reported_selector("body", &attrs(&[("class", "focus-mode")])),
        "html > body.focus-mode"
    );
    assert_eq!(
        Engine::reported_selector("body", &attrs(&[("class", "  a  b ")])),
        "html > body.a b"
    );
    assert_eq!(
        Engine::reported_selector("body > div.x", &attrs(&[("class", "x")])),
        "body > div.x"
    );
}

/// The join key is only worth anything if it actually JOINS. This walks the
/// real fixture DOMs with the same three helpers the layout builder uses
/// (`child_selector_segments`, `child_selector_path`, `reported_selector`)
/// and checks the selectors produced against the committed Chrome
/// baselines. Needs no GPU, so it runs everywhere.
///
/// Chrome's capture skips zero-size elements and head-ish tags, so RustKit
/// legitimately produces selectors Chrome does not have. The direction that
/// matters for the oracle is the other one: every Chrome element must be
/// findable, or the geometry gate silently scores fewer boxes than it
/// claims.
#[test]
fn every_chrome_baseline_selector_is_reproduced_on_the_real_corpus() {
    use rustkit_dom::NodeType;
    use std::path::PathBuf;

    fn walk(node: &Rc<Node>, path: &str, foreign: bool, out: &mut Vec<String>) {
        if path.is_empty() {
            return;
        }
        let mut children_foreign = foreign;
        if let NodeType::Element {
            tag_name,
            attributes,
            ..
        } = &node.node_type
        {
            out.push(Engine::reported_selector(path, attributes));
            children_foreign =
                foreign || Engine::enters_foreign_content(&tag_name.to_lowercase());
        }
        let children = node.children();
        let segments = Engine::child_selector_segments(&children, children_foreign);
        for (i, child) in children.iter().enumerate() {
            let child_path =
                Engine::child_selector_path(path, segments.get(i).and_then(|s| s.as_deref()));
            walk(child, &child_path, children_foreign, out);
        }
    }

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let cases = [
        ("websuite/cases/card-grid", "baselines/chrome-148/websuite/card-grid"),
        ("websuite/cases/article-typography", "baselines/chrome-148/websuite/article-typography"),
        ("websuite/cases/flex-positioning", "baselines/chrome-148/websuite/flex-positioning"),
        ("websuite/cases/css-selectors", "baselines/chrome-148/websuite/css-selectors"),
        ("websuite/cases/sticky-scroll", "baselines/chrome-148/websuite/sticky-scroll"),
        ("websuite/cases/image-gallery", "baselines/chrome-148/websuite/image-gallery"),
        ("websuite/cases/form-elements", "baselines/chrome-148/websuite/form-elements"),
        ("websuite/cases/gradient-backgrounds", "baselines/chrome-148/websuite/gradient-backgrounds"),
        ("websuite/micro/backgrounds", "baselines/chrome-148/micro/backgrounds"),
        ("websuite/micro/bg-pure", "baselines/chrome-148/micro/bg-pure"),
        ("websuite/micro/bg-solid", "baselines/chrome-148/micro/bg-solid"),
        ("websuite/micro/combinators", "baselines/chrome-148/micro/combinators"),
        ("websuite/micro/form-controls", "baselines/chrome-148/micro/form-controls"),
        ("websuite/micro/gpu-gradient-regression", "baselines/chrome-148/micro/gpu-gradient-regression"),
        ("websuite/micro/gradient-no-radius", "baselines/chrome-148/micro/gradient-no-radius"),
        ("websuite/micro/gradient-radius-only", "baselines/chrome-148/micro/gradient-radius-only"),
        ("websuite/micro/gradients", "baselines/chrome-148/micro/gradients"),
        ("websuite/micro/images-intrinsic", "baselines/chrome-148/micro/images-intrinsic"),
        ("websuite/micro/pseudo-classes", "baselines/chrome-148/micro/pseudo-classes"),
        ("websuite/micro/rounded-corners", "baselines/chrome-148/micro/rounded-corners"),
        ("websuite/micro/specificity", "baselines/chrome-148/micro/specificity"),
        ("crates/hiwave-app/src/ui|about.html", "baselines/chrome-148/builtins/about"),
        ("crates/hiwave-app/src/ui|new_tab.html", "baselines/chrome-148/builtins/new_tab"),
        ("crates/hiwave-app/src/ui|settings.html", "baselines/chrome-148/builtins/settings"),
        ("crates/hiwave-app/src/ui|shelf.html", "baselines/chrome-148/builtins/shelf"),
        ("crates/hiwave-app/src/ui|chrome_rustkit.html", "baselines/chrome-148/builtins/chrome_rustkit"),
    ];

    let mut checked = 0usize;
    let mut total_expected = 0usize;
    let mut missing: Vec<String> = Vec::new();

    for (case_dir, baseline_dir) in cases {
        let html_path = match case_dir.split_once('|') {
            Some((dir, file)) => root.join(dir).join(file),
            None => root.join(case_dir).join("index.html"),
        };
        let rects_path = root.join(baseline_dir).join("layout-rects.json");
        let (html, rects) = match (
            std::fs::read_to_string(&html_path),
            std::fs::read_to_string(&rects_path),
        ) {
            (Ok(h), Ok(r)) => (h, r),
            _ => continue, // corpus not checked out; nothing to assert
        };

        let document = Rc::new(Document::parse_html(&html).expect("fixture parses"));
        let body = document.body().expect("fixture has a body");
        let mut produced = Vec::new();
        walk(&body, "body", false, &mut produced);
        let produced: std::collections::HashSet<&str> =
            produced.iter().map(|s| s.as_str()).collect();

        let baseline: serde_json::Value = serde_json::from_str(&rects).expect("baseline parses");
        let elements = baseline["elements"].as_array().expect("elements array");
        assert!(!elements.is_empty(), "{case_dir}: empty baseline");

        for element in elements {
            let selector = element["selector"].as_str().expect("selector is a string");
            total_expected += 1;
            if !produced.contains(selector) {
                missing.push(format!("{case_dir} :: {selector}"));
            }
        }
        checked += 1;
    }

    assert!(checked > 0, "no corpus cases were readable; test would be vacuous");
    assert!(
        missing.is_empty(),
        "{} of {} Chrome baseline selectors across {} cases could not be reproduced \
         by RustKit's generator, so the geometry oracle would silently skip them:\n{}",
        missing.len(),
        total_expected,
        checked,
        missing
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    eprintln!("join check: {total_expected} baseline selectors reproduced across {checked} cases");
}
