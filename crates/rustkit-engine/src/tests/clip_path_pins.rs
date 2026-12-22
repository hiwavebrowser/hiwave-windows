use super::*;
use rustkit_layout::{Dimensions, DisplayList, Rect};

fn engine() -> Engine {
    Engine::new(EngineConfig::default()).expect("engine")
}

fn dl(e: &Engine, html: &str) -> Vec<String> {
    let d = Document::parse_html(html).expect("parse");
    let mut root = e.build_layout_from_document(&d, &[]);
    let mut cb = Dimensions::default();
    // Height 0: a block is placed below its containing block's
    // content, so this puts the page at y = 0.
    cb.content = Rect::new(0.0, 0.0, 800.0, 0.0);
    root.layout(&cb);
    DisplayList::build(&root)
        .commands
        .iter()
        .map(|c| format!("{c:?}"))
        .collect()
}

/// Open clips at each command: +1 at a push, -1 at a pop.
fn depth_at(lines: &[String], at: usize) -> i32 {
    lines[..at].iter().fold(0, |d, c| {
        if c.starts_with("PushClip") {
            d + 1
        } else if c.starts_with("PopClip") {
            d - 1
        } else {
            d
        }
    })
}

#[test]
fn clip_path_basic_shapes_clip_the_box_and_its_descendants() {
    let e = engine();
    // A 140px border box at the origin: 20px red border, green content.
    let page = |style: &str, inner: &str| {
        dl(&e, &format!(
            r#"<!DOCTYPE html><html><body style="margin:0"><div style="width:100px;height:100px;border:20px solid red;background:green;{style}">{inner}</div></body></html>"#
        ))
    };
    let cases: [(&str, &str, &str, Option<&str>); 12] = [
        // polygon(): an axis-aligned rectangle is a rect clip; any other shape
        // clips to its outline (C8b), whose bounding box here is the whole
        // border box; a polygon with no area (eBay's visually-hidden
        // `polygon(0 0,0 0)`) clips everything.
        ("clip-path:polygon(20px 20px, 120px 20px, 120px 120px, 20px 120px)", "PushClip(", "x: 20.0, y: 20.0, width: 100.0, height: 100.0", None),
        ("clip-path:polygon(0 0, 100% 0, 0 100%)", "PushClipPath", "x: 0.0, y: 0.0, width: 140.0, height: 140.0", None),
        ("clip-path:polygon(0 0, 0 0)", "PushClip(", "x: 0.0, y: 0.0, width: 0.0, height: 0.0", None),
        ("clip-path:inset(20px)", "PushClip(", "x: 20.0, y: 20.0, width: 100.0, height: 100.0", None),
        ("clip-path:circle(50px)", "PushClipRounded", "x: 20.0, y: 20.0, width: 100.0, height: 100.0", Some("CornerRadius { h: 50.0, v: 50.0 }")),
        ("clip-path:ellipse(50px 30px at 50% 50%)", "PushClipRounded", "x: 20.0, y: 40.0, width: 100.0, height: 60.0", Some("CornerRadius { h: 50.0, v: 30.0 }")),
        ("-webkit-clip-path:inset(20px round 10px)", "PushClipRounded", "x: 20.0, y: 20.0, width: 100.0, height: 100.0", Some("CornerRadius { h: 10.0, v: 10.0 }")),
        // closest-side from (90, 90) in the content box is 30px.
        ("clip-path:circle(closest-side at 70px 70px) content-box", "PushClipRounded", "x: 60.0, y: 60.0, width: 60.0, height: 60.0", Some("CornerRadius { h: 30.0, v: 30.0 }")),
        // padding-box reference: 20px border shrinks the box to 100×100 at (20,20);
        // inset(10px 20px) → top/bottom 10, left/right 20 → 60×80 at (40,30).
        ("clip-path:inset(10px 20px) padding-box", "PushClip(", "x: 40.0, y: 30.0, width: 60.0, height: 80.0", None),
        // margin-box with zero margin equals the border box; 4-value inset.
        ("clip-path:inset(10px 20px 30px 40px) margin-box", "PushClip(", "x: 40.0, y: 10.0, width: 80.0, height: 100.0", None),
        // farthest-side from (70, 70) in the 100×100 content box is max(70,30)=70 → 140×140 at (20,20).
        ("clip-path:circle(farthest-side at 70px 70px) content-box", "PushClipRounded", "x: 20.0, y: 20.0, width: 140.0, height: 140.0", Some("CornerRadius { h: 70.0, v: 70.0 }")),
        // `round` with `/` vertical radii: 8px horizontal, 4px vertical.
        ("clip-path:inset(20px round 8px / 4px)", "PushClipRounded", "x: 20.0, y: 20.0, width: 100.0, height: 100.0", Some("CornerRadius { h: 8.0, v: 4.0 }")),
    ];
    for (style, kind, rect, corner) in cases {
        let lines = page(style, "");
        let all = lines.join("\n");
        let push = lines
            .iter()
            .position(|c| c.starts_with("PushClip"))
            .unwrap_or_else(|| panic!("`{style}` opened no clip:\n{all}"));
        assert!(lines[push].starts_with(kind), "`{style}`: {}", lines[push]);
        assert!(lines[push].contains(rect), "`{style}`: {}", lines[push]);
        if let Some(corner) = corner {
            assert_eq!(lines[push].matches(corner).count(), 4, "`{style}`: {}", lines[push]);
        }
        // The box's own background and border paint inside the clip
        // (only the page's canvas fill comes before it).
        let painted: Vec<usize> = lines
            .iter()
            .enumerate()
            .skip(push)
            .filter(|(_, c)| !c.starts_with("PushClip") && !c.starts_with("PopClip"))
            .map(|(i, _)| i)
            .collect();
        assert!(painted.len() >= 2, "background and border:\n{all}");
        assert!(
            lines[push + 1..].iter().any(|c| c.contains("r: 255, g: 0, b: 0")),
            "`{style}`: the red border is painted inside the clip:\n{all}"
        );
        for i in painted {
            assert!(depth_at(&lines, i) >= 1, "`{style}` paints `{}` unclipped:\n{all}", lines[i]);
        }
    }

    // An absolutely positioned child is clipped too.
    let lines = page(
        "-webkit-clip-path:inset(20px round 10px);position:relative",
        r#"<i style="position:absolute;left:-20px;top:-20px;width:140px;height:20px;background:red"></i>"#,
    );
    let all = lines.join("\n");
    let child = lines
        .iter()
        .position(|c| c.contains("width: 140.0, height: 20.0"))
        .unwrap_or_else(|| panic!("no child paint:\n{all}"));
    assert!(depth_at(&lines, child) >= 1, "the absolute child escaped the clip:\n{all}");

    // `path()` clips to its outline (C8b; `clip_path_shape_tests`).
    let lines = page("clip-path:path('M0 0H10V10Z')", "");
    assert!(
        lines.iter().any(|c| c.starts_with("PushClipPath")
            && c.contains("x: 0.0, y: 0.0, width: 10.0, height: 10.0")),
        "{}",
        lines.join("\n")
    );

    // `none` paints as before.
    for style in ["clip-path:none", ""] {
        let lines = page(style, "");
        assert!(
            !lines.iter().any(|c| c.starts_with("PushClip")),
            "`{style}`:\n{}",
            lines.join("\n")
        );
    }
}

