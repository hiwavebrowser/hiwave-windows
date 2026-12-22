//! YT-POSTER-TILED: `background-size`, `-repeat`, `-position` and `-origin`
//! apply to the layers that `background-image` makes, wherever the image
//! declaration falls in the cascade (css-backgrounds-3 §3.1: the image
//! list sets the layer count, and every other longhand's list is matched to
//! it). A longhand applied only to the layers that existed when it was
//! read, so a class rule's `cover` / `no-repeat` / `50%` was lost when the
//! image came later from the `style` attribute. That is a video player
//! poster set by script, which painted tiled from the corner.
//!
//! Expected values are Chromium's answers on the same pages, written into
//! `tools/parity_oracle/background_longhand_order_cases.json` by
//! `declaration_list_log.mjs --write`; none is typed by hand. Two cases that
//! Chromium computes alike must give the same layers here, and two it
//! computes differently must not. Portable: no view.

use super::*;

const CASES: &str = include_str!("../../../../tools/parity_oracle/background_longhand_order_cases.json");

/// The layers the declarations make, applied in cascade order.
fn layers(engine: &Engine, decls: &[serde_json::Value]) -> String {
    let mut style = ComputedStyle::new();
    for d in decls {
        let (property, value) = d.as_str().and_then(|d| d.split_once(':')).expect("decl");
        engine.lctx.apply_style_property(&mut style, property, value);
    }
    style
        .background_layers
        .iter()
        .map(|l| format!("{:?} {:?} {:?} {:?} {:?}", l.image, l.size, l.repeat, l.position, l.origin))
        .collect::<Vec<_>>()
        .join(" / ")
}

#[test]
fn the_longhands_reach_the_layers_wherever_the_image_comes_in_the_cascade() {
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let doc: serde_json::Value = serde_json::from_str(CASES).expect("cases");
    let cases: Vec<(String, String, String)> = doc["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .map(|c| {
            let chrome = c["chrome"].as_str().expect("chrome").to_string();
            assert!(!chrome.is_empty(), "no Chromium answer for {}", c["name"]);
            let ours = layers(&engine, c["decls"].as_array().expect("decls"));
            (c["name"].as_str().expect("name").to_string(), chrome, ours)
        })
        .collect();
    let mut wrong = Vec::new();
    for (i, (a, chrome_a, ours_a)) in cases.iter().enumerate() {
        for (b, chrome_b, ours_b) in &cases[i + 1..] {
            if (chrome_a == chrome_b) != (ours_a == ours_b) {
                wrong.push(format!(
                    "{a} vs {b}: Chromium {} ({chrome_a} / {chrome_b}), ours {}:\n  {ours_a}\n  {ours_b}",
                    if chrome_a == chrome_b { "alike" } else { "different" },
                    if ours_a == ours_b { "alike" } else { "different" },
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}
