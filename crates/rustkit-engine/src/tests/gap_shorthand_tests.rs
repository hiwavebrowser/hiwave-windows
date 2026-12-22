use super::*;
use rustkit_css::Length;

#[test]
fn gap_with_two_values_sets_the_row_gap_then_the_column_gap() {
    let e = Engine::new(EngineConfig::default()).expect("engine");
    for property in ["gap", "grid-gap"] {
        let mut style = ComputedStyle::new();
        e.lctx.apply_style_property(&mut style, property, "10px 20px");
        assert_eq!(style.row_gap, Length::Px(10.0), "{property}");
        assert_eq!(style.column_gap, Length::Px(20.0), "{property}");

        let mut style = ComputedStyle::new();
        e.lctx.apply_style_property(&mut style, property, "calc(4px + 6px) 5%");
        assert_eq!(style.row_gap, Length::Px(10.0), "{property}");
        assert_eq!(style.column_gap, Length::Percent(5.0), "{property}");
    }
}

#[test]
fn gap_with_one_value_sets_both_and_a_bad_value_sets_neither() {
    let e = Engine::new(EngineConfig::default()).expect("engine");
    let mut style = ComputedStyle::new();
    e.lctx.apply_style_property(&mut style, "gap", "calc(4px + 6px)");
    assert_eq!(style.row_gap, Length::Px(10.0));
    assert_eq!(style.column_gap, Length::Px(10.0));

    // Three values, or a second value that is no length: the
    // declaration is invalid and changes nothing.
    // A negative length or a bare number other than 0 is invalid in
    // either position (Chromium 141 ignores `gap: -5px 20px` and
    // `gap: 10 20`), and so is the one-value form of either.
    for bad in ["1px 2px 3px", "1px red", "-5px 20px", "10px -1px", "10 20", "-5px", "10"] {
        let mut style = ComputedStyle::new();
        e.lctx.apply_style_property(&mut style, "gap", bad);
        assert_eq!(style.row_gap, ComputedStyle::new().row_gap, "{bad}");
        assert_eq!(style.column_gap, ComputedStyle::new().column_gap, "{bad}");
    }
}
