//! A click lands on what is drawn under it: a transformed box where it
//! is painted, and a fixed box wherever the window puts it, even
//! outside its fixed ancestor's box (consent dialogs, 2026-10-21).
use super::*;
use rustkit_css::{TransformList, TransformOp};

fn boxed(node: usize, x: f32, y: f32, w: f32, h: f32) -> LayoutBox {
    let mut b = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    b.dimensions.content = Rect::new(x, y, w, h);
    b.node_id = Some(node);
    b
}

fn page() -> LayoutBox {
    boxed(1, 0.0, 0.0, 800.0, 600.0)
}

#[test]
fn a_translated_box_is_hit_where_it_is_painted() {
    // `top: 50%; left: 50%; transform: translate(-50%, -50%)`.
    let mut root = page();
    let mut dialog = boxed(2, 400.0, 300.0, 400.0, 200.0);
    dialog.position = Position::Fixed;
    dialog.style.transform = TransformList {
        ops: vec![TransformOp::Translate(Length::Percent(-50.0), Length::Percent(-50.0))],
    };
    dialog.children.push(boxed(3, 420.0, 440.0, 120.0, 40.0));
    root.children.push(dialog);

    let at = |x, y| root.hit_test_scrolled(x, y, (0.0, 0.0)).and_then(|h| h.node_id);
    // The button is painted at (220, 340)..(340, 380).
    assert_eq!(at(280.0, 360.0), Some(3));
    // Where it is laid out, nothing of the dialog is drawn.
    assert_eq!(at(480.0, 460.0), Some(1));
    // The same with the paths the engine keeps.
    let held = root.held_fixed_paths();
    assert_eq!(
        root.hit_test_scrolled_with(280.0, 360.0, (0.0, 0.0), &held).and_then(|h| h.node_id),
        Some(3)
    );
}

#[test]
fn hit_test_all_finds_a_translated_box_where_it_is_painted() {
    let mut root = page();
    let mut moved = boxed(2, 400.0, 300.0, 100.0, 100.0);
    moved.style.transform = TransformList {
        ops: vec![TransformOp::Translate(Length::Px(-300.0), Length::Px(-200.0))],
    };
    root.children.push(moved);
    let nodes = |x, y| root.hit_test_all(x, y).iter().map(|h| h.node_id).collect::<Vec<_>>();
    assert_eq!(nodes(150.0, 150.0), vec![Some(1), Some(2)]);
    assert_eq!(nodes(450.0, 350.0), vec![Some(1)]);
}

/// R1 MED 3: a copy of a layout must not inherit its hit marks. The
/// engine answers a forced read from a clone of the painted tree and
/// then moves boxes on it (an animation frame); a mark that said
/// "nothing under this box reaches outside it" before the move would
/// stop the walk at the parent.
#[test]
fn a_copy_of_a_layout_makes_its_own_hit_marks() {
    let mut root = page();
    let mut parent = boxed(2, 0.0, 0.0, 100.0, 100.0);
    parent.children.push(boxed(3, 10.0, 10.0, 50.0, 50.0));
    root.children.push(parent);
    // Marks the painted tree: nothing reaches outside the parent.
    assert_eq!(root.hit_test(20.0, 20.0).and_then(|h| h.node_id), Some(3));
    let mut copy = root.clone();
    copy.children[0].children[0].dimensions.content.x += 300.0;
    assert_eq!(
        copy.hit_test(320.0, 20.0).and_then(|h| h.node_id),
        Some(3),
        "the moved box is hit where the copy has it"
    );
}

#[test]
fn a_box_scaled_to_nothing_is_not_hit() {
    let mut root = page();
    let mut gone = boxed(2, 0.0, 0.0, 200.0, 200.0);
    gone.style.transform = TransformList { ops: vec![TransformOp::Scale(0.0, 0.0)] };
    root.children.push(gone);
    assert_eq!(root.hit_test(50.0, 50.0).and_then(|h| h.node_id), Some(1));
}

#[test]
fn a_fixed_box_in_a_zero_size_fixed_box_is_hit() {
    let mut root = page();
    let mut container = boxed(2, 0.0, 100.0, 0.0, 0.0);
    container.position = Position::Fixed;
    container.z_index = 10;
    let mut overlay = boxed(3, 0.0, 0.0, 800.0, 600.0);
    overlay.position = Position::Fixed;
    overlay.children.push(boxed(4, 300.0, 280.0, 120.0, 40.0));
    container.children.push(overlay);
    // Page content under the overlay, painted before it.
    root.children.push(boxed(5, 0.0, 0.0, 800.0, 600.0));
    root.children.push(container);

    let held = root.held_fixed_paths();
    assert_eq!(held, vec![vec![1], vec![1, 0]]);
    for hit in [
        root.hit_test_scrolled(350.0, 300.0, (0.0, 200.0)),
        root.hit_test_scrolled_with(350.0, 300.0, (0.0, 200.0), &held),
    ] {
        let hit = hit.expect("a hit");
        assert_eq!(hit.node_id, Some(4));
        assert!(hit.viewport_fixed);
        // Its path runs through the overlay and the container.
        assert_eq!(hit.ancestors.len(), 3);
    }
    // Elsewhere on the overlay: the overlay, not the page under it.
    assert_eq!(root.hit_test_scrolled(10.0, 10.0, (0.0, 0.0)).and_then(|h| h.node_id), Some(3));
}
