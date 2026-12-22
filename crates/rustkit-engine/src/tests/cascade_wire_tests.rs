use super::*;

fn engine() -> Engine {
    Engine::new(EngineConfig::default()).expect("engine")
}

#[test]
fn an_unclosed_pseudo_class_paren_closes_at_the_end() {
    assert_eq!(SelectorMatcher.parse_pseudo_class("not("), ("not".into(), Some(String::new()), 4));
    assert_eq!(SelectorMatcher.parse_pseudo_class("not(.a"), ("not".into(), Some(".a".into()), 6));
    assert_eq!(SelectorMatcher.parse_pseudo_class("is(a, b(c)"), ("is".into(), Some("a, b(c)".into()), 10));
    assert_eq!(SelectorMatcher.parse_pseudo_class("not(.a) b"), ("not".into(), Some(".a".into()), 7));
    // Through the matchers too: no panic, and no match to invent.
    let attrs = rustkit_dom::AttrMap::new();
    for sel in ["div:not(", "div:not(.a", ":is(div"] {
        let _ = SelectorMatcher.selector_matches(sel, "div", &attrs, &[], &[], SiblingContext::SOLE);
    }
}

fn find<'a>(b: &'a LayoutBox, pred: &dyn Fn(&LayoutBox) -> bool) -> Option<&'a LayoutBox> {
    if pred(b) {
        return Some(b);
    }
    b.children.iter().find_map(|c| find(c, pred))
}

/// The background of the one box whose width is `width` px, as (r, g, b).
fn background_of(css: &str, body: &str, width: f32) -> (u8, u8, u8) {
    let e = engine();
    let html = format!("<html><head><style>{css}</style></head><body>{body}</body></html>");
    let d = Document::parse_html(&html).expect("parse");
    let layout = e.build_layout_from_document(&d, &[]);
    let b = find(&layout, &|b| {
        matches!(b.style.width, rustkit_css::Length::Px(w) if w == width)
    })
    .expect("box");
    let c = b.style.background_color;
    (c.r, c.g, c.b)
}

const GREEN: (u8, u8, u8) = (0, 255, 0);
const X: &str = r#"<div id="x" class="c" style="width:50px;height:10px"></div>"#;

#[test]
fn the_layer_pins_selectors_match_the_box() {
    // Guards the pins below against passing vacuously.
    for sel in ["#x", ".c", "div"] {
        let css = format!("{sel} {{ background: #0f0 }}");
        assert_eq!(background_of(&css, X, 50.0), GREEN, "{sel}");
    }
    assert_eq!(background_of("#x { background: #0f0 } .c { background: #f00 }", X, 50.0), GREEN);
}

// cascade layers: linkedin's 1.3 MB sheet is all `@layer` blocks, and
// flattened in source order its `reset` rules undid the page's styling.
#[test]
fn a_later_layer_beats_an_earlier_one_whatever_the_specificity() {
    let css = "@layer a, b; @layer b { div { background: #0f0 } } @layer a { #x { background: #f00 } }";
    assert_eq!(background_of(css, X, 50.0), GREEN);
}

#[test]
fn an_unlayered_rule_beats_every_layer() {
    let css = "div { background: #0f0 } @layer a { #x { background: #f00 } }";
    assert_eq!(background_of(css, X, 50.0), GREEN);
}

#[test]
fn important_declarations_take_the_layers_in_reverse() {
    let css = "@layer a { div { background: #0f0 !important } } \
               @layer b { #x { background: #f00 !important } } \
               #x { background: #f00 !important }";
    assert_eq!(background_of(css, X, 50.0), GREEN);
}

#[test]
fn a_layers_own_rules_beat_its_sublayers() {
    let css = "@layer a { div { background: #0f0 } @layer inner { #x { background: #f00 } } }";
    assert_eq!(background_of(css, X, 50.0), GREEN);
}

#[test]
fn the_first_declaration_of_a_layer_name_fixes_its_place() {
    // `b` is declared first by the statement, so a later `@layer a`
    // block ranks above it even though b's block comes last.
    let css = "@layer b; @layer a { #x { background: #0f0 } } @layer b { #x { background: #f00 } }";
    assert_eq!(background_of(css, X, 50.0), GREEN);
}