/// `rect()` and `xywh()` (css-shapes-1 §3.1), both `inset()` rectangles
/// written from the reference box's top and left edges. They had no arm,
/// so the box painted unclipped (WPT clip-path-rect-002, clip-path-xywh-001).
/// Chrome for Testing 148, the same 140px border box at the origin: the
/// painted bounds of each style are the rect pinned here; `rect(10px
/// 20px 90px 100px)` (right left of left) paints nothing; the `round`
/// forms leave the box's corner pixel white.
#[test]
fn clip_path_rect_and_xywh_clip_to_their_rectangle() {
    let e = engine();
    let page = |style: &str| {
        dl(&e, &format!(
            r#"<!DOCTYPE html><html><body style="margin:0"><div style="width:100px;height:100px;border:20px solid red;background:green;{style}"></div></body></html>"#
        ))
    };
    let cases: [(&str, &str, &str, Option<&str>); 8] = [
        ("clip-path:rect(10px 100px 90px 20px)", "PushClip(", "x: 20.0, y: 10.0, width: 80.0, height: 80.0", None),
        // `auto` is the reference box's own edge: top/left 0%, right/bottom 100%.
        ("clip-path:rect(auto auto 50% 25%)", "PushClip(", "x: 35.0, y: 0.0, width: 105.0, height: 70.0", None),
        ("-webkit-clip-path:rect(10px 100px 90px 20px) content-box", "PushClip(", "x: 40.0, y: 30.0, width: 80.0, height: 80.0", None),
        // A right edge left of the left edge is the left edge: nothing shows.
        ("clip-path:rect(10px 20px 90px 100px)", "PushClip(", "width: 0.0, height: 80.0", None),
        ("clip-path:rect(0 100% 100% 0 round 20px / 10px)", "PushClipRounded", "x: 0.0, y: 0.0, width: 140.0, height: 140.0", Some("CornerRadius { h: 20.0, v: 10.0 }")),
        ("clip-path:xywh(10px 20px 50% 30px)", "PushClip(", "x: 10.0, y: 20.0, width: 70.0, height: 30.0", None),
        ("clip-path:xywh(-10px -10px 200px 200px)", "PushClip(", "x: -10.0, y: -10.0, width: 200.0, height: 200.0", None),
        ("clip-path:xywh(0 0 100% 100% round 10px)", "PushClipRounded", "x: 0.0, y: 0.0, width: 140.0, height: 140.0", Some("CornerRadius { h: 10.0, v: 10.0 }")),
    ];
    for (style, kind, rect, corner) in cases {
        let lines = page(style);
        let all = lines.join("\n");
        let push = lines
            .iter()
            .position(|c| c.starts_with("PushClip"))
            .unwrap_or_else(|| panic!("`{style}` opened no clip:\n{all}"));
        assert!(lines[push].starts_with(kind), "`{style}`: {}", lines[push]);
        assert!(lines[push].contains(rect), "`{style}`: {}", lines[push]);
        if let Some(corner) = corner {
            assert_eq!(lines[push].matches(corner).count(), 4, "`{style}`: {}", lines[push]);
        }
        for (i, c) in lines.iter().enumerate().skip(push + 1) {
            if !c.starts_with("PushClip") && !c.starts_with("PopClip") {
                assert!(depth_at(&lines, i) >= 1, "`{style}` paints `{c}` unclipped:\n{all}");
            }
        }
    }
    // A malformed one is ignored, as Chrome ignores the declaration.
    for style in ["clip-path:rect(10px 20px)", "clip-path:xywh(10px 20px 30px)", "clip-path:xywh(0 0 -1px 10px)"] {
        let lines = page(style);
        assert!(!lines.iter().any(|c| c.starts_with("PushClip")), "`{style}`:\n{}", lines.join("\n"));
    }
}

