//! PERPLEXITY-CENTERING: two column-flex layout bugs reduced from
//! perplexity.ai by a measurement seat.
//!
//! Expected values: Chrome for Testing 148.0.7778.216 on these exact pages
//! at 1280x800, `getBoundingClientRect()` read as `top+height`.

#![cfg(all(target_os = "macos", feature = "headless"))]

use super::*;

const READ: &str = "(function(){var out=[];['col','grow','fixed','mid','hero'].forEach(function(id){var e=document.getElementById(id);if(!e)return;var b=e.getBoundingClientRect();out.push(id+'='+Math.round(b.top)+'+'+Math.round(b.height));});return out.join(' ');})()";

fn read(html: &str) -> String {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 1280, 800))
        .expect("view");
    engine.load_html(id, html).expect("load");
    let v = engine.execute_script(id, READ).expect("script");
    v.strip_prefix("String(\"")
        .and_then(|v| v.strip_suffix("\")"))
        .unwrap_or(&v)
        .to_string()
}

/// FLEX-GROW-MIN-HEIGHT-CLAMP: a column flex container with `height:auto`
/// and `min-height:100%` of a definite parent distributes the free space of
/// its min-clamped main size (css-flexbox-1 §9.2 step 4 / §9.7), not of its
/// content size.
#[test]
fn column_flex_grows_into_min_height() {
    let html = "<style>html,body{margin:0;height:100%} #parent{height:800px}\
        #col{display:flex;flex-direction:column;height:auto;min-height:100%}\
        #grow{flex-grow:1} #fixed{height:50px}</style>\
        <div id=\"parent\"><div id=\"col\"><div id=\"grow\">grow</div><div id=\"fixed\">fixed</div></div></div>";
    assert_eq!(
        read(html),
        "col=0+800 grow=0+750 fixed=750+50",
        "Chrome 148.0.7778.216"
    );
}

/// FLEX-ITEM-ABS-ONLY-HEIGHT: a flex item that is itself a flex container
/// whose only child is absolutely positioned has no in-flow content, so its
/// content-based main size is 0 (css-flexbox-1 §4.1: absolutely-positioned
/// children do not participate in flex layout). The abs child then sits
/// 36px above the container's bottom edge.
#[test]
fn flex_item_with_only_abspos_child_is_zero_tall() {
    let html = "<style>body{margin:0} #wrap{display:flex;flex-direction:column;height:400px}\
        #mid{display:flex;flex-direction:column;justify-content:center;position:relative}\
        #hero{position:absolute;bottom:0;margin-bottom:36px}</style>\
        <div id=\"wrap\"><div id=\"mid\"><div id=\"hero\">x</div></div></div>";
    assert_eq!(read(html), "mid=0+0 hero=-54+18", "Chrome 148.0.7778.216");
}