#[test]
fn a_pseudo_element_cascades_by_layer_too() {
    let css = "@layer a, b; @layer b { #x::before { content: \"\"; display: block; width: 7px; background: #0f0 } } \
               @layer a { #x::before { background: #f00 } }";
    assert_eq!(background_of(css, X, 7.0), GREEN);
}

// `revert-layer` (CSS Cascade 5 §7.3.3): linkedin's layered bundle hides
// its hero with `display: none` and shows it on desktop with
// `display: revert-layer`, both in the `overrides` layer.
const RED: (u8, u8, u8) = (255, 0, 0);

#[test]
fn revert_layer_rolls_back_to_the_layer_below() {
    let css = "@layer a, b; @layer a { .c { background-color: #0f0 } } \
               @layer b { .c { background-color: #f00 } #x { background-color: revert-layer } }";
    assert_eq!(background_of(css, X, 50.0), GREEN);
}

#[test]
fn revert_layer_only_counts_when_it_wins_its_own_layer() {
    // The layer's winner is the id rule's red, so the lower-specificity
    // `revert-layer` is an ordinary loser.
    let css = "@layer a, b; @layer a { .c { background-color: #0f0 } } \
               @layer b { #x { background-color: #f00 } .c { background-color: revert-layer } }";
    assert_eq!(background_of(css, X, 50.0), RED);
}

#[test]
fn revert_layer_leaves_the_layers_above_alone() {
    let css = "@layer a, b, c; @layer a { .c { background-color: #f00 } } \
               @layer b { .c { background-color: revert-layer } } \
               @layer c { .c { background-color: #0f0 } }";
    assert_eq!(background_of(css, X, 50.0), GREEN);
}

#[test]
fn an_unlayered_revert_layer_rolls_back_to_the_layered_result() {
    let css = "@layer a { .c { background-color: #0f0 } } \
               .c { background-color: #f00 } #x { background-color: revert-layer }";
    assert_eq!(background_of(css, X, 50.0), GREEN);
}

#[test]
fn an_important_revert_layer_rolls_back_among_important_declarations() {
    // Important layers run in reverse, so `b` is the lower one here.
    let css = "@layer a, b; @layer b { .c { background-color: #0f0 !important } } \
               @layer a { .c { background-color: #f00 !important } \
                          #x { background-color: revert-layer !important } }";
    assert_eq!(background_of(css, X, 50.0), GREEN);
}

#[test]
fn revert_layer_shows_what_the_same_layer_hid() {
    // linkedin's shape: `display: none`, then `revert-layer` in the same
    // layer, back to the atoms layer's display. A hidden box is not in
    // the tree at all, so `background_of` panics without the rollback.
    // (linkedin puts the `revert-layer` under `@media`; an ad-hoc build
    // has no viewport and keeps no conditional rule, so that part is
    // checked on the saved page with a release build instead.)
    let css = "@layer atoms, overrides; \
               @layer atoms { .c { display: grid; background-color: #0f0 } } \
               @layer overrides { .c { display: none } #x { display: revert-layer } }";
    assert_eq!(background_of(css, X, 50.0), GREEN);
}

#[test]
fn a_pseudo_element_reverts_its_layer_too() {
    let css = "@layer a, b; \
               @layer a { #x::before { content: \"\"; display: block; width: 7px; background-color: #0f0 } } \
               @layer b { #x::before { background-color: #f00 } #x::before { background-color: revert-layer } }";
    assert_eq!(background_of(css, X, 7.0), GREEN);
}

// CSS nesting: linkedin's layered bundle stacks its hero with
// `.stack { display: grid; & > * { grid-area: 1/-1 } }`.
const IN_P: &str = r#"<div class="p"><div id="x" class="c" style="width:50px;height:10px"></div></div>"#;

#[test]
fn a_nested_rule_styles_the_parents_child() {
    assert_eq!(background_of(".p { & > .c { background: #0f0 } }", IN_P, 50.0), GREEN);
    assert_eq!(background_of(".p { .c { background: #0f0 } }", IN_P, 50.0), GREEN);
}

#[test]
fn a_nested_rule_under_a_complex_parent_list_matches() {
    let css = ".q, .p > div { & { background: #0f0 } }";
    assert_eq!(background_of(css, IN_P, 50.0), GREEN);
}

#[test]
fn the_rule_after_a_nested_rule_still_applies() {
    let css = ".p { & .zz { color: red } } #x { background: #0f0 }";
    assert_eq!(background_of(css, IN_P, 50.0), GREEN);
}

