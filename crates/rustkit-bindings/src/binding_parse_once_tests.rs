//! BINDINGS-PARSE-ONCE. A realm build installs the bindings' own scripts
//! (`build_in`: WRAPPERS_JS, web_*.js, ~0.5 MB) in the new realm. Every
//! realm of one runtime installs the same sources, so they should be parsed
//! once per runtime: on develop cf0f9cbe each realm parsed all of them again
//! (~110 ms of a ~134 ms spare build on the Linux gate box in release, measured
//! 2026-12-04). Runs in rustkit-bindings' lib tests.

use super::*;

fn parses(b: &DomBindings) -> u64 {
    b.runtime.shared.borrow().embedder_parses()
}

fn total_parses(b: &DomBindings) -> u64 {
    b.runtime.shared.borrow().total_parses()
}

fn ev(b: &DomBindings, script: &str) -> String {
    match b.evaluate(script) {
        Ok(JsValue::String(s)) => s,
        Ok(other) => format!("{other:?}"),
        Err(e) => format!("ERROR {e}"),
    }
}

/// The first realm parses the bindings; a child realm parses the two
/// sources only a child installs; every later realm parses none (develop:
/// 44 or more for each realm).
#[test]
fn a_later_realm_in_a_runtime_parses_no_binding_source_again() {
    let parent = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    let first = parses(&parent);
    assert!(first > 10, "the first realm's build parsed {first} binding sources");
    let warm = parent.new_child().unwrap();
    let before = parses(&parent);
    let child = parent.new_child().unwrap();
    let again = parses(&parent) - before;
    assert_eq!(again, 0, "a later realm parsed {again} binding sources again (the first realm parsed {first})");
    parent.drop_child(child);
    parent.drop_child(warm);
}

/// The sound form of the test above: it counts every parse a realm build begins, whichever call
/// made it, not only the ones through `install_script` and `install_with_host`. A binding script
/// added to the build by any other call (`evaluate_script` of a text bound apart from its
/// `include_str!`, a call split over two lines, `evaluate_script_named`, a file under `src/dom/`)
/// parses again in every realm and raises this number; a source scan cannot promise that.
///
/// A later realm build begins 6 parses (measured at develop bca52dacc, `parse-count` patch):
/// - three one-line host functions, `__rk.likelySubtags`, `__rk.canvasCall` and `__rk.mediaCall`
///   (115 to 137 bytes each: `web_intl_likely.rs`, `web_canvas.rs`, `web_media.rs`);
/// - the navigator identity script (4 KB, its text depends on the user agent, so it cannot be kept);
/// - the script that hides the embedder's globals (299 bytes);
/// - `__rustkit_lazy_sources` (206 KB, lazy builds): the same text in every realm of a runtime and
///   the one real cost left here; row BINDINGS-LAZY-SOURCES-PARSE.
/// A change that adds a parse to the build must say what it is here; one that removes a parse
/// lowers the number.
#[test]
fn a_second_realm_build_parses_only_what_it_has_to() {
    const PARSES_OF_A_LATER_REALM: u64 = 6;
    let parent = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    let warm = parent.new_child().unwrap();
    let before = total_parses(&parent);
    let child = parent.new_child().unwrap();
    let begun = total_parses(&parent) - before;
    assert_eq!(
        begun, PARSES_OF_A_LATER_REALM,
        "a later realm's build began {begun} parses, expected {PARSES_OF_A_LATER_REALM}: a binding script that reaches \
         the realm by any call but install_script / install_with_host is parsed again in every realm"
    );
    parent.drop_child(child);
    parent.drop_child(warm);
}

/// What is shared is parsed source only: each realm runs its own copy of the
/// bindings, so what one realm's script does to them never reaches another.
#[test]
fn realms_sharing_parsed_bindings_share_no_binding_object() {
    let parent = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    parent.set_document(Rc::new(Document::parse_html("<html><body><p id=p>a</p></body></html>").unwrap())).unwrap();
    let child = parent.new_child().unwrap();
    child.set_document(Rc::new(Document::parse_html("<html><body><p id=q>b</p></body></html>").unwrap())).unwrap();
    parent.expose_window("child", &child).unwrap();
    assert_eq!(
        ev(
            &parent,
            "Element.prototype.closest = function () { return 'parent'; }; Element.prototype.__seen = 1; \
             var c = child.document.getElementById('q'); \
             [typeof child.Element.prototype.closest, c.closest('body') === child.document.body, \
              String(child.Element.prototype.__seen), child.Element === Element, \
              child.document.getElementById === document.getElementById].join('|')"
        ),
        "function|true|undefined|false|false"
    );
    parent.drop_child(child);
}

