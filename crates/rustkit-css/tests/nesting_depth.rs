//! The value and query parsers' depth: input is parsed to an answer (a value, or "invalid")
//! however deeply nested or long it is. Where Chrome for Testing
//! 148.0.7778.216 answers at a sane depth, the answer is Chrome's
//! (`tools/parity_oracle/css_nesting_depth_log.mjs`; outputs in
//! `docs/diagnostics/2026-12-02/css_nesting_depth/`).
//!
//! Each deep case runs on a thread with an 8 MB stack (a main thread's), so the result does not
//! depend on the test harness's own thread size. Runs in `cargo test -p rustkit-css`.

use rustkit_css::{Length, media_query_list_matches, media_query_list_serialize, parse_color, parse_length};

fn on_main_sized_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new().stack_size(8 << 20).spawn(f).unwrap().join().unwrap()
}

fn nest(open: &str, inner: &str, close: &str, n: usize) -> String {
    let mut s = String::with_capacity(inner.len() + n * (open.len() + close.len()));
    for _ in 0..n {
        s.push_str(open);
    }
    s.push_str(inner);
    for _ in 0..n {
        s.push_str(close);
    }
    s
}

#[test]
fn deeply_nested_color_mix_gets_an_answer() {
    let deep = nest("color-mix(in srgb, ", "red", " 50%, blue)", 100_000);
    assert_eq!(on_main_sized_stack(move || parse_color(&deep)), None);
}

#[test]
fn color_mix_at_a_sane_depth_parses_as_in_chrome() {
    // Chrome 148: color(srgb 0.0625 0 0.9375) at depth 4; every depth up to 2000 parses.
    let c = on_main_sized_stack(|| parse_color(&nest("color-mix(in srgb, ", "red", " 50%, blue)", 4))).expect("depth 4");
    // 0.0625 / 0 / 0.9375 of 255 is 15.9 / 0 / 239.1. Within one step: RustKit keeps 8-bit
    // colours, so each nested mix rounds once (240 here, a precision row of its own).
    let near = |got: u8, want: u8| got.abs_diff(want) <= 1;
    assert!(near(c.r, 16) && near(c.g, 0) && near(c.b, 239), "{:?}", (c.r, c.g, c.b));
    assert!(on_main_sized_stack(|| parse_color(&nest("color-mix(in srgb, ", "red", " 50%, blue)", 64))).is_some());
}

#[test]
fn deeply_nested_calc_is_refused() {
    let deep = nest("calc(", "1px", " + 1px)", 100_000);
    assert_eq!(on_main_sized_stack(move || parse_length(&deep)), None);
}

#[test]
fn calc_nesting_stops_where_chrome_stops() {
    // Chrome 148: 100 nested calc() levels parse (101px); 101 do not. Plain parentheses count
    // with them: calc( + 99 parentheses parses, calc( + 100 does not.
    let at = |n: usize| on_main_sized_stack(move || parse_length(&nest("calc(", "1px", " + 1px)", n)));
    assert_eq!(at(100), Some(Length::Px(101.0)));
    assert_eq!(at(101), None);
    let parens = |n: usize| on_main_sized_stack(move || parse_length(&format!("calc({})", nest("(", "1px", ")", n))));
    assert_eq!(parens(99), Some(Length::Px(1.0)));
    assert_eq!(parens(100), None);
}

#[test]
fn a_long_flat_calc_sum_or_product_parses_as_in_chrome() {
    // Chrome 148: 100000 terms of `1px + ...` is 100000px; `1px * 1 * ...` and `1px / 1 / ...`
    // with 100000 factors are 1px. Not nesting: no depth bound applies.
    let sum = format!("calc({})", vec!["1px"; 100_000].join(" + "));
    assert_eq!(on_main_sized_stack(move || parse_length(&sum)), Some(Length::Px(100_000.0)));
    let product = format!("calc(1px{})", " * 1".repeat(100_000));
    assert_eq!(on_main_sized_stack(move || parse_length(&product)), Some(Length::Px(1.0)));
    let quotient = format!("calc(1px{})", " / 1".repeat(100_000));
    assert_eq!(on_main_sized_stack(move || parse_length(&quotient)), Some(Length::Px(1.0)));
}

#[test]
fn deeply_nested_media_conditions_get_an_answer() {
    let not = nest("not (", "(min-width: 1px)", ")", 100_000);
    let _ = on_main_sized_stack(move || media_query_list_matches(&not, 800.0, 600.0));
    let parens = nest("(", "(min-width: 1px)", ")", 100_000);
    let _ = on_main_sized_stack(move || media_query_list_matches(&parens, 800.0, 600.0));
}

#[test]
fn nested_media_conditions_at_a_sane_depth_match_as_in_chrome() {
    // Chrome 148 at width 800: `not (...)` nested once is false, ten times true; ten plain
    // parentheses are true.
    let at = |q: String| on_main_sized_stack(move || media_query_list_matches(&q, 800.0, 600.0));
    assert!(!at(nest("not (", "(min-width: 1px)", ")", 1)));
    assert!(at(nest("not (", "(min-width: 1px)", ")", 10)));
    assert!(at(nest("(", "(min-width: 1px)", ")", 10)));
}

fn channel_calc(parens: usize) -> String {
    format!("rgb(calc({}255{}), 0, 0)", "(".repeat(parens), ")".repeat(parens))
}

#[test]
fn deeply_nested_channel_math_gets_an_answer() {
    let deep = channel_calc(100_000);
    assert_eq!(on_main_sized_stack(move || parse_color(&deep)), None);
}

#[test]
fn channel_math_nesting_stops_where_chrome_stops() {
    // Chrome 148: rgb(calc(<99 parentheses>255...), 0, 0) is rgb(255, 0, 0); 100 parentheses
    // inside the calc( (101 levels from it) are invalid.
    let at = |n: usize| on_main_sized_stack(move || parse_color(&channel_calc(n)).map(|c| (c.r, c.g, c.b)));
    assert_eq!(at(99), Some((255, 0, 0)));
    assert_eq!(at(100), None);
}

#[test]
fn a_not_must_be_followed_by_a_condition_in_parentheses_as_in_chrome() {
    // Chrome 148, at width 800: `not` before a condition needs the condition in parentheses; a
    // query-level `not` needs a media type after it. So `not not (...)` is `not all` (false) and
    // `not (not (...))` is valid (true).
    let cases = [
        ("not (min-width: 1px)", false, "not (min-width: 1px)"),
        ("not not (min-width: 1px)", false, "not all"),
        ("not not not (min-width: 1px)", false, "not all"),
        ("not (not (min-width: 1px))", true, "not (not (min-width: 1px))"),
    ];
    for (query, matches, serialized) in cases {
        assert_eq!(media_query_list_matches(query, 800.0, 600.0), matches, "{query}");
        assert_eq!(media_query_list_serialize(query), serialized, "{query}");
    }
}

#[test]
fn a_long_chain_of_not_gets_an_answer() {
    // Chrome 148: `not not ... (min-width: 1px)` is `not all`.
    let chain = format!("{}(min-width: 1px)", "not ".repeat(100_000));
    let (matched, serialized) = on_main_sized_stack(move || {
        (media_query_list_matches(&chain, 800.0, 600.0), media_query_list_serialize(&chain))
    });
    assert!(!matched);
    assert_eq!(serialized, "not all");
}
