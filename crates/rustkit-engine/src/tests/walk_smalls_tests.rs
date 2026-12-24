use super::*;

#[test]
fn lower_tag_is_to_lowercase_and_borrows_when_it_can() {
    for tag in ["div", "h1", "my-element", "DIV", "Svg", "foreignObject", "É", "é", "İ", ""] {
        assert_eq!(&*lower_tag(tag), tag.to_lowercase().as_str(), "{tag:?}");
    }
    assert!(matches!(lower_tag("my-element"), Cow::Borrowed(_)));
    assert!(matches!(lower_tag("DIV"), Cow::Owned(_)));
    // Lowercase already, but not ASCII: left to `to_lowercase`.
    assert!(matches!(lower_tag("é"), Cow::Owned(_)));
}

#[test]
fn selector_paths_and_segments_are_spelled_as_before() {
    assert_eq!(
        Engine::child_selector_path("body > div.a b", Some("p:nth-of-type(12)")),
        format!("{} > {}", "body > div.a b", "p:nth-of-type(12)"),
    );
    assert_eq!(Engine::child_selector_path("", Some("p")), "");
    assert_eq!(Engine::child_selector_path("body", None), "");
    let attributes = rustkit_dom::AttrMap::new();
    assert_eq!(Engine::selector_segment("li", &attributes, 12, 30, false), "li:nth-of-type(12)");
    assert_eq!(Engine::selector_segment("li", &attributes, 1, 1, false), "li");
}
