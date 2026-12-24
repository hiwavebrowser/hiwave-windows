//! CSS Masking 1 §6 at the display-list boundary: the board repro is a
//! 50x50 red box at (8, 8) masked by a data: SVG circle, which Chrome
//! paints as a red circle and RustKit painted as a red square.
use super::*;
use rustkit_css::{BackgroundImage, BackgroundLayer, Mask};

const CIRCLE: &str = "data:image/svg+xml,<svg xmlns=%22http://www.w3.org/2000/svg%22 viewBox=%220 0 10 10%22><circle cx=%225%22 cy=%225%22 r=%225%22/></svg>";

fn xywh(r: Rect) -> (f32, f32, f32, f32) {
    (r.x, r.y, r.width, r.height)
}

fn red() -> Color {
    Color { r: 255, g: 0, b: 0, a: 1.0 }
}

fn masked_box(mask: Mask) -> LayoutBox {
    let mut style = ComputedStyle::new();
    style.background_color = red();
    style.mask = mask;
    let mut b = LayoutBox::new(BoxType::Block, style);
    b.dimensions.content = Rect::new(8.0, 8.0, 50.0, 50.0);
    b
}

fn mask_of(images: Vec<BackgroundImage>) -> Mask {
    Mask { images, ..Default::default() }
}

fn masked_commands(list: &DisplayList) -> Vec<&DisplayCommand> {
    list.commands
        .iter()
        .filter(|c| matches!(c, DisplayCommand::MaskedColor { .. }))
        .collect()
}

fn paints_red_square(list: &DisplayList) -> bool {
    list.commands.iter().any(|c| match c {
        DisplayCommand::SolidColor(color, _) | DisplayCommand::RoundedRect { color, .. } => {
            *color == red()
        }
        _ => false,
    })
}

#[test]
fn a_masked_box_paints_its_background_colour_through_the_mask() {
    let b = masked_box(mask_of(vec![BackgroundImage::Url(CIRCLE.to_string())]));
    let list = DisplayList::build(&b);
    let masked = masked_commands(&list);
    assert_eq!(masked.len(), 1, "{:?}", list.commands);
    match masked[0] {
        DisplayCommand::MaskedColor { color, url, rect, size, position, offset, repeat } => {
            assert_eq!(*color, red());
            assert_eq!(url, CIRCLE);
            assert_eq!(xywh(*rect), (8.0, 8.0, 50.0, 50.0), "border box: mask-origin's initial");
            assert_eq!(*size, BackgroundSize::Auto);
            assert_eq!((*position, *offset), ((0.0, 0.0), (0.0, 0.0)));
            assert_eq!(*repeat, BackgroundRepeat::Repeat);
        }
        _ => unreachable!(),
    }
    assert!(!paints_red_square(&list), "the unmasked square must not paint: {:?}", list.commands);
}

#[test]
fn the_mask_rect_is_the_origin_box_and_its_size_and_position_resolve_there() {
    let mut mask = mask_of(vec![BackgroundImage::Url("i.svg".into())]);
    mask.origins = vec![rustkit_css::BackgroundOrigin::ContentBox];
    mask.clips = vec![rustkit_css::BackgroundClip::ContentBox];
    mask.sizes = vec![rustkit_css::BackgroundSize::Explicit { width: Some(-50.0), height: None }];
    mask.positions = vec![rustkit_css::BackgroundPosition {
        x: rustkit_css::BackgroundPositionValue::Percent(0.5),
        y: rustkit_css::BackgroundPositionValue::Px(3.0),
    }];
    mask.repeats = vec![rustkit_css::BackgroundRepeat::NoRepeat];
    let mut b = masked_box(mask);
    b.dimensions.padding = EdgeSizes { top: 4.0, right: 4.0, bottom: 4.0, left: 4.0 };
    b.dimensions.border = EdgeSizes { top: 1.0, right: 1.0, bottom: 1.0, left: 1.0 };
    let list = DisplayList::build(&b);
    let masked = masked_commands(&list);
    assert_eq!(masked.len(), 1, "{:?}", list.commands);
    let DisplayCommand::MaskedColor { rect, size, position, offset, repeat, .. } = masked[0] else {
        unreachable!()
    };
    assert_eq!(xywh(*rect), (8.0, 8.0, 50.0, 50.0), "the content box");
    let tiles = background_tiles(*rect, size, *position, *offset, *repeat, 10.0, 10.0);
    let tiles: Vec<_> = tiles.into_iter().map(xywh).collect();
    assert_eq!(tiles, vec![(20.5, 11.0, 25.0, 25.0)], "50% wide, centred, 3px down");
}