#[test]
fn nested_grid_area_stacks_the_children() {
    let e = engine();
    let html = r#"<html><head><style>
        body { margin: 0 }
        .stack { display: grid; & > * { grid-area: 1/-1; min-width: 0 } }
        </style></head><body><div class="stack">
        <div style="width:30px;height:20px"></div><div style="width:40px;height:20px"></div>
        </div></body></html>"#;
    let d = Document::parse_html(html).expect("parse");
    let layout = e.build_layout_from_document(&d, &[]);
    let y = |w: f32| {
        find(&layout, &|b| matches!(b.style.width, rustkit_css::Length::Px(v) if v == w))
            .expect("box")
            .dimensions
            .content
            .y
    };
    assert_eq!(y(30.0), y(40.0), "both items sit in the one stacked cell");
}

// transform (#48)
#[test]
fn an_invalid_transform_leaves_the_previous_value_untouched() {
    let e = engine();
    let mut style = ComputedStyle::default();
    e.lctx.apply_style_property(&mut style, "transform", "scale(2)");
    let before = style.transform.ops.len();
    e.lctx.apply_style_property(&mut style, "transform", "!!!garbage!!!");
    assert_eq!(
        style.transform.ops.len(),
        before,
        "invalid value must not clobber the computed transform"
    );
}

// An invalid declaration is dropped at parse time (css-syntax-3 §8,
// css-cascade-4 §4.2), so a shorthand that does not parse must leave
// every longhand an earlier declaration set. These shorthands reset
// their longhands (or applied the parts they could read) first.
#[test]
fn an_invalid_background_shorthand_keeps_the_earlier_background() {
    let e = engine();
    let red = rustkit_css::Color::new(255, 0, 0, 1.0);
    let mut s = ComputedStyle::default();
    e.lctx.apply_style_property(&mut s, "background", "red");
    e.lctx.apply_style_property(&mut s, "background", "invalid-junk(1)");
    assert_eq!(s.background_color, red, "the colour stays");

    let mut s = ComputedStyle::default();
    e.lctx.apply_style_property(&mut s, "background", "linear-gradient(red, blue) red");
    e.lctx.apply_style_property(&mut s, "background", "url(a.png) no-repeat, bogus");
    assert_eq!(s.background_color, red, "one bad layer drops the whole value");
    assert_eq!(s.background_layers.len(), 1, "the image stays");
    assert!(s.background_gradient.is_some());

    // A valid value still resets what it does not name.
    e.lctx.apply_style_property(&mut s, "background", "none");
    assert_eq!(s.background_color, rustkit_css::Color::TRANSPARENT);
    assert!(s.background_layers.is_empty());
}

#[test]
fn an_invalid_background_color_keeps_the_earlier_colour() {
    let e = engine();
    let mut s = ComputedStyle::default();
    e.lctx.apply_style_property(&mut s, "background-color", "red");
    e.lctx.apply_style_property(&mut s, "background-color", "invalid-junk(1)");
    assert_eq!(s.background_color, rustkit_css::Color::new(255, 0, 0, 1.0));
}

#[test]
fn an_invalid_border_shorthand_keeps_the_earlier_border() {
    let e = engine();
    let red = rustkit_css::Color::new(255, 0, 0, 1.0);
    for property in ["border", "border-top"] {
        let mut s = ComputedStyle::default();
        e.lctx.apply_style_property(&mut s, property, "2px solid red");
        e.lctx.apply_style_property(&mut s, property, "invalid-junk(1)");
        assert_eq!(s.border_top_width, rustkit_css::Length::Px(2.0), "{property}: width");
        assert_eq!(s.border_top_style, rustkit_css::BorderStyle::Solid, "{property}: style");
        assert_eq!(s.border_top_color, red, "{property}: colour");
        e.lctx.apply_style_property(&mut s, property, "4px dashed bogus");
        assert_eq!(s.border_top_width, rustkit_css::Length::Px(2.0), "{property}: bad colour");
    }
}

