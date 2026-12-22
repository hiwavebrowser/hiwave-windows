use super::*;
use rustkit_css::{GridLine, TrackSize};
use rustkit_layout::{Dimensions, Rect};

/// Both layout entry points, as in `float_clear_tests`.
fn laid_out(html: &str) -> Vec<LayoutBox> {
    let e = Engine::new(EngineConfig::default()).expect("engine");
    let d = Document::parse_html(html).expect("parse");
    let cb = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 0.0),
        ..Default::default()
    };
    let mut plain = e.build_layout_from_document(&d, &[]);
    plain.layout(&cb);
    let mut engine_path = e.build_layout_from_document(&d, &[]);
    engine_path.layout_with_collapse(
        &cb,
        &mut rustkit_layout::MarginCollapseContext::new(),
        &mut rustkit_layout::FloatContext::new(),
    );
    vec![plain, engine_path]
}

fn by_id<'a>(b: &'a LayoutBox, id: &str) -> Option<&'a LayoutBox> {
    if b.identity.as_ref().is_some_and(|i| i.selector == format!("#{id}")) {
        return Some(b);
    }
    b.children.iter().find_map(|c| by_id(c, id))
}

fn rect(root: &LayoutBox, id: &str) -> (f32, f32, f32, f32) {
    let b = by_id(root, id).unwrap_or_else(|| panic!("no box #{id}"));
    let r = b.dimensions.border_box();
    (r.x, r.y, r.width, r.height)
}

#[test]
fn a_three_by_three_areas_layout_places_each_item_in_its_area() {
    // Items in reverse order, so auto-placement would put them elsewhere.
    for root in laid_out(concat!(
        r#"<body style="margin:0"><div style="display:grid;width:600px;"#,
        r#"grid-template-columns:100px 1fr 100px;grid-template-rows:20px 50px 30px;"#,
        r#"grid-template-areas:'head head head' 'nav main main' 'foot foot foot'">"#,
        r#"<div id="f" style="grid-area:foot;font-size:8px">f</div>"#,
        r#"<div id="m" style="grid-area:main;font-size:8px">m</div>"#,
        r#"<div id="n" style="grid-area:nav;font-size:8px">n</div>"#,
        r#"<div id="h" style="grid-area:head;font-size:8px">h</div>"#,
        r#"</div></body>"#,
    )) {
        assert_eq!(rect(&root, "h"), (0.0, 0.0, 600.0, 20.0), "head spans the top row");
        assert_eq!(rect(&root, "n"), (0.0, 20.0, 100.0, 50.0), "nav is column 1, row 2");
        assert_eq!(rect(&root, "m"), (100.0, 20.0, 500.0, 50.0), "main spans columns 2-3");
        assert_eq!(rect(&root, "f"), (0.0, 70.0, 600.0, 30.0), "foot spans the bottom row");
    }
}

#[test]
fn the_grid_template_shorthand_with_areas_places_items() {
    // wikipedia's .mw-page-container-inner at 1120px+, in miniature.
    for root in laid_out(concat!(
        r#"<body style="margin:0"><div style="display:grid;width:700px;column-gap:24px;"#,
        r#"grid-template:min-content 1fr min-content / 12.25rem minmax(0,1fr);"#,
        r#"grid-template-areas:'siteNotice siteNotice' 'columnStart pageContent' 'footer footer'">"#,
        r#"<div id="n" style="grid-area:siteNotice;height:10px"></div>"#,
        r#"<div id="s" style="grid-area:columnStart;height:40px"></div>"#,
        r#"<div id="c" style="grid-area:pageContent;height:40px"></div>"#,
        r#"<div id="f" style="grid-area:footer;height:10px"></div>"#,
        r#"</div></body>"#,
    )) {
        assert_eq!(rect(&root, "s"), (0.0, 10.0, 196.0, 40.0), "the 12.25rem column");
        assert_eq!(rect(&root, "c"), (220.0, 10.0, 480.0, 40.0), "minmax(0,1fr) after a 24px gap");
        assert_eq!(rect(&root, "f").1, 50.0, "footer is the third row");
    }
}

#[test]
fn an_item_spanning_the_fr_row_grows_only_that_row() {
    // wikipedia's .mw-body: the column-end sidebar spans two min-content
    // rows and the 1fr row. Its height goes to the 1fr row; the
    // min-content rows stay at their own content.
    for root in laid_out(concat!(
        r#"<body style="margin:0"><div style="display:grid;width:300px;"#,
        r#"grid-template:min-content min-content 1fr / 200px 100px;"#,
        r#"grid-template-areas:'t .' 'b side' 'c side'">"#,
        r#"<div id="t" style="grid-area:t;height:10px"></div>"#,
        r#"<div id="b" style="grid-area:b;height:10px"></div>"#,
        r#"<div id="c" style="grid-area:c;height:10px"></div>"#,
        r#"<div id="side" style="grid-area:side;height:500px"></div>"#,
        r#"</div></body>"#,
    )) {
        assert_eq!(rect(&root, "b").1, 10.0, "row 2 starts after row 1's 10px");
        assert_eq!(rect(&root, "c").1, 20.0, "row 2 keeps its own 10px");
        assert_eq!(rect(&root, "side"), (200.0, 10.0, 100.0, 500.0));
    }
}

