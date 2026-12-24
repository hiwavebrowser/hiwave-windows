//! LOCALE-FROM-HOST: the page's `navigator.language(s)` and a worker's come from the host's first language, the one
//! `Accept-Language` is made of (rustkit_common::locale; Chrome reads only the first OS language). Shapes are Chrome 148.0.7778.216's (headful, fresh profile, OS list
//! `en-GB`: `navigator.language` "en-GB", `navigator.languages` ["en-GB"] there; the header, not the list, carries the base
//! language).

use super::web_worker_tests::{bound, ev, pump_until, serve};
use super::*;

/// One test owns the process-wide language override.
#[test]
fn a_page_and_its_worker_read_the_host_languages() {
    rustkit_common::locale::set_host_languages(Some(vec!["en_GB.UTF-8".to_string(), "fr-FR".to_string()]));
    let b = bound();

    assert_eq!(ev(&b, "navigator.language"), "en-GB");
    assert_eq!(ev(&b, "JSON.stringify(navigator.languages)"), "[\"en-GB\"]");
    // One frozen array, as Chrome's: `===` holds and a page cannot edit the list.
    assert_eq!(ev(&b, "String(navigator.languages === navigator.languages) + Object.isFrozen(navigator.languages)"), "truetrue");
    assert_eq!(JsNavigator::default().language, "en-GB");

    b.evaluate("var seen = null, w = new Worker('http://a.test/l.js'); w.onmessage = function (e) { seen = e.data; };").unwrap();
    serve(&b, "postMessage(navigator.language + '|' + JSON.stringify(navigator.languages));");
    assert!(pump_until(&b, "seen !== null"), "no answer");
    assert_eq!(ev(&b, "String(seen)"), "en-GB|[\"en-GB\"]");
    rustkit_common::locale::set_host_languages(None);
}
