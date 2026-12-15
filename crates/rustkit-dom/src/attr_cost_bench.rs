//! DOM1 cost check, not a correctness test: how long the parser takes to
//! build a document and how long attribute lookups take, for the attribute
//! store. Run by hand, in release, before and after a change to the store:
//!
//! `cargo test -p rustkit-dom --release --lib attr_cost -- --ignored --nocapture`
//!
//! Two pages: the browser's own chrome page (the largest HTML file in the
//! repository), and a generated one of 20,000 elements with six attributes
//! each, which is the shape a list-heavy page has.

use crate::{Document, NodeType};

fn median_ms(mut runs: Vec<f64>) -> f64 {
    runs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    runs[runs.len() / 2]
}

fn measure(label: &str, html: &str) {
    let mut parse = Vec::new();
    let mut doc = None;
    for _ in 0..15 {
        let started = std::time::Instant::now();
        doc = Some(Document::parse_html(html).expect("parse"));
        parse.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    let doc = doc.unwrap();
    let mut lookup = Vec::new();
    let (mut elements, mut attributes, mut found) = (0usize, 0usize, 0usize);
    for run in 0..15 {
        let started = std::time::Instant::now();
        doc.traverse(|node| {
            if let NodeType::Element { attributes: attrs, .. } = &node.node_type {
                if run == 0 {
                    elements += 1;
                    attributes += attrs.len();
                }
                // What the cascade and the bindings ask for: hits and misses.
                for name in ["class", "id", "style", "href", "data-row", "aria-hidden", "title", "hidden"] {
                    if node.get_attribute(name).is_some() {
                        found += 1;
                    }
                }
            }
        });
        lookup.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    println!(
        "{label}: {elements} elements, {attributes} attributes; parse {:.2} ms; 8 lookups per element {:.3} ms ({found} hits over 15 runs)",
        median_ms(parse),
        median_ms(lookup)
    );
}

#[test]
#[ignore = "a timing, run by hand in release"]
fn attr_cost() {
    measure("chrome.html", include_str!("../../hiwave-app/src/ui/chrome.html"));
    let mut page = String::from("<!doctype html><html><body><ul>");
    for i in 0..20_000 {
        page.push_str(&format!(
            "<li id=\"row{i}\" class=\"row item-{}\" data-row=\"{i}\" title=\"Row {i}\" style=\"color: red\" aria-hidden=\"false\">r</li>",
            i % 7
        ));
    }
    page.push_str("</ul></body></html>");
    measure("generated 20k x 6", &page);
}

/// A script data write (`setAttribute`, `className`, `style`, text) swaps the node's data through
/// `Document::replace_node_data`, which keeps the id table right. Microseconds per write, for an
/// element with an id and one without, in documents with 100 to 10,000 ids (#1488). Run by hand:
///
/// `cargo test -p rustkit-dom --release --lib data_write_cost -- --ignored --nocapture`
#[test]
#[ignore = "a timing, run by hand in release"]
fn data_write_cost() {
    fn element(pairs: &[(&str, &str)]) -> NodeType {
        NodeType::Element {
            tag_name: "div".to_string(),
            namespace: String::from("http://www.w3.org/1999/xhtml"),
            attributes: pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        }
    }
    const WRITES: usize = 20_000;
    for ids in [100usize, 1_000, 10_000] {
        let mut page = String::from("<!doctype html><html><body><div id=t></div><div class=n></div>");
        for i in 0..ids {
            page.push_str(&format!("<p id=\"p{i}\">x</p>"));
        }
        page.push_str("</body></html>");
        let doc = Document::parse_html(&page).expect("parse");
        let with_id = doc.get_element_by_id("t").expect("t").id;
        let mut without_id = None;
        doc.traverse(|node| {
            if node.get_attribute("class") == Some("n") {
                without_id = Some(node.id);
            }
        });
        let without_id = without_id.expect("n");
        let mut per = |node, id: Option<&str>| {
            let mut runs = Vec::new();
            for _ in 0..5 {
                let started = std::time::Instant::now();
                for k in 0..WRITES {
                    let class = if k % 2 == 0 { "a" } else { "b" };
                    let pairs: Vec<(&str, &str)> = match id {
                        Some(id) => vec![("id", id), ("class", class)],
                        None => vec![("class", class)],
                    };
                    doc.replace_node_data(node, element(&pairs)).expect("write");
                }
                runs.push(started.elapsed().as_secs_f64() * 1e6 / WRITES as f64);
            }
            median_ms(runs)
        };
        let (a, b) = (per(with_id, Some("t")), per(without_id, None));
        assert_eq!(doc.get_element_by_id("t").map(|n| n.id), Some(with_id));
        println!("{ids} ids: write to an element with an id {a:.3} us, without {b:.3} us");
    }
}
