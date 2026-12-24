use super::*;
use rustkit_css::{Length, TransformOp};

fn styled(decls: &[(&str, &str)]) -> ComputedStyle {
    let e = Engine::new(EngineConfig::default()).expect("engine");
    let mut style = ComputedStyle::default();
    for (p, v) in decls {
        e.lctx.apply_style_property(&mut style, p, v);
    }
    style
}

fn by_id<'a>(b: &'a LayoutBox, id: &str) -> Option<&'a LayoutBox> {
    if b.identity.as_ref().is_some_and(|i| i.selector == format!("#{id}")) {
        return Some(b);
    }
    b.children.iter().find_map(|c| by_id(c, id))
}

/// `#t`'s page-space transform after a full style + layout pass.
fn transform_of_t(html: &str) -> Option<[f32; 6]> {
    let e = Engine::new(EngineConfig::default()).expect("engine");
    let d = Document::parse_html(html).expect("parse");
    let mut root = e.build_layout_from_document(&d, &[]);
    root.set_viewport(1280.0, 800.0);
    root.layout(&rustkit_layout::Dimensions {
        content: rustkit_layout::Rect::new(0.0, 0.0, 1280.0, 0.0),
        ..Default::default()
    });
    own_transform_affine(by_id(&root, "t").expect("#t"))
}

#[test]
fn translate_rotate_and_scale_parse_as_their_own_properties() {
    let s = styled(&[("translate", "10px 20%"), ("rotate", "90deg"), ("scale", "50%")]);
    assert_eq!(
        s.translate,
        Some(TransformOp::Translate(Length::Px(10.0), Length::Percent(20.0)))
    );
    assert_eq!(s.rotate, Some(TransformOp::Rotate(90.0)));
    assert_eq!(s.scale, Some(TransformOp::Scale(0.5, 0.5)));
    assert_eq!(
        styled(&[("translate", "5px")]).translate,
        Some(TransformOp::Translate(Length::Px(5.0), Length::Zero))
    );
    assert_eq!(styled(&[("scale", "2 3")]).scale, Some(TransformOp::Scale(2.0, 3.0)));
    assert_eq!(styled(&[("rotate", "z 45deg")]).rotate, Some(TransformOp::Rotate(45.0)));
}

#[test]
fn none_resets_invalid_values_drop_and_a_depth_flattens() {
    let s = styled(&[("translate", "4px"), ("translate", "none")]);
    assert_eq!(s.translate, None);
    // Invalid and 3D values leave the previous value alone.
    let s = styled(&[("scale", "2"), ("scale", "bogus"), ("scale", "2 2 3")]);
    assert_eq!(s.scale, Some(TransformOp::Scale(2.0, 2.0)));
    let s = styled(&[("rotate", "10deg"), ("rotate", "x 45deg"), ("translate", "1px 2px 3px")]);
    assert_eq!(s.rotate, Some(TransformOp::Rotate(10.0)));
    // A depth flattens, as in Chromium 143 (`translate_flattens_a_depth`).
    assert_eq!(s.translate, Some(TransformOp::Translate(Length::Px(1.0), Length::Px(2.0))));
}

#[test]
fn they_compose_translate_rotate_scale_then_transform() {
    let s = styled(&[
        ("transform", "translateX(1px)"),
        ("scale", "2"),
        ("rotate", "90deg"),
        ("translate", "10px 0"),
    ]);
    assert_eq!(
        s.effective_transform().ops,
        vec![
            // An authored `0` is `0px` (CH2.B14).
            TransformOp::Translate(Length::Px(10.0), Length::Px(0.0)),
            TransformOp::Rotate(90.0),
            TransformOp::Scale(2.0, 2.0),
            TransformOp::TranslateX(Length::Px(1.0)),
        ]
    );
    // No individual property: `transform` alone, unchanged.
    let s = styled(&[("transform", "scale(3)")]);
    assert_eq!(s.effective_transform().ops, vec![TransformOp::Scale(3.0, 3.0)]);
}

#[test]
fn adjacent_var_substitutions_stay_separate_tokens() {
    let e = Engine::new(EngineConfig::default()).expect("engine");
    let vars: HashMap<String, String> = [("--x", "0"), ("--y", "-200%"), ("--n", "5")]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let r = |v: &str| e.lctx.resolve_css_variables(v, &vars);
    assert_eq!(r("var(--x)var(--y)"), "0 -200%");
    // No space where the neighbours could not fuse anyway.
    assert_eq!(r("calc(var(--n)*2px)"), "calc(5*2px)");
    assert_eq!(r("rgb(var(--n),var(--n),var(--n))"), "rgb(5,5,5)");
    assert_eq!(r("var(--x) var(--y)"), "0 -200%");
}

#[test]
fn tailwind_v4_translate_utilities_move_the_box() {
    // Tailwind v4's exact shape: the defaults from its `@supports`
    // fallback layer, the utility writing `translate` through two vars
    // with no space between them.
    let m = transform_of_t(concat!(
        "<html><head><style>",
        "*,:before,:after{--tw-translate-x:0;--tw-translate-y:0}",
        r".up{--tw-translate-y:-200%;translate:var(--tw-translate-x)var(--tw-translate-y)}",
        r#"</style></head><body style="margin:0"><div id="t" class="up" style="height:20px"></div>"#,
        "</body></html>",
    ))
    .expect("a transform");
    assert_eq!((m[4], m[5]), (0.0, -40.0));
}

#[test]
fn a_translated_box_is_moved_by_its_own_height_percentage() {
    // shopify's skip link: `translate: 0 -200%` on a 20px-tall box puts
    // it 40px up, off the top of the page.
    let m = transform_of_t(concat!(
        r#"<body style="margin:0"><div id="t" style="width:50px;height:20px;"#,
        r#"translate:0 -200%"></div></body>"#,
    ))
    .expect("a transform");
    assert_eq!((m[4], m[5]), (0.0, -40.0));
}