#[test]
fn an_invalid_flex_shorthand_keeps_the_earlier_flex() {
    let e = engine();
    // Three bare numbers are invalid: the basis needs a unit unless it
    // is `0` (`flex: 1 1 0` stays valid).
    for junk in ["1 junk", "junk 5", "1 2 3 4", "1 2 junk", "1 2 3", "1 1 1"] {
        let mut s = ComputedStyle::default();
        e.lctx.apply_style_property(&mut s, "flex", "2 3 10px");
        e.lctx.apply_style_property(&mut s, "flex", junk);
        assert_eq!(s.flex_grow, 2.0, "flex: {junk}");
        assert_eq!(s.flex_shrink, 3.0, "flex: {junk}");
        assert_eq!(s.flex_basis, rustkit_css::FlexBasis::Length(10.0), "flex: {junk}");
    }
}

// A function or `*-content` basis is valid: the declaration applies
// (grow and shrink at least) rather than being dropped, which left
// the initial shrink of 1 on a `flex: 0 0 calc(...)` card.
#[test]
fn a_flex_shorthand_with_a_function_basis_keeps_grow_and_shrink() {
    let e = engine();
    for value in [
        "0 0 calc(50% - 10px)",
        "0 0 calc( 50% - 10px )",
        "0 0 min(50%, 200px)",
        "0 0 max(50%, 200px)",
        "0 0 clamp(100px, 50%, 300px)",
        "0 0 fit-content(200px)",
        "0 0 min-content",
        "0 0 max-content",
        "0 0 fit-content",
        "0 0 content",
    ] {
        let mut s = ComputedStyle::default();
        e.lctx.apply_style_property(&mut s, "flex", "3 3 10px");
        e.lctx.apply_style_property(&mut s, "flex", value);
        assert_eq!(s.flex_grow, 0.0, "flex: {value}");
        assert_eq!(s.flex_shrink, 0.0, "flex: {value}");
    }
    let mut s = ComputedStyle::default();
    e.lctx.apply_style_property(&mut s, "flex", "3 3 10px");
    e.lctx.apply_style_property(&mut s, "flex", "2 calc(100% - 20px)");
    assert_eq!((s.flex_grow, s.flex_shrink), (2.0, 1.0), "flex: <grow> <calc basis>");
}

#[test]
fn an_invalid_font_shorthand_keeps_the_earlier_font() {
    let e = engine();
    let mut s = ComputedStyle::default();
    e.lctx.apply_style_property(&mut s, "font", "italic bold 20px serif");
    let (size, weight, font_style) = (s.font_size.clone(), s.font_weight, s.font_style);
    e.lctx.apply_style_property(&mut s, "font", "bogus 30px serif");
    assert_eq!(s.font_size, size, "an unknown prefix token drops the value");
    assert_eq!(s.font_weight, weight);
    assert_eq!(s.font_style, font_style);
    // Every prefix keyword the grammar allows still parses.
    e.lctx.apply_style_property(&mut s, "font", "normal small-caps 300 condensed 30px serif");
    assert_eq!(s.font_size, rustkit_css::Length::Px(30.0));
}

// The `text` box (backgrounds-4) and min()/max()/clamp() positions and
// sizes are valid: the layer applies instead of being dropped.
#[test]
fn a_background_shorthand_keeps_text_clip_and_math_positions() {
    let e = engine();
    let mut s = ComputedStyle::default();
    e.lctx.apply_style_property(&mut s, "background", "linear-gradient(red, blue) text");
    assert_eq!(s.background_layers.len(), 1, "text clip");
    assert_eq!(s.background_layers[0].clip, rustkit_css::BackgroundClip::Text);
    let mut s = ComputedStyle::default();
    e.lctx.apply_style_property(&mut s, "background", "url(a.png) padding-box text");
    assert_eq!(s.background_layers[0].clip, rustkit_css::BackgroundClip::Text);
    for value in [
        "url(a.png) min(10px, 5%) 0 no-repeat",
        "url(a.png) max(10px, 5%) center no-repeat",
        "url(a.png) clamp(0px, 10%, 20px) 50% no-repeat",
        "url(a.png) center / min(100px, 50%) no-repeat",
        "url(a.png) center / clamp(10px, 50%, 100px) auto",
    ] {
        let mut s = ComputedStyle::default();
        e.lctx.apply_style_property(&mut s, "background", "red");
        e.lctx.apply_style_property(&mut s, "background", value);
        assert_eq!(s.background_layers.len(), 1, "{value}: the layer applies");
    }
}

