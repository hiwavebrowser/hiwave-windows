//! SCRIPT-ANNEX-B (WEB-1000 12-04, discord's blank triage by ZeuzGb): Boa was
//! built without its `annex-b` feature, so a classic script could not use
//! ES Annex B: HTML-like comments (`<!--`, line-start `-->`), the legacy
//! RegExp grammar (`/{/`, `/]/`, `/\c/`), web-compat function declarations
//! in blocks and `if` statements, `for (var x = 5 in o)` and labelled
//! functions. Every browser ships these. discord's 126-byte inline script that
//! starts with a build tool's `<!-- endbuild -->` threw a SyntaxError and never ran.
//! (substr, escape and friends were already polyfilled in web_legacy.js.)
//!
//! Chrome for Testing 148.0.7778.216 on this page's probe:
//! `1|2|true|true|true|true|function|function|function,a%20b|compile|functionfunctionfunction|5|function|S2`.

use super::*;

const PROBE: &str = r#"<!doctype html><html><body><script>
var r = [];
function t(src) { try { r.push(String((0, eval)(src))); } catch (e) { r.push(e.name); } }
t("1 <!-- x\n");
t("var a = 2;\n--> trailing\na");
t("/{/.test('{')");
t("/]/.test(']')");
t("/\\c/.test('\\\\c')");
t("/a{,5}/.test('a{,5}')");
t("{ function bf() { return 7 } } typeof bf");
t("if (true) function iff() { return 3 }; typeof iff");
t("typeof escape + ',' + escape('a b')");
t("RegExp.prototype.compile ? 'compile' : 'none'");
t("typeof ''.substr + typeof Date.prototype.getYear + typeof Object.prototype.__defineGetter__");
t("for (var fi = 5 in {}) ; fi");
t("lbl: function lf() {}; typeof lf");
window.probe = r.join('|');
</script>
<!-- endbuild --><script>
<!-- endbuild -->
window.probe += '|S2';
</script></body></html>"#;

#[test]
fn classic_scripts_get_annex_b_as_every_browser_does() {
    let Ok(mut engine) = Engine::new(EngineConfig::default()) else {
        eprintln!("Skipping test: no engine");
        return;
    };
    let id = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 })
        .expect("headless view");
    engine.load_html(id, PROBE).expect("load_html");
    let out = engine.execute_script(id, "String(window.probe)").expect("script");
    assert_eq!(
        out,
        r#"String("1|2|true|true|true|true|function|function|function,a%20b|compile|functionfunctionfunction|5|function|S2")"#
    );
}
