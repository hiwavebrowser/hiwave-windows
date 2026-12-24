//! Sequential focus navigation through shadow trees (HTML §6.6.3, the flattened
//! tabindex-ordered focus navigation scope): Tab and Shift+Tab walk into open, closed
//! and user-agent shadow roots, a shadow host's tree in its place (after the host when
//! the host itself is focusable), a slot's assigned nodes (or its fallback) in the
//! slot's place, positive tabindex ordered within each scope, a host with a negative
//! tabindex keeping its tree out, and delegatesFocus making the host no stop of its own.
//! Script sees the host as `document.activeElement` while the focus is in its tree.
//!
//! Oracle: Chrome for Testing 148.0.7778.216 through
//! `tools/parity_oracle/shadow_focus_log.mjs`, receipt
//! `docs/diagnostics/2026-12-07/shadow_focus_cft148.json`, which this file reads: each
//! case's page and, after each Tab (and from a fresh page each Shift+Tab), the deepest
//! focused element's id and `document.activeElement`'s, as `deep/doc`.
//!
//! Run by the headless engine suite (`cargo test -p rustkit-engine --lib --features
//! headless shadow_focus_nav_tests`).

use super::*;

const RECEIPT: &str = include_str!("../../../../docs/diagnostics/2026-12-07/shadow_focus_cft148.json");

fn read(engine: &mut Engine, id: EngineViewId, expr: &str) -> String {
    let out = engine
        .execute_script(id, &format!("String({expr})"))
        .expect("script");
    out.strip_prefix("String(\"")
        .and_then(|s| s.strip_suffix("\")"))
        .map(|s| s.replace("\\\"", "\""))
        .unwrap_or(out)
}

fn check(label: &str) {
    let receipt: serde_json::Value = serde_json::from_str(RECEIPT).unwrap();
    assert_eq!(receipt["chrome"], "148.0.7778.216");
    let case = &receipt["cases"][label];
    let mut failures = Vec::new();
    for (dir, shift) in [("forward", false), ("backward", true)] {
        let want: Vec<String> = serde_json::from_value(case[dir].clone()).unwrap();
        let mut engine = Engine::new(EngineConfig::default()).expect("engine");
        let view = engine
            .create_headless_view(Bounds::new(0, 0, 400, 300))
            .expect("view");
        engine
            .load_html(view, case["html"].as_str().unwrap())
            .expect("load_html");
        let mut got = Vec::new();
        for _ in 0..want.len() {
            engine.handle_text_key(view, 0x09, "", false, shift, false);
            engine.handle_key_up(view, 0x09, "", false, shift, false);
            got.push(read(
                &mut engine,
                view,
                "deep() + '/' + (document.activeElement ? (document.activeElement.id || document.activeElement.localName) : null)",
            ));
        }
        if got != want {
            failures.push(format!("{dir}: {got:?}, Chrome {want:?}"));
        }
    }
    assert!(failures.is_empty(), "{label}:\n{}", failures.join("\n"));
}

/// An open shadow root's buttons come in the host's place.
#[test]
fn tab_walks_an_open_shadow_tree() {
    check("open");
}

/// A closed root is walked the same.
#[test]
fn tab_walks_a_closed_shadow_tree() {
    check("closed");
}

/// A focusable host is a stop, then its tree.
#[test]
fn a_focusable_host_comes_before_its_tree() {
    check("host_focusable");
}

/// A host with a negative tabindex keeps its tree out of the order.
#[test]
fn a_negative_tabindex_host_skips_its_tree() {
    check("host_negative");
}

/// Positive tabindex orders within its own scope: the document's tabindex=1 first, the
/// shadow's tabindex=1 first only inside the host's tree.
#[test]
fn positive_tabindex_orders_within_each_scope() {
    check("scoped_positive");
}

/// A slot's assigned nodes come in the slot's place.
#[test]
fn slotted_light_children_come_in_the_slots_place() {
    check("slot");
}

/// A slot with nothing assigned: its fallback content, in its place.
#[test]
fn a_slots_fallback_is_walked() {
    check("slot_fallback");
}

/// A shadow tree inside a shadow tree.
#[test]
fn nested_shadow_trees_are_walked() {
    check("nested");
}

/// delegatesFocus: the host is no stop of its own.
#[test]
fn a_delegating_host_is_not_a_stop() {
    check("delegates");
}

/// A `display: none` element in a shadow tree is skipped.
#[test]
fn a_hidden_element_in_a_shadow_tree_is_skipped() {
    check("hidden_inside");
}