/// Only the realm-build installs are kept parsed (Prometheus's R1 HOLD on #1657, 12-05): a host
/// turn writes its arguments into its source (a timer run's horizon, a pointer's position, a
/// delivered response), so keeping every turn's source grows the context by a parse tree a turn
/// for as long as the page stays open. 300 timer runs, 100 pointer moves and 100 page evaluations,
/// each a distinct source, keep nothing more.
#[test]
fn host_turns_and_page_evaluations_keep_no_parse() {
    let b = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    b.set_document(Rc::new(Document::parse_html("<html><body><p id=p>a</p></body></html>").unwrap())).unwrap();
    let kept = || b.runtime.shared.borrow().kept_parses();
    let before = kept();
    assert!(before > 10, "the realm build kept {before} parsed binding sources");
    for horizon in 0..300u64 {
        b.run_timers(horizon * 7, 4).unwrap();
    }
    let node = b.document().unwrap().get_element_by_id("p").unwrap().id.raw();
    for i in 0..100 {
        let data = MouseEventBindingData { client_x: f64::from(i), client_y: f64::from(i) * 2.0, ..Default::default() };
        b.fire_mouse_event(node, "mousemove", &data).unwrap();
    }
    for i in 0..100 {
        ev(&b, &format!("String({i} + 1)"));
    }
    let grew = kept() - before;
    assert_eq!(grew, 0, "500 host turns and evaluations kept {grew} more parsed sources (the build kept {before})");
}

/// A binding script added to a realm build must go through `install_script` / `install_with_host`,
/// the calls that keep it parsed once per runtime. `evaluate_script` / `evaluate_with_host` of a
/// fixed `include_str!` text still run, and nothing counts their parse, so the counting tests above
/// stay green while every realm parses the new script again (#1846's `web_broadcast.js` and #1838's
/// `web_dialogs.js` were added that way). This reads the sources: a non-test line that passes an
/// `include_str!` text to an evaluate call is the mistake.
#[test]
fn a_static_binding_script_is_installed_not_evaluated() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut offenders = Vec::new();
    for entry in std::fs::read_dir(&src).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if !name.ends_with(".rs") || name.ends_with("_tests.rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        for (i, line) in text.lines().enumerate() {
            let code = line.trim_start();
            if code.starts_with("//") || !code.contains("include_str!") {
                continue;
            }
            if code.contains(".evaluate_script(") || code.contains(".evaluate_with_host(") {
                offenders.push(format!("{name}:{}: {}", i + 1, code));
            }
        }
    }
    assert!(offenders.is_empty(), "install these with install_script / install_with_host:\n{}", offenders.join("\n"));
}

/// The cost of one realm build after the first (what a frame or a spare
/// pays), median of 30, printed. Measurement only: run in release with
/// `--ignored --nocapture`, with and without `HIWAVE_BINDINGS_PARSE_ONCE=0`.
#[test]
#[ignore]
fn realm_build_cost() {
    let parent = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    let warm = parent.new_child().unwrap();
    let mut times = Vec::new();
    for _ in 0..30 {
        let t = std::time::Instant::now();
        let child = parent.new_child().unwrap();
        times.push(t.elapsed().as_secs_f64() * 1000.0);
        parent.drop_child(child);
    }
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!(
        "REALM_BUILD median={:.2} ms min={:.2} max={:.2} (n={}) parse_once={}",
        times[times.len() / 2],
        times[0],
        times[times.len() - 1],
        times.len(),
        std::env::var("HIWAVE_BINDINGS_PARSE_ONCE").ok().as_deref() != Some("0")
    );
    parent.drop_child(warm);
}