#[test]
fn a_clip_other_than_the_origin_box_is_pushed_around_the_mask() {
    let mut mask = mask_of(vec![BackgroundImage::Url("i.svg".into())]);
    mask.clips = vec![rustkit_css::BackgroundClip::ContentBox];
    let mut b = masked_box(mask);
    b.dimensions.padding = EdgeSizes { top: 5.0, right: 5.0, bottom: 5.0, left: 5.0 };
    let list = DisplayList::build(&b);
    let at = list
        .commands
        .iter()
        .position(|c| matches!(c, DisplayCommand::MaskedColor { .. }))
        .expect("a MaskedColor");
    assert!(matches!(list.commands[at - 1], DisplayCommand::PushClip(r) if xywh(r) == (8.0, 8.0, 50.0, 50.0)));
    assert!(matches!(list.commands[at + 1], DisplayCommand::PopClip));
}

#[test]
fn mask_layers_paint_bottom_first_and_none_layers_paint_nothing() {
    let b = masked_box(mask_of(vec![
        BackgroundImage::Url("top.svg".into()),
        BackgroundImage::None,
        BackgroundImage::Url("bottom.svg".into()),
    ]));
    let list = DisplayList::build(&b);
    let urls: Vec<&str> = masked_commands(&list)
        .into_iter()
        .map(|c| match c {
            DisplayCommand::MaskedColor { url, .. } => url.as_str(),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(urls, ["bottom.svg", "top.svg"]);
}

#[test]
fn an_unmasked_box_paints_as_before() {
    for mask in [Mask::default(), mask_of(vec![BackgroundImage::None])] {
        let list = DisplayList::build(&masked_box(mask));
        assert!(masked_commands(&list).is_empty());
        assert!(paints_red_square(&list));
    }
}

#[test]
fn a_box_with_a_background_image_is_not_masked_yet() {
    // Only a colour paints through a mask so far: an image under the
    // mask keeps painting unmasked rather than vanishing.
    let mut b = masked_box(mask_of(vec![BackgroundImage::Url("i.svg".into())]));
    b.style.background_layers = vec![BackgroundLayer::from_url("sprite.png".into())];
    let list = DisplayList::build(&b);
    assert!(masked_commands(&list).is_empty());
    assert!(list.commands.iter().any(|c| matches!(c, DisplayCommand::BackgroundImage { .. })));
}

#[test]
fn a_transparent_masked_box_paints_nothing() {
    let mut b = masked_box(mask_of(vec![BackgroundImage::Url("i.svg".into())]));
    b.style.background_color = Color::TRANSPARENT;
    let list = DisplayList::build(&b);
    assert!(masked_commands(&list).is_empty());
    assert!(!paints_red_square(&list));
}

#[test]
fn tinting_recolours_a_vector_mask_and_keeps_its_alpha_as_coverage() {
    let half_black = Color { r: 0, g: 0, b: 0, a: 0.5 };
    let mut cmds = vec![
        DisplayCommand::PushClip(Rect::new(0.0, 0.0, 10.0, 10.0)),
        DisplayCommand::FillCircle { cx: 5.0, cy: 5.0, radius: 5.0, color: Color::BLACK },
        DisplayCommand::FillPolygon { points: vec![(0.0, 0.0), (1.0, 0.0), (0.0, 1.0)], color: half_black },
        DisplayCommand::StrokeRect { rect: Rect::new(0.0, 0.0, 2.0, 2.0), color: Color::WHITE, width: 1.0 },
        DisplayCommand::PopClip,
    ];
    let colour = Color { r: 10, g: 20, b: 30, a: 0.8 };
    tint_mask_commands(&mut cmds, colour);
    let colours: Vec<Color> = cmds
        .iter()
        .filter_map(|c| match c {
            DisplayCommand::FillCircle { color, .. }
            | DisplayCommand::FillPolygon { color, .. }
            | DisplayCommand::StrokeRect { color, .. } => Some(*color),
            _ => None,
        })
        .collect();
    assert_eq!(
        colours,
        vec![
            colour,
            Color { a: 0.4, ..colour },
            colour,
        ]
    );
    assert!(matches!(cmds[0], DisplayCommand::PushClip(_)));
}