// An angle is only valid right after `oblique`, in any angle unit.
#[test]
fn a_font_shorthand_takes_an_angle_only_after_oblique() {
    let e = engine();
    for junk in ["10deg 30px serif", "bolddeg 30px serif", "oblique xdeg 30px serif"] {
        let mut s = ComputedStyle::default();
        e.lctx.apply_style_property(&mut s, "font", "20px serif");
        e.lctx.apply_style_property(&mut s, "font", junk);
        assert_eq!(s.font_size, rustkit_css::Length::Px(20.0), "font: {junk}");
    }
    for valid in [
        "oblique 10deg 30px serif",
        "oblique -14deg 30px serif",
        "oblique 0.2rad 30px serif",
        "oblique 15grad 30px serif",
        "oblique 0.05turn 30px serif",
    ] {
        let mut s = ComputedStyle::default();
        e.lctx.apply_style_property(&mut s, "font", "20px serif");
        e.lctx.apply_style_property(&mut s, "font", valid);
        assert_eq!(s.font_size, rustkit_css::Length::Px(30.0), "font: {valid}");
    }
}

// A colour RustKit cannot resolve yet (`currentcolor`, `oklch()`,
// `color()` ...) is still a VALID colour: the shorthand is kept and its
// other parts apply, the colour itself is left unpainted. Space-syntax
// and percent `rgb()`/`hsl()` used to be in this list; they resolve now
// (Chromium 143's computed values).
#[test]
fn a_border_shorthand_with_an_unresolved_colour_keeps_width_and_style() {
    let e = engine();
    let red = rustkit_css::Color::new(255, 0, 0, 1.0);
    for (property, value, want) in [
        ("border", "1px solid rgb(0 0 0 / 10%)", rustkit_css::Color::new(0, 0, 0, 0.1)),
        ("border-top", "1px solid rgb(229 231 235 / 1)", rustkit_css::Color::new(229, 231, 235, 1.0)),
        ("border", "1px solid rgba(0,0,0,10%)", rustkit_css::Color::new(0, 0, 0, 0.1)),
        ("border", "1px solid rgb(100%,0%,0%)", rustkit_css::Color::new(255, 0, 0, 1.0)),
        ("border", "1px solid hsl(210 40% 96%)", rustkit_css::Color::new(241, 245, 249, 1.0)),
    ] {
        let mut s = ComputedStyle::default();
        e.lctx.apply_style_property(&mut s, property, "4px dashed red");
        e.lctx.apply_style_property(&mut s, property, value);
        assert_eq!(s.border_top_width, rustkit_css::Length::Px(1.0), "{property}: {value}");
        assert_eq!(s.border_top_color, want, "{property}: {value}");
    }
    for (property, value) in [
        ("border", "1px solid currentColor"),
        ("border", "1px solid oklch(0.7 0.1 200)"),
        ("border", "1px solid lab(50% 40 59)"),
        ("border", "1px solid hwb(0 0% 0%)"),
        ("border", "1px solid color(display-p3 1 0 0)"),
        ("border", "1px solid color-mix(in lab, red 50%, blue)"),
    ] {
        let mut s = ComputedStyle::default();
        e.lctx.apply_style_property(&mut s, property, "4px dashed red");
        e.lctx.apply_style_property(&mut s, property, value);
        assert_eq!(s.border_top_width, rustkit_css::Length::Px(1.0), "{property}: {value}");
        assert_eq!(
            s.border_top_style,
            rustkit_css::BorderStyle::Solid,
            "{property}: {value}"
        );
        assert_eq!(s.border_top_color, red, "{property}: {value}: colour left as it was");
    }
    // A token that is not colour-shaped still drops the declaration.
    let mut s = ComputedStyle::default();
    e.lctx.apply_style_property(&mut s, "border", "2px solid red");
    e.lctx.apply_style_property(&mut s, "border", "1px dashed nonsense(1)");
    assert_eq!(s.border_top_width, rustkit_css::Length::Px(2.0));
}

