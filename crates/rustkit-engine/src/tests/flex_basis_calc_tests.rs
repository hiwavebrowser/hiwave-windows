//! NETFLIX-REASONS-ONE-COLUMN: a `flex-basis` that is a `calc()` mixing
//! units, or a length in `em` or a viewport unit, was dropped to `auto`, so
//! the item took its content width. netflix.com's "More Reasons to Join"
//! cards are `flex: 0 0 calc(25% - 1rem)` (through a custom property) in a
//! wrapping row; at `auto` each card filled the row and the four stacked.
//! Expected boxes and computed `flex-basis` (`id:x:y:w:h:basis`) from Chrome
//! for Testing 148.0.7778.216, 800 x 600; `e`'s computed value is left out
//! (a viewport unit has no viewport in the computed-style read).

use super::*;
use crate::script_net_tests::serve_routes;

const PAGE: &str = r#"<!doctype html><body style='margin:0'><style>.it{flex:var(--f, initial)}</style><div style='display:flex;flex-wrap:wrap;width:600px'><div id=a style='flex:0 0 calc(25% - 1rem)'>a</div><div id=b class=it style='--f:0 0 calc(25% - 1rem)'>b</div><div id=c style='flex-basis:calc(50% - 10px);flex-shrink:0'>c</div><div id=d style='flex:0 0 2em;font-size:10px'>d</div><div id=e style='flex:0 0 10vw'>e</div><div id=f style='flex:1 0 calc(10% + 2em)'>f</div></div><div style='display:flex;flex-direction:column;height:200px'><div id=g style='flex:0 0 calc(50% - 20px)'>g</div></div></body>"#;

#[test]
fn a_calc_em_or_viewport_flex_basis_sizes_the_item() {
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
            "String(['a','b','c','d','e','f','g'].map(function (i) { var e = document.getElementById(i), r = e.getBoundingClientRect(); \
             return i + ':' + r.left + ':' + r.top + ':' + r.width + ':' + r.height + (i == 'e' ? '' : ':' + getComputedStyle(e).flexBasis); }).join(' '))",
        )
        .unwrap();
    let got = value
        .strip_prefix("String(\"")
        .and_then(|v| v.strip_suffix("\")"))
        .unwrap_or(&value);
    assert_eq!(
        got,
        "a:0:0:134:18:calc(25% - 16px) b:134:0:134:18:calc(25% - 16px) c:268:0:290:18:calc(50% - 10px) \
         d:558:0:20:18:20px e:0:18:80:18 f:80:18:520:18:calc(10% + 32px) g:0:36:800:80:calc(50% - 20px)"
    );
}
