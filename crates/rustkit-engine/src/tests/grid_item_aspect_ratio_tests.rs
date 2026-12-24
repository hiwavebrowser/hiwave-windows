//! ASPECT-RATIO-IN-GRID-ITEM: a block with `aspect-ratio` and an auto
//! height inside a grid item took its height from the width it had before
//! the grid placed the item (the viewport's, in the first flow pass): a
//! `2 / 1` block in a 200px column was 640 tall at 1280 wide, 400 at 800.
//! Expected boxes (`id:x:y:w:h`) from Chrome for Testing 148.0.7778.216,
//! 800 x 600.

use super::*;
use crate::script_net_tests::serve_routes;

const PAGE: &str = r#"<!doctype html><body style='margin:0'><div style='display:grid;grid-template-columns:200px 300px'><div><div id=a style='aspect-ratio: 2 / 1'></div></div><div><div id=b style='aspect-ratio: 3 / 1;box-sizing:border-box;padding:10px'></div><div id=c style='aspect-ratio: 1;width:50%'></div></div></div><div style='display:grid;grid-template-columns:240px'><div><div id=d style='aspect-ratio: 4 / 1'><span>x</span></div><div id=e style='aspect-ratio: 2 / 1;height:30px'></div></div></div></body>"#;

#[test]
fn an_aspect_ratio_block_in_a_grid_item_takes_its_height_from_the_item_width() {
    let server = serve_routes(vec![("/", "text/html", PAGE.to_string())]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 })
        .expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    let value = engine
        .execute_script(
            view,
            "String(['a','b','c','d','e'].map(function (i) { var r = document.getElementById(i).getBoundingClientRect(); \
             return i + ':' + r.left + ':' + r.top + ':' + r.width + ':' + r.height; }).join(' '))",
        )
        .unwrap();
    let got = value
        .strip_prefix("String(\"")
        .and_then(|v| v.strip_suffix("\")"))
        .unwrap_or(&value);
    assert_eq!(
        got,
        "a:0:0:200:100 b:200:0:300:100 c:200:100:150:150 d:0:250:240:60 e:0:310:60:30"
    );
}

/// R1 HOLD 6304106596: the ratio height is still capped by a definite
/// `max-height` (border-box aware). Chrome for Testing 148.0.7778.216, 800 x
/// 600: `f:0:0:100:50 g:0:50:100:50 h:0:100:200:100`. Only tops and heights
/// are pinned: Chrome also narrows f and g to 100 (the max-height crosses the
/// ratio into the width), which develop does not do either.
const MAX_PAGE: &str = r#"<!doctype html><body style='margin:0'><div style='display:grid;grid-template-columns:200px'><div><div id=f style='aspect-ratio: 2 / 1;max-height:50px'></div><div id=g style='aspect-ratio: 2 / 1;max-height:50px;box-sizing:border-box;padding:10px'></div><div id=h style='aspect-ratio: 2 / 1;max-height:50%'></div></div></div></body>"#;

#[test]
fn a_max_height_caps_the_ratio_height_of_a_block_in_a_grid_item() {
    let server = serve_routes(vec![("/", "text/html", MAX_PAGE.to_string())]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 })
        .expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    let value = engine
        .execute_script(
            view,
            "String(['f','g','h'].map(function (i) { var r = document.getElementById(i).getBoundingClientRect(); \
             return i + ':' + r.top + ':' + r.height; }).join(' '))",
        )
        .unwrap();
    let got = value
        .strip_prefix("String(\"")
        .and_then(|v| v.strip_suffix("\")"))
        .unwrap_or(&value);
    assert_eq!(got, "f:0:50 g:50:50 h:100:100");
}