// `color-mix()` resolves (css-color-5 §2): the reduced page's
// `background: red; background: color-mix(...)` painted nothing.
#[test]
fn a_color_mix_colour_is_painted() {
    let e = engine();
    let half_green = rustkit_css::Color::new(0, 128, 0, 0.5);
    for property in ["background", "background-color"] {
        let mut s = ComputedStyle::default();
        e.lctx.apply_style_property(&mut s, property, "red");
        e.lctx.apply_style_property(&mut s, property, "color-mix(in oklab, green 50%, transparent)");
        assert_eq!(s.background_color, half_green, "{property}");
    }
    let mut s = ComputedStyle::default();
    e.lctx.apply_style_property(&mut s, "border", "1px solid color-mix(in srgb, red, blue)");
    assert_eq!(s.border_top_color, rustkit_css::Color::new(128, 0, 128, 1.0));
}

#[test]
fn a_background_shorthand_with_an_unresolved_colour_keeps_its_image() {
    let e = engine();
    for value in [
        "url(a.png) no-repeat rgb(0 0 0 / .5)",
        "url(a.png) no-repeat currentcolor",
        "url(a.png) rgb(229 231 235 / 1)",
        "url(a.png) oklch(0.7 0.1 200)",
        "url(a.png) color-mix(in lab, red 50%, blue)",
        "url(a.png) light-dark(#fff, #000)",
    ] {
        let mut s = ComputedStyle::default();
        e.lctx.apply_style_property(&mut s, "background", "red");
        e.lctx.apply_style_property(&mut s, "background", value);
        assert_eq!(s.background_layers.len(), 1, "{value}: the image applies");
        match &s.background_layers[0].image {
            rustkit_css::BackgroundImage::Url(u) => assert_eq!(u, "a.png", "{value}"),
            other => panic!("{value}: {other:?}"),
        }
    }
}

// animation (#50)
#[test]
fn an_unknown_timing_function_falls_back_to_the_css_initial() {
    assert_eq!(
        parse_timing_function("not-a-function"),
        rustkit_css::TimingFunction::Ease
    );
}

// position (#62)
#[test]
fn an_unknown_keyword_falls_back_to_static_rather_than_keeping_the_old_value() {
    let e = engine();
    let mut s = ComputedStyle::default();
    e.lctx.apply_style_property(&mut s, "position", "absolute");
    e.lctx.apply_style_property(&mut s, "position", "notakeyword");
    assert_eq!(
        s.position,
        rustkit_css::Position::Static,
        "an invalid keyword must reset to the CSS initial, not silently \
         leave the element absolutely positioned"
    );
}

#[test]
fn a_percentage_offset_is_refused_rather_than_approximated() {
    let e = engine();
    let html = "<html><body><div style=\"position: absolute; top: 50%\">x</div></body></html>";
    let d = Document::parse_html(html).expect("parse");
    let layout = e.build_layout_from_document(&d, &[]);
    let positioned = find(&layout, &|b| b.position == rustkit_layout::Position::Absolute)
        .expect("element should still be absolutely positioned");
    assert_eq!(
        positioned.offsets.top, None,
        "a percentage offset must resolve to None, not an invented pixel value"
    );
}

// overflow / text-decoration (#64)
#[test]
fn the_overflow_shorthand_sets_both_axes() {
    let e = engine();
    let mut s = ComputedStyle::default();
    e.lctx.apply_style_property(&mut s, "overflow", "hidden");
    assert_eq!(s.overflow_x, rustkit_css::Overflow::Hidden);
    assert_eq!(s.overflow_y, rustkit_css::Overflow::Hidden);
}

#[test]
fn the_axis_longhands_are_independent() {
    let e = engine();
    let mut s = ComputedStyle::default();
    e.lctx.apply_style_property(&mut s, "overflow-x", "scroll");
    e.lctx.apply_style_property(&mut s, "overflow-y", "hidden");
    assert_eq!(s.overflow_x, rustkit_css::Overflow::Scroll);
    assert_eq!(
        s.overflow_y,
        rustkit_css::Overflow::Hidden,
        "setting one axis must not clobber the other"
    );
}

#[test]
fn a_shorthand_carrying_a_colour_still_sets_the_line() {
    let e = engine();
    let mut s = ComputedStyle::default();
    e.lctx.apply_style_property(&mut s, "text-decoration", "underline red");
    assert!(
        s.text_decoration_line.underline,
        "a shorthand naming a colour as well as a line must still set the line"
    );
}

#[test]
fn a_value_naming_no_line_keyword_leaves_the_line_alone() {
    let e = engine();
    let mut s = ComputedStyle::default();
    e.lctx.apply_style_property(&mut s, "text-decoration", "underline");
    e.lctx.apply_style_property(&mut s, "text-decoration", "red");
    assert!(
        s.text_decoration_line.underline,
        "a colour-only value must not clear an already-set line"
    );
}

