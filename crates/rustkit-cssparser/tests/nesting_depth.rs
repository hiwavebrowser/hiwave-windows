//! The stylesheet parser answers however deeply a sheet nests blocks or `@supports` conditions.
//! Where Chrome for Testing 148.0.7778.216 answers, the answer is Chrome's
//! (`tools/parity_oracle/css_nesting_depth_more_log.mjs`,
//! `docs/diagnostics/2026-12-02/css_nesting_depth/cft148_more.txt`). Each deep case runs on a
//! thread with an 8 MB stack (a main thread's). Runs in `cargo test -p rustkit-cssparser`.

use rustkit_cssparser::parse_stylesheet;

fn rules_on_main_sized_stack(css: String) -> usize {
    std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(move || parse_stylesheet(&css).map(|ast| ast.rules.len()).unwrap_or(0))
        .unwrap()
        .join()
        .unwrap()
}

fn nested_media(n: usize) -> String {
    format!("{}#t {{ color: green }}{}", "@media all { ".repeat(n), " }".repeat(n))
}

fn nested_rules(n: usize) -> String {
    format!("#t {{ {}color: green{} }}", "& { ".repeat(n), " }".repeat(n))
}

fn supports(condition: &str) -> String {
    format!("@supports {condition} {{ #t {{ color: green }} }}")
}

#[test]
fn nested_blocks_at_a_sane_depth_apply_as_in_chrome() {
    // Chrome 148: 1 to 5000 nested @media blocks, and 1 to 1000 nested style rules, apply.
    assert_eq!(rules_on_main_sized_stack(nested_media(50)), 1);
    assert_eq!(rules_on_main_sized_stack(nested_rules(50)), 1);
}

#[test]
fn deeply_nested_blocks_get_an_answer() {
    let _ = rules_on_main_sized_stack(nested_media(100_000));
    let _ = rules_on_main_sized_stack(nested_rules(100_000));
}

#[test]
fn supports_conditions_in_parentheses_decide_as_in_chrome_at_any_depth() {
    // Chrome 148: `(((display: block)))` 10000 deep is true; `not (not (... (display: nonsense)))`
    // is true with one `not` and false with 10000.
    let parens = |n: usize| format!("{}display: block{}", "(".repeat(n), ")".repeat(n));
    assert_eq!(rules_on_main_sized_stack(supports(&parens(10_000))), 1);
    assert_eq!(rules_on_main_sized_stack(supports("not (display: nonsense)")), 1);
    let not_chain = |n: usize| format!("not {}(display: nonsense){}", "(not ".repeat(n - 1), ")".repeat(n - 1));
    assert_eq!(rules_on_main_sized_stack(supports(&not_chain(10_000))), 0);
}

#[test]
fn deeply_nested_supports_conditions_get_an_answer() {
    let deep = format!("{}display: block{}", "(".repeat(100_000), ")".repeat(100_000));
    let _ = rules_on_main_sized_stack(supports(&deep));
}
