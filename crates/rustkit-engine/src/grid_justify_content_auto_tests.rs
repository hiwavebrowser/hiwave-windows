//! GRID-JUSTIFY-AUTO-STRETCH: auto tracks stretch to fill a grid's free space only under
//! `justify-content` / `align-content` `normal` or `stretch` (CSS Grid 1 §12.8 "Stretch auto
//! Tracks"). Under `start`, `center`, `end` or a distribution value they keep their content
//! size. Chrome 148.0.7778.216 on these pages (800 x 600): see each case.

use super::*;

fn lefts_widths(css: &str, items: &str) -> String {
    let html = format!("<style>body{{margin:0}}#g{{display:grid;column-gap:10px;width:500px;{css}}}#g>div{{height:5px}}</style><div id=g>{items}</div>");
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine.create_headless_view(Bounds::new(0, 0, 800, 600)).expect("headless view");
    engine.load_html(id, &html).expect("load_html");
    let value = engine
        .execute_script(
            id,
            "Array.prototype.map.call(document.querySelectorAll('#g>div'), function (d) { var r = d.getBoundingClientRect(); return Math.round(r.left) + ':' + Math.round(r.width); }).join(' ')",
        )
        .expect("script");
    value.strip_prefix("String(\"").and_then(|v| v.strip_suffix("\")")).unwrap_or(&value).to_string()
}

const ITEMS: &str = "<div><div style=\"width:100px\"></div></div><div><div style=\"width:140px\"></div></div><div><div style=\"width:40px\"></div></div>";

#[test]
fn auto_tracks_stretch_under_normal_and_stretch() {
    assert_eq!(lefts_widths("grid-template-columns:100px auto auto", ITEMS), "0:100 110:240 360:140");
    assert_eq!(lefts_widths("grid-template-columns:100px auto auto;justify-content:stretch", ITEMS), "0:100 110:240 360:140");
}

#[test]
fn auto_tracks_keep_their_content_size_under_start_center_end_and_distribution() {
    for (value, chrome) in [
        ("start", "0:100 110:140 260:40"),
        ("center", "100:100 210:140 360:40"),
        ("end", "200:100 310:140 460:40"),
        ("space-between", "0:100 210:140 460:40"),
    ] {
        assert_eq!(
            lefts_widths(&format!("grid-template-columns:100px auto auto;justify-content:{value}"), ITEMS),
            chrome,
            "justify-content: {value}"
        );
    }
}

/// Unstretched, an auto column still grows toward its items' max-content (css-grid-1 §12.6
/// maximize tracks): an auto-width item contributes its min-content to the base size, and the
/// growth up to max-content came only from the stretch. Items are runs of inline-blocks at
/// font-size 0 (min-content one block, max-content the run). The `width: 100%` item is
/// cargurus's "Sell your car" card (`place-content: center`), which wrapped every word.
/// Chrome 148.0.7778.216: tools/parity_oracle/grid_justify_content_auto_log.mjs,
/// docs/diagnostics/2026-12-09/grid_justify_content_auto_cft148.json.
#[test]
fn unstretched_auto_tracks_grow_to_their_items_max_content() {
    let run = |w: u32, n: usize| vec![format!("<span style=\"display:inline-block;width:{w}px;height:5px\"></span>"); n].join(" ");
    let two = format!("<div>{}</div>", run(60, 2));
    for (label, css, items, chrome) in [
        ("one auto column, center", "font-size:0;justify-content:center", two.clone(), "190:120"),
        (
            "item width 100%",
            "font-size:0;place-content:center",
            format!("<div style=\"width:100%\">{}</div>", run(60, 2)),
            "190:120",
        ),
        (
            "100px auto auto, start",
            "font-size:0;grid-template-columns:100px auto auto;justify-content:start",
            format!("<div>{}</div>{two}<div>{}</div>", run(100, 1), run(60, 3)),
            "0:100 110:120 240:180",
        ),
        (
            "auto auto past the space, start",
            "font-size:0;grid-template-columns:auto auto;justify-content:start",
            format!("<div>{}</div><div>{}</div>", run(100, 4), run(100, 4)),
            "0:245 255:245",
        ),
        (
            "auto auto past the space, normal",
            "font-size:0;grid-template-columns:auto auto",
            format!("<div>{}</div><div>{}</div>", run(100, 4), run(100, 4)),
            "0:245 255:245",
        ),
    ] {
        assert_eq!(lefts_widths(css, &items), chrome, "{label}");
    }
}

/// #1805 R2/R1: a spanning item's max-content raises the growth limits of the auto columns it
/// spans (css-grid-1 §12.5), so an unstretched column under a spanning header still grows to
/// its own items' max-content and the header's. Same runs as above (60px blocks unless noted).
/// Chrome 148.0.7778.216: grid_justify_content_auto_log.mjs.
#[test]
fn unstretched_auto_tracks_under_a_spanning_item_grow_to_max_content() {
    let run = |w: u32, n: usize| vec![format!("<span style=\"display:inline-block;width:{w}px;height:5px\"></span>"); n].join(" ");
    for (label, css, items, chrome) in [
        (
            "centered auto auto under a full-width header",
            "font-size:0;grid-template-columns:auto auto;justify-content:center",
            format!("<div style=\"grid-column:1/-1\">{}</div><div>{}</div><div>{}</div>", run(60, 2), run(60, 3), run(60, 3)),
            "65:370 65:180 255:180",
        ),
        (
            "one span-2 item, start",
            "font-size:0;grid-template-columns:auto auto;justify-content:start",
            format!("<div style=\"grid-column:span 2\">{}</div>", run(60, 6)),
            "0:360",
        ),
        (
            "span-2 beside single-span items, center, auto auto auto",
            "font-size:0;grid-template-columns:auto auto auto;justify-content:center",
            format!(
                "<div style=\"grid-column:span 2\">{}</div><div>{}</div><div>{}</div><div>{}</div>",
                run(60, 5),
                run(60, 2),
                run(60, 3),
                run(60, 2)
            ),
            "30:310 350:120 30:180 220:120",
        ),
    ] {
        assert_eq!(lefts_widths(css, &items), chrome, "{label}");
    }
}

/// #1805 R1: a `justify-content` value the parser does not take is dropped (the default,
/// `normal`, stays), so the auto columns still stretch; `unsafe` prefixes a position; `left` and
/// `right` place as start and end. (`safe center` still starts, CH2.B19b; Chrome 148 centres a
/// fitting group: `100:100 210:140 360:40`, in the receipt.) Chrome 148.0.7778.216: grid_justify_content_auto_log.mjs.
#[test]
fn an_unparsed_justify_content_keeps_the_stretch() {
    for (value, chrome) in [
        ("bogus", "0:100 110:240 360:140"),
        ("revert", "0:100 110:240 360:140"),
        ("unsafe end", "200:100 310:140 460:40"),
        ("left", "0:100 110:140 260:40"),
        ("right", "200:100 310:140 460:40"),
    ] {
        assert_eq!(
            lefts_widths(&format!("grid-template-columns:100px auto auto;justify-content:{value}"), ITEMS),
            chrome,
            "justify-content: {value}"
        );
    }
}
