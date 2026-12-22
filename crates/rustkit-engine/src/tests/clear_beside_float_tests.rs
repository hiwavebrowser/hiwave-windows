//! CLEAR-BOTH-FLEX-BESIDE-FLOAT: a box that establishes a formatting
//! context (flex, grid, `overflow: hidden`, `flow-root`) and has `clear`
//! was narrowed by the floats beside the flow cursor, before clearance put
//! it below them: a `clear: both; display: flex` container after a 180px
//! float sat at x 180, 620 wide, under the float. Expected boxes
//! (`id:x:y:w:h`) from Chrome for Testing 148.0.7778.216, 800 x 600; `d`
//! (no clear) still sits beside its float.

use super::*;
use crate::script_net_tests::serve_routes;

const PAGE: &str = r#"<!doctype html><body style='margin:0;width:800px'><div style='float:left;width:180px;height:10px'></div><div id=a style='clear:both;display:flex'><div style='width:50px;height:10px'></div></div><div style='float:left;width:100px;height:20px'></div><div id=b style='clear:left;display:grid'><div style='height:10px'></div></div><div style='float:right;width:120px;height:20px'></div><div id=c style='clear:right;overflow:hidden;height:10px'></div><div style='float:left;width:90px;height:20px'></div><div id=d style='display:flex;height:10px'></div><div id=e style='clear:both;display:flow-root;height:10px'></div></body>"#;

#[test]
fn a_cleared_formatting_context_box_is_not_narrowed_by_the_floats_it_clears() {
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
        "a:0:10:800:10 b:0:40:800:10 c:0:70:800:10 d:90:80:710:10 e:0:100:800:10"
    );
}
