//! Whitespace between elements in `<head>` (HTML §13.2.6.4.4 "in head": a
//! whitespace character is inserted where it stands) is a text node of the
//! head. It used to wait in the tree builder's buffer and be flushed into the
//! NEXT element: a `<script>`/`<style>`/`<title>` got it as the first
//! character of its text, and before a `<link>`/`<meta>` it landed after the
//! void element.
//!
//! Found on instagram.com (IN-SITE-NAV-SWEEP): its data payloads are
//! `<script type="application/json" data-content-len="551" data-sjs>`
//! after a newline, and the page skips a payload whose `textContent.length`
//! is not its `data-content-len`. Two were one longer ("\n{...}"), the gk
//! table never loaded and the page stayed on its splash screen. Chrome 148
//! (148.0.7778.216, the pinned oracle) gives the trees asserted below.

use rustkit_dom::Document;

/// The head's child nodes, as `#text:<data>` or the tag name.
fn head_children(html: &str) -> Vec<String> {
    let doc = Document::parse_html(html).expect("parses");
    let head = doc.head().expect("a head");
    head.children()
        .iter()
        .map(|n| match n.tag_name() {
            Some(tag) => tag.to_ascii_lowercase(),
            None => format!("#text:{:?}", n.text_content()),
        })
        .collect()
}

fn text_of(html: &str, id: &str) -> String {
    let doc = Document::parse_html(html).expect("parses");
    doc.get_element_by_id(id).expect("the element").text_content()
}

#[test]
fn a_newline_before_a_script_in_head_is_not_part_of_the_script() {
    let html = "<html><head><script>1</script>\n<script type=\"application/json\" id=j>{}</script></head><body></body></html>";
    assert_eq!(text_of(html, "j"), "{}");
    assert_eq!(head_children(html), ["script", "#text:\"\\n\"", "script"]);
}

#[test]
fn whitespace_after_a_title_stays_out_of_the_next_style_and_title() {
    let html = "<html><head><title>x</title>\n\n<style id=s>a{}</style> <title id=t>y</title></head></html>";
    assert_eq!(text_of(html, "s"), "a{}");
    assert_eq!(text_of(html, "t"), "y");
    assert_eq!(head_children(html), ["title", "#text:\"\\n\\n\"", "style", "#text:\" \"", "title"]);
}

#[test]
fn whitespace_before_a_void_element_in_head_stays_before_it() {
    let html = "<html><head>\n<meta charset=utf-8>\n  <link rel=icon href=a.png><script>1</script></head></html>";
    assert_eq!(head_children(html), ["#text:\"\\n\"", "meta", "#text:\"\\n  \"", "link", "script"]);
}
