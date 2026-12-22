//! The capture must declare which shaper produced its advances, and the
//! declaration must match what the shaper actually does.
//!
//! Two halves, and they fail differently. `layout_export_wrapper` emitting
//! the fields is what lets Gate A refuse; the constants being TRUE of this
//! build is what makes the refusal mean something. A declaration that says
//! `coretext` on a stub build is worse than no declaration at all, because
//! the gate would then trust it.

use super::layout_export_wrapper;

#[test]
fn the_layout_export_declares_its_text_shaper() {
    let doc = layout_export_wrapper(serde_json::json!({"type": "block"}), 800, 600);

    assert_eq!(
        doc["text_backend"],
        serde_json::json!(rustkit_layout::TEXT_SHAPER_BACKEND),
        "a capture that does not name its shaper cannot be attributed, and \
         Gate A treats an absent field as untrusted rather than as a font"
    );
    assert_eq!(
        doc["text_metrics_font_derived"],
        serde_json::json!(rustkit_layout::TEXT_METRICS_ARE_FONT_DERIVED),
        "the boolean is what the gate branches on; the name is for humans"
    );
    assert!(
        doc["text_metrics_font_derived"].is_boolean(),
        "the gate reads only a real boolean as a yes, so a string or a \
         number here would silently read as 'did not say'"
    );
    // The pre-existing shape is part of the contract: every consumer of
    // layout.json joins on `root` and filters on `viewport`.
    assert_eq!(doc["version"], serde_json::json!(1));
    assert_eq!(doc["viewport"]["width"], serde_json::json!(800));
    assert_eq!(doc["viewport"]["height"], serde_json::json!(600));
    assert_eq!(doc["root"]["type"], serde_json::json!("block"));
}

#[test]
fn the_declared_backend_matches_what_shaping_actually_does() {
    // The stub's closed form, transcribed from the non-Windows, non-macOS
    // body of `TextShaper::shape` (crates/rustkit-layout/src/text.rs):
    //     let advance = if c.is_ascii() { size * 0.5 } else { size };
    // Measuring it is the only way to catch a constant that says one thing
    // while the compiled `shape` does another.
    let measure = |s: &str| {
        rustkit_layout::measure_text_advanced(
            s,
            "system-ui, sans-serif",
            16.0,
            rustkit_css::FontWeight::NORMAL,
            rustkit_css::FontStyle::Normal,
        )
        .width
    };
    let stub_holds = (measure(" ") - 8.0).abs() < 1e-3
        && (measure("mm") - 16.0).abs() < 1e-3
        && (measure("iiii") - 32.0).abs() < 1e-3;

    if rustkit_layout::TEXT_METRICS_ARE_FONT_DERIVED {
        assert!(
            !stub_holds,
            "this build claims font-derived advances, but ' ', 'mm' and \
             'iiii' all measure exactly font_size * 0.5 per character. No \
             real face gives a space and an 'm' the same advance, so the \
             stub is what ran and the claim is false — a parity receipt \
             taken here would be measured against a ruler, not a font."
        );
        assert_eq!(
            Some(rustkit_layout::TEXT_SHAPER_BACKEND),
            rustkit_layout::TARGET_FONT_BACKEND,
            "a font-derived build must name the backend that read the font"
        );
    } else {
        assert!(
            stub_holds,
            "this build declares the stub, so the stub's closed form must \
             hold. If it no longer does, a real shaper was wired in on this \
             target and TEXT_METRICS_ARE_FONT_DERIVED is now understating \
             it — which makes every gate here refuse a board it could \
             attribute."
        );
        assert_eq!(
            rustkit_layout::TEXT_SHAPER_BACKEND, "stub-0.5em",
            "the name carried into the capture must say it is a stub, since \
             that string is what a reader of the board sees"
        );
    }
}
