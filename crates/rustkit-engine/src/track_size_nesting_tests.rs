//! A grid track size's `minmax()` takes breadths, not other track functions (CSS Grid 1 §7.2.1):
//! Chrome for Testing 148.0.7778.216 rejects `minmax()` inside `minmax()` and inside
//! `fit-content()` (`tools/parity_oracle/css_nesting_depth_more_log.mjs`,
//! `docs/diagnostics/2026-12-02/css_nesting_depth/cft148_more.txt`). Deep nesting gets that answer
//! too, on a thread with an 8 MB stack (a main thread's). Runs in `cargo test -p rustkit-engine --lib`.

use super::*;

fn on_main_sized_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new().stack_size(8 << 20).spawn(f).unwrap().join().unwrap()
}

#[test]
fn minmax_takes_breadths_as_in_chrome() {
    assert!(matches!(
        parse_track_size("minmax(1px, 2px)"),
        Some(rustkit_css::TrackSize::MinMax(min, max))
            if matches!(*min, rustkit_css::TrackSize::Px(p) if p == 1.0) && matches!(*max, rustkit_css::TrackSize::Px(p) if p == 2.0)
    ));
    assert!(parse_track_size("minmax(1px, minmax(1px, 2px))").is_none());
    assert!(parse_track_size("minmax(minmax(1px, 2px), 3px)").is_none());
    assert!(parse_track_size("fit-content(minmax(1px, 2px))").is_none());
}

#[test]
fn deeply_nested_minmax_gets_an_answer() {
    let deep = format!("{}2px{}", "minmax(1px, ".repeat(100_000), ")".repeat(100_000));
    assert!(on_main_sized_stack(move || parse_track_size(&deep).is_none()));
}