/// `round <percent>` in `inset()` / `rect()` / `xywh()` resolves against
/// the reference box, like the offsets, not against the inset rectangle
/// (css-shapes-1 §3.1; WPT clip-path-inset-round-percent, 66 px off).
/// The radii were taken of the inset rect, so `inset(80% 0 0 round 8%)`
/// on a 100px box rounded 8px by 1.6px. Chrome for Testing 148 paints
/// `inset(80% 0 0 round 8%)` on 100x100 exactly as `inset(80px 0 0
/// round 8px)`, and `inset(50% 0 0 round 10%)` on 200x100 exactly as
/// `inset(50px 0 0 round 20px / 10px)` (172 px away from `20px / 5px`);
/// the `/ 20%` and `xywh()` rows match their px forms there too (0 px).
#[test]
fn clip_path_inset_round_percent_resolves_against_the_reference_box() {
    let e = engine();
    let page = |size: &str, style: &str| {
        dl(&e, &format!(
            r#"<!DOCTYPE html><html><body style="margin:0"><div style="{size};background:green;{style}"></div></body></html>"#
        ))
    };
    let cases = [
        ("width:100px;height:100px", "clip-path:inset(80% 0 0 round 8%)", "x: 0.0, y: 80.0, width: 100.0, height: 20.0", "CornerRadius { h: 8.0, v: 8.0 }"),
        ("width:200px;height:100px", "clip-path:inset(50% 0 0 round 10%)", "x: 0.0, y: 50.0, width: 200.0, height: 50.0", "CornerRadius { h: 20.0, v: 10.0 }"),
        ("width:200px;height:100px", "clip-path:inset(50% 0 0 round 10% / 20%)", "x: 0.0, y: 50.0, width: 200.0, height: 50.0", "CornerRadius { h: 20.0, v: 20.0 }"),
        ("width:200px;height:100px", "clip-path:xywh(0 50% 100% 50% round 10%)", "x: 0.0, y: 50.0, width: 200.0, height: 50.0", "CornerRadius { h: 20.0, v: 10.0 }"),
    ];
    for (size, style, rect, corner) in cases {
        let lines = page(size, style);
        let all = lines.join("\n");
        let push = lines
            .iter()
            .position(|c| c.starts_with("PushClipRounded"))
            .unwrap_or_else(|| panic!("`{style}` opened no rounded clip:\n{all}"));
        assert!(lines[push].contains(rect), "`{style}`: {}", lines[push]);
        assert_eq!(lines[push].matches(corner).count(), 4, "`{style}`: {}", lines[push]);
    }
}

