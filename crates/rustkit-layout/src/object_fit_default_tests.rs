use super::*;

/// CSS Images 3 §5.5: the initial value of `object-fit` is `fill`.
///
/// #125 fixed the ComputedStyle initial value and the layout keyword
/// fallback but MISSED the `#[default]` on the enum itself, in two
/// crates (Prometheus caught it in the #110 tip R1). Same bug, four
/// sites, and a partial fix is the more dangerous state: the visible
/// path looks right while any code that goes through `Default` still
/// letterboxes. This pins the enum default so the two can never drift.
#[test]
fn object_fit_derived_default_is_fill_not_contain() {
    assert_eq!(ObjectFit::default(), ObjectFit::Fill);
}