// flex item properties (#66)
#[test]
fn the_single_number_shorthand_zeroes_the_basis() {
    let e = engine();
    let mut s = ComputedStyle::default();
    e.lctx.apply_style_property(&mut s, "flex", "1");
    assert_eq!(s.flex_grow, 1.0);
    assert_eq!(s.flex_shrink, 1.0);
    assert_eq!(
        s.flex_basis,
        rustkit_css::FlexBasis::Percent(0.0),
        "flex: 1 must zero the basis or the container is not divided; the zero is 0%"
    );
    let mut s = ComputedStyle::default();
    e.lctx.apply_style_property(&mut s, "flex", "1 1");
    assert_eq!(s.flex_basis, rustkit_css::FlexBasis::Percent(0.0));
}

#[test]
fn a_unitless_zero_basis_is_a_length_not_auto() {
    // `flex: 1 1 0` (scratch/basis/b-zero.html): Chrome splits two such
    // items evenly; as Auto they sized to content and split unevenly.
    let e = engine();
    let mut s = ComputedStyle::default();
    e.lctx.apply_style_property(&mut s, "flex", "1 1 0");
    assert_eq!(s.flex_basis, rustkit_css::FlexBasis::Length(0.0));

    let mut s = ComputedStyle::default();
    e.lctx.apply_style_property(&mut s, "flex-basis", "0");
    assert_eq!(s.flex_basis, rustkit_css::FlexBasis::Length(0.0));

    let mut s = ComputedStyle::default();
    e.lctx.apply_style_property(&mut s, "flex", "0 0 2.5rem");
    assert_eq!(s.flex_basis, rustkit_css::FlexBasis::Length(40.0));
    e.lctx.apply_style_property(&mut s, "flex-basis", "1rem");
    assert_eq!(s.flex_basis, rustkit_css::FlexBasis::Length(16.0));

    // An explicit auto still resets; garbage leaves the basis alone.
    e.lctx.apply_style_property(&mut s, "flex-basis", "bogus");
    assert_eq!(s.flex_basis, rustkit_css::FlexBasis::Length(16.0));
    e.lctx.apply_style_property(&mut s, "flex-basis", "auto");
    assert_eq!(s.flex_basis, rustkit_css::FlexBasis::Auto);
}

#[test]
fn a_two_value_shorthand_distinguishes_shrink_from_basis() {
    let e = engine();
    let mut s = ComputedStyle::default();
    e.lctx.apply_style_property(&mut s, "flex", "1 200px");
    assert_eq!(s.flex_grow, 1.0);
    assert_eq!(
        s.flex_basis,
        rustkit_css::FlexBasis::Length(200.0),
        "a length in position 2 is the BASIS"
    );
    let mut s2 = ComputedStyle::default();
    e.lctx.apply_style_property(&mut s2, "flex", "2 3");
    assert_eq!(s2.flex_grow, 2.0);
    assert_eq!(s2.flex_shrink, 3.0, "a bare number in position 2 is the SHRINK");
}

// Neither property was parsed: every grid item stretched across its cell.
#[test]
fn justify_items_and_justify_self_are_parsed() {
    use rustkit_css::{JustifyItems, JustifySelf};
    let e = engine();
    for (value, expected) in [
        ("center", JustifyItems::Center),
        ("safe center", JustifyItems::Center),
        ("start", JustifyItems::Start),
        ("end", JustifyItems::End),
        ("normal", JustifyItems::Stretch),
        ("legacy", JustifyItems::Stretch),
    ] {
        let mut s = ComputedStyle::default();
        e.lctx.apply_style_property(&mut s, "justify-items", value);
        assert_eq!(s.justify_items, expected, "justify-items: {value}");
    }
    for (value, expected) in [
        ("center", JustifySelf::Center),
        ("unsafe end", JustifySelf::End),
        ("stretch", JustifySelf::Stretch),
        ("auto", JustifySelf::Auto),
        ("normal", JustifySelf::Auto),
    ] {
        let mut s = ComputedStyle::default();
        e.lctx.apply_style_property(&mut s, "justify-self", value);
        assert_eq!(s.justify_self, expected, "justify-self: {value}");
    }
}
