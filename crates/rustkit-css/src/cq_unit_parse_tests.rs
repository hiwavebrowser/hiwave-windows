//! Container query length units (css-contain-3 §8.1) in `parse_length`.
//!
//! With no query container for an axis a `cq*` unit is the small viewport
//! unit of that axis (§8.1: "the small viewport size"), so outside a build
//! that knows the containers (`set_cq_resolver`) each reads as its `v*`
//! counterpart, alone or in `calc()`. Before, every one of them dropped
//! its declaration.

use crate::{parse_length, CalcSum, Length};

#[test]
fn cq_units_without_a_container_are_viewport_units() {
    assert_eq!(parse_length("20cqw"), Some(Length::Vw(20.0)));
    assert_eq!(parse_length("20cqi"), Some(Length::Vw(20.0)));
    assert_eq!(parse_length("7.5cqh"), Some(Length::Vh(7.5)));
    assert_eq!(parse_length("7.5cqb"), Some(Length::Vh(7.5)));
    assert_eq!(parse_length("3cqmin"), Some(Length::Vmin(3.0)));
    assert_eq!(parse_length("3cqmax"), Some(Length::Vmax(3.0)));
    assert_eq!(parse_length("-2cqw"), Some(Length::Vw(-2.0)));
}

#[test]
fn cq_units_in_calc_without_a_container() {
    let want = Length::Calc(Box::new(CalcSum { px: -20.0, vw: 50.0, ..Default::default() }));
    assert_eq!(parse_length("calc(50cqw - 20px)"), Some(want));
    assert_eq!(parse_length("calc(100cqi / 5)"), Some(Length::Vw(20.0)));
    assert_eq!(parse_length("min(10cqh, 1000px)").is_some(), true);
}

#[test]
fn unknown_cq_like_units_still_fail() {
    assert_eq!(parse_length("1cq"), None);
    assert_eq!(parse_length("1cqx"), None);
    assert_eq!(parse_length("calc(1cqz + 1px)"), None);
}

/// While a build styles an element it installs a resolver; `cq*` units are
/// then px of the size it answers on the unit's axis.
#[test]
fn cq_units_with_a_resolver_are_px_of_the_container() {
    fn sizes(axis: crate::CqAxis) -> Option<f32> {
        Some(match axis {
            crate::CqAxis::Width => 500.0,
            crate::CqAxis::Height => 200.0,
        })
    }
    let previous = crate::set_cq_resolver(Some(sizes));
    assert_eq!(parse_length("20cqw"), Some(Length::Px(100.0)));
    assert_eq!(parse_length("20cqi"), Some(Length::Px(100.0)));
    assert_eq!(parse_length("10cqh"), Some(Length::Px(20.0)));
    assert_eq!(parse_length("10cqb"), Some(Length::Px(20.0)));
    assert_eq!(parse_length("10cqmin"), Some(Length::Px(20.0)));
    assert_eq!(parse_length("10cqmax"), Some(Length::Px(50.0)));
    assert_eq!(parse_length("calc((100cqw - 20px) / 3)"), Some(Length::Px(160.0)));
    let mixed = Length::Calc(Box::new(CalcSum { px: 50.0, percent: 10.0, ..Default::default() }));
    assert_eq!(parse_length("calc(10cqw + 10%)"), Some(mixed));
    crate::set_cq_resolver(previous);
}

#[test]
fn value_scan_finds_cq_units() {
    assert!(crate::value_has_cq_unit("calc((100cqw - 12px) / 5)"));
    assert!(crate::value_has_cq_unit("2.5cqmin"));
    assert!(crate::value_has_cq_unit("1cqb"));
    assert!(!crate::value_has_cq_unit("url(cq.png)"));
    assert!(!crate::value_has_cq_unit("10px"));
}

/// ebay's carousel, its variables substituted: a product scaled by a
/// number-valued sub-expression `(5 - 1)`, which used to drop the value.
#[test]
fn calc_products_scale_by_number_expressions() {
    assert_eq!(parse_length("calc((100px - (5 - 1) * 12px) / 4)"), Some(Length::Px(13.0)));
    assert_eq!(parse_length("calc(12px * (2 + 1))"), Some(Length::Px(36.0)));
    assert_eq!(parse_length("calc(12px * calc(1 / 2))"), Some(Length::Px(6.0)));
    assert_eq!(parse_length("calc(12px * (2 + 1px))"), None);
    assert_eq!(parse_length("calc(12px / (1 - 1))"), None);
    // A deep chain that fails at the bottom stays cheap (one pass a level).
    let deep = format!("calc({}1px{})", "1 * (".repeat(60), ")".repeat(60));
    let _ = parse_length(&deep);
}
