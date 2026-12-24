//! DETACHED-SUBTREE-QUERIES (WEB-1000 12-04, JS-NULL-TO-OBJECT cluster, B2;
//! reduced by ZeuzGb's Reduce seat): `getElementsByTagName` and
//! `getElementsByClassName` on an element that is not in the document
//! searched the document and kept only the scope's descendants, so a
//! detached element found nothing. DOM Standard: the collection is the
//! descendants of the root, connected or not. jQuery 1.8's `jQuery.support`
//! does `div.innerHTML = ...; div.getElementsByTagName("a")[0].style` on a
//! detached div, so such sites throw "cannot convert 'null' or 'undefined'
//! to object" (hicloudcam.com).
//!
//! Chrome for Testing 148.0.7778.216 on this page's probe:
//! `1,3,1,2,1,2,true,true,0,2,0,1px`.

use super::*;

const PROBE: &str = r#"<!doctype html><html><body><script>
var d = document.createElement("div");
d.innerHTML = "<a href='/a' class='x y'>a</a><p><span class='x'>s</span></p>";
var r = [
 d.getElementsByTagName("a").length, d.getElementsByTagName("*").length, d.getElementsByTagName("SPAN").length,
 d.getElementsByClassName("x").length, d.getElementsByClassName("x y").length,
 d.querySelectorAll("a, span").length, d.querySelector("p > span") === d.lastChild.firstChild,
 d.getElementsByTagName("a")[0] === d.firstChild,
 document.getElementsByTagName("a").length
];
var f = document.createDocumentFragment(); var g = document.createElement("section"); f.appendChild(g); g.innerHTML = "<i></i><i></i>";
r.push(g.getElementsByTagName("i").length, g.getElementsByClassName("none").length);
var t = document.createElement("div"); t.innerHTML = "<a></a>"; t.getElementsByTagName("a")[0].style.cssText = "top:1px"; r.push(t.firstChild.style.top);
window.probe = r.join(",");
</script></body></html>"#;

#[test]
fn queries_on_a_detached_element_search_its_descendants() {
    let Ok(mut engine) = Engine::new(EngineConfig::default()) else {
        eprintln!("Skipping test: no engine");
        return;
    };
    let id = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 })
        .expect("headless view");
    engine.load_html(id, PROBE).expect("load_html");
    let out = engine.execute_script(id, "String(window.probe)").expect("script");
    assert_eq!(out, r#"String("1,3,1,2,1,2,true,true,0,2,0,1px")"#);
}
