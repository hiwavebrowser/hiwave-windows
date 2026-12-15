//! A forced line break (`<br>`) in a box's max-content width.
//!
//! css-sizing-3 §5.1: the max-content inline size is the box's content laid
//! out taking no OPTIONAL break; forced breaks still end a line. So the width
//! is the widest line between forced breaks, not the whole inline content end
//! to end. A break inside an inline box ends the line there too: the text
//! before it joins the line on its left and the text after it the line on its
//! right (`d`, `e`, `h`); the engine hoists such a `<br>` out of its inline
//! boxes when it builds the box tree, so these reach the same rule as a
//! direct one. A float sits beside the line it starts on (`j`).
//!
//! RustKit summed every inline run, `<br>` or not: an inline-block holding
//! `a<br>b<br>c` was 26 wide for Chrome's 9. netflix's repro `h4` (case `a`):
//! a flex item whose content is `a<br>b<br>c` in an `overflow: hidden;
//! max-height: 0` answer was 22-26 wide for 8-9.
//!
//! Widths rounded to whole pixels; expected rows from the pinned Chrome for
//! Testing 148.0.7778.216.

use super::*;

const WIDTHS: &str = "Array.prototype.map.call(document.querySelectorAll('[id]'), function (e) {\
    return e.id + ':' + Math.round(e.getBoundingClientRect().width);\
    }).join(' ')";

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_forced_break_ends_a_max_content_line() {
    let html = concat!(
        "<!doctype html><body style='margin:0;font:16px Helvetica'>",
        "<div style='width:600px'><div style='display:inline-flex;width:100%'><div id=a><div style='overflow:hidden;max-height:0'>a<br>b<br>c</div></div></div></div>",
        "<div style='width:600px'><div id=b style='display:inline-block'>a<br>b<br>c</div></div>",
        "<div style='width:600px'><div style='display:flex'><div id=c><span>aa</span><br><span>bbbb</span></div></div></div>",
        "<div style='width:600px'><div id=d style='display:inline-block'><span>aaaa<br>b</span>cc</div></div>",
        "<div style='width:600px'><div id=e style='display:inline-block'>xx<span>a<br>bbbbbb<br>c</span>yy</div></div>",
        "<div style='width:600px'><div id=f style='display:inline-block'><br>abc</div></div>",
        "<div style='width:600px'><div id=g style='display:inline-block'>abc<br></div></div>",
        "<div style='width:600px'><div id=h style='display:inline-block'>xx<span><b>aaaa<br>b</b></span>yy</div></div>",
        "<div style='width:600px'><div id=i style='display:inline-block'><div>wide wide</div>a<br>b</div></div>",
        "<div style='width:600px'><div id=j style='display:inline-block'><span style='float:left;width:30px;height:5px'></span>a<br>bbbbbbbbbbbb</div></div>",
        "</body>",
    );
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 1280, 800))
        .expect("headless view");
    engine.load_html(id, html).expect("load_html");
    let value = engine.execute_script(id, WIDTHS).expect("script");
    let got = value
        .strip_prefix("String(\"")
        .and_then(|v| v.strip_suffix("\")"))
        .unwrap_or(&value);
    assert_eq!(got, "a:9 b:9 c:36 d:36 e:53 f:26 g:26 h:52 i:70 j:107");
}
