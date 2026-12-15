//! min()/max()/clamp() with many arguments, and sums with many function
//! terms: each value parses to an answer (a length, or "invalid"), and
//! resolving and dropping what was parsed stays shallow.
//!
//! Each case runs on a thread with a 2 MB stack, smaller than a main
//! thread's, so the answer does not lean on stack headroom. Runs in
//! `cargo test -p rustkit-css`.

use rustkit_css::parse_length;

/// Parses `value`, resolves it (16px font, 1280x800 viewport) and drops it,
/// all on a 2 MB stack. `None` where it does not parse.
fn resolve_on_small_stack(value: String) -> Option<f32> {
    std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || {
            let length = parse_length(&value)?;
            let px = length.to_px_with_viewport(16.0, 16.0, 0.0, 1280.0, 800.0);
            drop(length);
            Some(px)
        })
        .unwrap()
        .join()
        .unwrap()
}

fn args(n: usize) -> String {
    (1..=n).map(|i| format!("{i}px")).collect::<Vec<_>>().join(", ")
}

#[test]
fn a_min_with_fifty_thousand_arguments_gets_an_answer() {
    // Refused (past the argument cap) or the right value; either way an answer.
    let got = resolve_on_small_stack(format!("min({})", args(50_000)));
    assert!(matches!(got, None | Some(1.0)), "{got:?}");
    let got = resolve_on_small_stack(format!("max({})", args(50_000)));
    assert!(matches!(got, None | Some(50_000.0)), "{got:?}");
}

#[test]
fn min_and_max_up_to_the_argument_cap_resolve() {
    assert_eq!(resolve_on_small_stack(format!("min({})", args(1000))), Some(1.0));
    assert_eq!(resolve_on_small_stack(format!("max({})", args(1000))), Some(1000.0));
    assert_eq!(resolve_on_small_stack(format!("max({})", args(1001))), None);
    // The argument order does not matter: the smallest last, in the middle.
    let mut reversed: Vec<String> = (1..=999).rev().map(|i| format!("{i}px")).collect();
    reversed.insert(500, "0.5px".into());
    assert_eq!(resolve_on_small_stack(format!("min({})", reversed.join(","))), Some(0.5));
}

#[test]
fn a_sum_of_many_function_terms_gets_an_answer() {
    let sum = |n: usize| format!("calc({})", vec!["min(1px, 2px)"; n].join(" + "));
    // Eight function terms are an ordinary sum and parse.
    assert_eq!(resolve_on_small_stack(sum(8)), Some(8.0));
    for n in [40, 400, 4000] {
        let got = resolve_on_small_stack(sum(n));
        assert!(matches!(got, None) || got == Some(n as f32), "{n}: {got:?}");
    }
}

#[test]
fn nested_functions_at_chromes_nesting_limit_resolve() {
    let nest = |open: &str, inner: &str, close: &str, n: usize| {
        format!("{}{inner}{}", open.repeat(n), close.repeat(n))
    };
    // 100 levels, Chrome 148's limit, each a min() or a clamp().
    assert_eq!(resolve_on_small_stack(nest("min(1px, ", "2px", ")", 100)), Some(1.0));
    assert_eq!(resolve_on_small_stack(nest("clamp(1px, ", "5px", ", 3px)", 100)), Some(3.0));
    // Each level a sum with the function distributed over it.
    let got = resolve_on_small_stack(nest("calc(1px + min(1px, ", "2px", "))", 50));
    // Every level is 1px + min(1px, >= 1px) = 2px.
    assert!(matches!(got, None | Some(2.0)), "{got:?}");
}

/// Parse time grows with the length of the value, not with 2^depth: each
/// nested math function is read once, valid or not. The bound is loose
/// (a debug build on a busy machine); a value read twice per level takes
/// seconds at depth 25.
#[test]
fn nested_math_functions_parse_in_linear_time() {
    let nest = |open: &str, inner: &str, close: &str, n: usize| {
        format!("{}{inner}{}", open.repeat(n), close.repeat(n))
    };
    let cases = [
        // Invalid at the innermost level (a unit times a unit).
        (nest("min(", "1px * 2px", ")", 25), false),
        (nest("max(1px, ", "1px * 2px", ")", 25), false),
        (nest("calc(1px + ", "1px * 2px", ")", 25), false),
        (nest("clamp(1px, ", "1px * 2px", ", 3px)", 25), false),
        (nest("min(1px, calc(", "1px * 2px", "))", 25), false),
        // Valid, at Chrome 148's nesting limit.
        (nest("min(", "1px", ")", 100), true),
        (nest("calc(1px + ", "1px", ")", 99), true),
        (nest("clamp(1px, ", "2px", ", 3px)", 100), true),
        (nest("min(1px, calc(", "2px", "))", 50), true),
    ];
    for (value, valid) in cases {
        let shown = value.chars().take(40).collect::<String>();
        let (parsed, took) = std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || {
                let start = std::time::Instant::now();
                let parsed = parse_length(&value).is_some();
                (parsed, start.elapsed())
            })
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(parsed, valid, "{shown}...");
        assert!(took.as_millis() < 250, "{shown}... took {took:?}");
    }
}