/// `clip-path` on a non-replaced inline (WPT clip-path-reference-box-004,
/// clip-path-inline-006). Only block, image and form-control boxes read
/// it, so an inline painted unclipped. RustKit's inline is one box at its
/// first line fragment; Chrome for Testing 148 clips a wrapped inline to
/// that first fragment too: `<span style="clip-path:inset(0)">XXX XXX</span>`
/// in a 50px `font:20px/40px monospace` block paints 36x23 at (0,8), the
/// first line only (1656 px green without the clip, 828 with it), and
/// `inset(0 10px)` on a one-line inline with 10px side padding paints the
/// 36px text and none of the padding.
#[test]
fn clip_path_clips_an_inline_box_and_its_text() {
    let e = engine();
    let lines = dl(
        &e,
        r#"<!DOCTYPE html><html><body style="margin:0"><div style="width:50px;font:20px/40px monospace"><span style="background:green;color:green;clip-path:inset(0)">XXX XXX</span></div></body></html>"#,
    );
    let all = lines.join("\n");
    // Font-independent: the clip is read against the inline's own
    // background rect, not against one platform's monospace metrics.
    let num = |line: &str, key: &str| -> f32 {
        line.split(&format!("{key}: "))
            .nth(1)
            .and_then(|s| s.split(|c: char| c != '.' && c != '-' && !c.is_ascii_digit()).next())
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| panic!("no {key} in {line}"))
    };
    let near = |a: f32, b: f32| (a - b).abs() < 0.01;
    let push = lines
        .iter()
        .position(|c| c.starts_with("PushClip"))
        .unwrap_or_else(|| panic!("the inline opened no clip:\n{all}"));
    let clip = &lines[push];
    let bg = lines
        .iter()
        .find(|c| c.starts_with("SolidColor(Color { r: 0, g: 128"))
        .unwrap_or_else(|| panic!("no background:\n{all}"));
    // `inset(0)` is the inline's border box at its first fragment: one
    // line tall, so the second line's text is outside it.
    for key in ["x", "y", "width", "height"] {
        assert!(near(num(clip, key), num(bg, key)), "{key}: {clip}\n{bg}");
    }
    let height = num(clip, "height");
    assert!(height > 0.0 && height <= 40.0, "first fragment only: {clip}");
    let texts: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, c)| c.starts_with("Text"))
        .map(|(i, _)| i)
        .collect();
    assert!(!texts.is_empty(), "no text:\n{all}");
    for i in texts {
        assert!(depth_at(&lines, i) >= 1, "text paints unclipped:\n{all}");
    }

    // A one-line inline: `inset(0 10px)` takes the side padding away.
    let lines = dl(
        &e,
        r#"<!DOCTYPE html><html><body style="margin:0"><div style="font:20px/40px monospace">ab <span style="background:green;padding:0 10px;clip-path:inset(0 10px)">XXX</span></div></body></html>"#,
    );
    let all = lines.join("\n");
    let push = lines
        .iter()
        .position(|c| c.starts_with("PushClip"))
        .unwrap_or_else(|| panic!("the inline opened no clip:\n{all}"));
    let bg = lines
        .iter()
        .position(|c| c.starts_with("SolidColor(Color { r: 0, g: 128"))
        .unwrap_or_else(|| panic!("no background:\n{all}"));
    let (clip, bg_line) = (&lines[push], &lines[bg]);
    assert!(near(num(clip, "x"), num(bg_line, "x") + 10.0), "{clip}\n{bg_line}");
    assert!(near(num(clip, "width"), num(bg_line, "width") - 20.0), "{clip}\n{bg_line}");
    assert!(bg > push && depth_at(&lines, bg) >= 1, "background unclipped:\n{all}");
}

