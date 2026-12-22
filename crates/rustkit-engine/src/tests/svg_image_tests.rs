use super::*;

// ---- 2026-08-05 live-session fix: SVG in <img> ----
//
// rustkit-svg existed unwired (orphan-module class): every SVG <img>
// failed ImageManager's raster decode with "Unknown image format".
// Pins the layout half of the wire: a cached SVG document supplies the
// natural size the raster cache cannot. macOS-gated per the GPU-device
// rationale on the other Engine-constructing tests.

#[test]
#[cfg(target_os = "macos")]
fn cached_svg_supplies_natural_size_to_img_layout() {
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let svg = rustkit_svg::SvgDocument::parse(r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"></svg>"#)
        .expect("parse svg");
    engine
        .lctx
        .svg_cache
        .borrow_mut()
        .insert("https://example.com/logo.svg".to_string(), svg);

    let mut attrs = rustkit_dom::AttrMap::new();
    attrs.insert("src".to_string(), "https://example.com/logo.svg".to_string());
    let img = Node::new(
        rustkit_dom::NodeId::new(1),
        NodeType::Element {
            tag_name: "img".into(),
            namespace: String::new(),
            attributes: attrs,
        },
    );

    let layout = engine.lctx.build_layout_from_parent_style_and_path(
        &img,
        &[],
        &HashMap::new(),
        &[],
        None,
        &[],
        SiblingContext::SOLE,
        "img",
        &Cell::new(0),
        false,
    );
    match layout.box_type {
        BoxType::Image {
            natural_width,
            natural_height,
            ..
        } => {
            assert_eq!((natural_width, natural_height), (40.0, 20.0),
                "SVG natural size must come from the parsed document, not the 150x150 placeholder");
        }
        ref other => panic!("img should build an Image box, got {other:?}"),
    }
}