#[test]
fn a_min_content_row_is_its_items_real_height_not_the_estimate() {
    // wikipedia's titlebar: one line holding many text nodes. The
    // pre-layout estimate charges a line per text node (20 x 10px); the
    // row is the laid-out 10px, and the spanning sidebar still fits.
    let spans = "<span>ab</span>".repeat(20);
    let html = format!(
        concat!(
            r#"<body style="margin:0"><div style="display:grid;width:600px;"#,
            r#"font-size:8px;line-height:10px;"#,
            r#"grid-template:min-content min-content 1fr / 500px 100px;"#,
            r#"grid-template-areas:'t side' 'b side' 'c side'">"#,
            r#"<div id="t" style="grid-area:t;display:flex">{}</div>"#,
            r#"<div id="b" style="grid-area:b;height:10px"></div>"#,
            r#"<div id="c" style="grid-area:c;height:10px"></div>"#,
            r#"<div id="side" style="grid-area:side;height:300px"></div>"#,
            r#"</div></body>"#,
        ),
        spans
    );
    for root in laid_out(&html) {
        assert_eq!(rect(&root, "t").3, 10.0, "the title row is one 10px line");
        assert_eq!(rect(&root, "b").1, 10.0, "row 2 follows the real row 1");
        assert_eq!(rect(&root, "c").1, 20.0);
        assert_eq!(rect(&root, "side"), (500.0, 0.0, 100.0, 300.0));
    }
}

#[test]
fn an_unknown_area_name_is_the_first_implicit_line() {
    for root in laid_out(concat!(
        r#"<body style="margin:0"><div style="display:grid;width:200px;"#,
        r#"grid-template-columns:100px 100px;grid-template-areas:'a b'">"#,
        r#"<div id="x" style="grid-area:nope;height:10px"></div>"#,
        r#"<div id="y" style="grid-area:a;height:10px"></div>"#,
        r#"</div></body>"#,
    )) {
        // `y` claims area a (column 1). `nope` names no area, so its
        // lines are the first implicit ones after the explicit grid:
        // a third column and a second row. Until 2026-10-12 this test
        // asked for auto-placement into column 2, which no browser does
        // (pinned Chromium: `unknown-area-name-beside-declared-areas-
        // in-a-block` in grid_in_flex_cases.json).
        assert_eq!(rect(&root, "y").0, 0.0);
        assert_eq!((rect(&root, "x").0, rect(&root, "x").1), (200.0, 10.0));
    }
}

#[test]
fn a_non_rectangular_areas_value_is_ignored() {
    let e = Engine::new(EngineConfig::default()).expect("engine");
    let mut s = ComputedStyle::new();
    e.lctx.apply_style_property(&mut s, "grid-template-areas", "'a a' 'b c'");
    assert!(s.grid_template_areas.is_some());
    // L-shaped `a`: invalid, so the earlier value stands.
    e.lctx.apply_style_property(&mut s, "grid-template-areas", "'a a' 'a b'");
    assert!(s.grid_template_areas.as_ref().unwrap().get_area("c").is_some());
    // Disjoint `a` and ragged rows are invalid too.
    assert!(rustkit_css::GridTemplateAreas::parse("'a b a'").is_none());
    assert!(rustkit_css::GridTemplateAreas::parse("'a b' 'c'").is_none());
    e.lctx.apply_style_property(&mut s, "grid-template-areas", "none");
    assert!(s.grid_template_areas.is_none());
}

#[test]
fn grid_area_and_line_names_parse() {
    let e = Engine::new(EngineConfig::default()).expect("engine");
    let mut s = ComputedStyle::new();
    e.lctx.apply_style_property(&mut s, "grid-area", "main");
    let main = GridLine::Name("main".into());
    assert_eq!(
        (&s.grid_row_start, &s.grid_column_start, &s.grid_row_end, &s.grid_column_end),
        (&main, &main, &main, &main)
    );
    e.lctx.apply_style_property(&mut s, "grid-area", "1 / 2 / 3");
    assert_eq!(s.grid_row_start, GridLine::Number(1));
    assert_eq!(s.grid_column_start, GridLine::Number(2));
    assert_eq!(s.grid_row_end, GridLine::Number(3));
    assert_eq!(s.grid_column_end, GridLine::Auto);
    e.lctx.apply_style_property(&mut s, "grid-column", "nav");
    assert_eq!(s.grid_column_end, GridLine::Name("nav".into()));
    e.lctx.apply_style_property(&mut s, "grid-row", "span hdr / 2");
    assert_eq!(s.grid_row_start, GridLine::SpanName("hdr".into()));
}

#[test]
fn grid_template_shorthand_forms() {
    let e = Engine::new(EngineConfig::default()).expect("engine");
    let mut s = ComputedStyle::new();
    e.lctx.apply_style_property(&mut s, "grid-template", "auto / 15.5rem minmax(0,1fr)");
    assert_eq!(s.grid_template_rows.tracks.len(), 1);
    assert_eq!(s.grid_template_columns.tracks[0].size, TrackSize::Px(248.0));
    assert_eq!(
        s.grid_template_columns.tracks[1].size,
        TrackSize::MinMax(Box::new(TrackSize::Px(0.0)), Box::new(TrackSize::Fr(1.0)))
    );
    assert!(s.grid_template_areas.is_none());

    e.lctx.apply_style_property(&mut s, "grid-template", "[top] 'a a' 40px [mid] 'b c' / 1fr 2fr");
    let areas = s.grid_template_areas.as_ref().expect("areas from the strings");
    assert_eq!(areas.get_area("c").unwrap().column_start, 2);
    let rows = &s.grid_template_rows.tracks;
    assert_eq!(rows[0].size, TrackSize::Px(40.0));
    assert_eq!(rows[0].line_names, vec!["top".to_string()]);
    assert_eq!(rows[1].size, TrackSize::Auto, "a string with no size is an auto row");
    assert_eq!(rows[1].line_names, vec!["mid".to_string()]);

    e.lctx.apply_style_property(&mut s, "grid-template", "none");
    assert!(s.grid_template_areas.is_none());
    assert!(s.grid_template_rows.tracks.is_empty());
}