/// `margin-box` on an inline includes its vertical margins, which take
/// no space in the line (WPT clip-path-inline-004: `circle(25%)
/// margin-box` on a 100px Ahem `X` with `margin: 50px` is the 50px
/// circle `circle(50%)` cuts from the border box; Chrome for Testing
/// 148 paints the two pages the same, 7716 green px each). RustKit
/// lays an inline out with its vertical margins at zero, so its margin
/// box was only the horizontal margins wider than the border box.
#[test]
fn clip_path_margin_box_on_an_inline_includes_its_vertical_margins() {
    let e = engine();
    let lines = dl(
        &e,
        r#"<!DOCTYPE html><html><body style="margin:0"><div style="font:20px/40px monospace;padding:50px">ab <span style="background:green;margin:20px 10px;clip-path:inset(0) margin-box">XXX</span></div></body></html>"#,
    );
    let all = lines.join("\n");
    let num = |line: &str, key: &str| -> f32 {
        line.split(&format!("{key}: "))
            .nth(1)
            .and_then(|s| s.split(|c: char| c != '.' && c != '-' && !c.is_ascii_digit()).next())
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| panic!("no {key} in {line}"))
    };
    let bg = lines
        .iter()
        .find(|c| c.starts_with("SolidColor(Color { r: 0, g: 128"))
        .unwrap_or_else(|| panic!("no background:\n{all}"));
    let clip = lines
        .iter()
        .find(|c| c.starts_with("PushClip"))
        .unwrap_or_else(|| panic!("no clip:\n{all}"));
    assert!((num(clip, "x") - (num(bg, "x") - 10.0)).abs() < 0.01, "{clip}\n{bg}");
    assert!((num(clip, "width") - (num(bg, "width") + 20.0)).abs() < 0.01, "{clip}\n{bg}");
    assert!((num(clip, "y") - (num(bg, "y") - 20.0)).abs() < 0.01, "{clip}\n{bg}");
    assert!((num(clip, "height") - (num(bg, "height") + 40.0)).abs() < 0.01, "{clip}\n{bg}");
}

/// `fill-box`, `stroke-box` and `view-box` on an HTML box (css-masking-1
/// §8.1, WPT clip-path-polygon-010/012): the content box and the border
/// box. A `<geometry-box>` alone clips to that box. All of them were
/// unknown keywords, so the box painted unclipped. Chrome for Testing 148
/// on the 140px border box: the painted bounds are the rects pinned here.
#[test]
fn clip_path_svg_reference_boxes_and_a_lone_box_clip_on_an_html_box() {
    let e = engine();
    let page = |style: &str| {
        dl(&e, &format!(
            r#"<!DOCTYPE html><html><body style="margin:0"><div style="width:100px;height:100px;border:20px solid red;background:green;{style}"></div></body></html>"#
        ))
    };
    let cases: [(&str, &str, &str, Option<&str>); 7] = [
        ("clip-path:inset(10px) fill-box", "PushClip(", "x: 30.0, y: 30.0, width: 80.0, height: 80.0", None),
        ("clip-path:inset(10px) stroke-box", "PushClip(", "x: 10.0, y: 10.0, width: 120.0, height: 120.0", None),
        ("clip-path:view-box inset(10px)", "PushClip(", "x: 10.0, y: 10.0, width: 120.0, height: 120.0", None),
        ("clip-path:polygon(0 0, 100% 0, 100% 100%, 0 100%) view-box", "PushClip(", "x: 0.0, y: 0.0, width: 140.0, height: 140.0", None),
        ("clip-path:circle(50%) fill-box", "PushClipRounded", "x: 20.0, y: 20.0, width: 100.0, height: 100.0", Some("CornerRadius { h: 50.0, v: 50.0 }")),
        ("clip-path:fill-box", "PushClip(", "x: 20.0, y: 20.0, width: 100.0, height: 100.0", None),
        ("clip-path:stroke-box", "PushClip(", "x: 0.0, y: 0.0, width: 140.0, height: 140.0", None),
    ];
    for (style, kind, rect, corner) in cases {
        let lines = page(style);
        let all = lines.join("\n");
        let push = lines
            .iter()
            .position(|c| c.starts_with("PushClip"))
            .unwrap_or_else(|| panic!("`{style}` opened no clip:\n{all}"));
        assert!(lines[push].starts_with(kind), "`{style}`: {}", lines[push]);
        assert!(lines[push].contains(rect), "`{style}`: {}", lines[push]);
        if let Some(corner) = corner {
            assert_eq!(lines[push].matches(corner).count(), 4, "`{style}`: {}", lines[push]);
        }
        for (i, c) in lines.iter().enumerate().skip(push + 1) {
            if !c.starts_with("PushClip") && !c.starts_with("PopClip") {
                assert!(depth_at(&lines, i) >= 1, "`{style}` paints `{c}` unclipped:\n{all}");
            }
        }
    }
    // Two boxes, or a word that is not one, is invalid: no clip.
    for style in ["clip-path:fill-box stroke-box", "clip-path:inset(10px) bogus-box"] {
        let lines = page(style);
        assert!(!lines.iter().any(|c| c.starts_with("PushClip")), "`{style}`:\n{}", lines.join("\n"));
    }
}
