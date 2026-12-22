//! WEBFONT-UNICODE-RANGE: a family served as Google-Fonts-style subsets
//! (one `@font-face` per script, each with its own `unicode-range`,
//! cyrillic-ext declared first) is shaped and painted, for Latin text, in
//! the face whose range covers it, as Chrome does.
//!
//! The registry dropped `unicode-range` and picked by weight alone, so the
//! first declared subset won: a face holding none of the page's Latin
//! letters, and every Latin character fell back off the page's font. In a
//! text field the caret was measured in that wrong face (CARET-ONE-RUN,
//! ZeuzGb's cause A on youtube and x).
//!
//! The faces here are two files that look nothing alike: Noto Sans (the
//! subset declared first, cyrillic-ext) and Ahem (latin: every glyph a
//! solid em square). Pinned Chrome 148 lays "XXXX" at 20px out 80px wide in
//! Ahem at weight 400, 700 and 600 (this page has a latin face at both weights).

use super::*;
use crate::script_net_tests::{serve_byte_routes, Server};
use rustkit_layout::DisplayCommand;

const AHEM: &[u8] = include_bytes!("../../../rustkit-text/tests/fixtures/Ahem.ttf");
const NOTO: &[u8] = include_bytes!("../../../../baselines/common/fonts/NotoSans-Regular.ttf");
const NOTO_BOLD: &[u8] = include_bytes!("../../../../baselines/common/fonts/NotoSans-Bold.ttf");

/// The subsets in Google Fonts' order (cyrillic-ext first, latin last) for
/// each weight, and one line of Latin text per weight asked for.
const PAGE: &str = r#"<!doctype html><html><head><style>
@font-face { font-family: Subset; font-weight: 400; src: url(/a-cyrext-400.ttf);
  unicode-range: U+0460-052F, U+1C80-1C88, U+20B4, U+2DE0-2DFF, U+A640-A69F, U+FE2E-FE2F; }
@font-face { font-family: Subset; font-weight: 400; src: url(/z-latin-400.ttf);
  unicode-range: U+0000-00FF, U+0131, U+0152-0153, U+02BB-02BC, U+02C6, U+02DA, U+02DC, U+2000-206F, U+FEFF, U+FFFD; }
@font-face { font-family: Subset; font-weight: 700; src: url(/a-cyrext-700.ttf);
  unicode-range: U+0460-052F, U+1C80-1C88, U+20B4, U+2DE0-2DFF, U+A640-A69F, U+FE2E-FE2F; }
@font-face { font-family: Subset; font-weight: 700; src: url(/z-latin-700.ttf);
  unicode-range: U+0000-00FF, U+0131, U+0152-0153, U+02BB-02BC, U+02C6, U+02DA, U+02DC, U+2000-206F, U+FEFF, U+FFFD; }
body { margin: 20px; font: 20px/20px Subset, Helvetica; background: white; color: black; }
p { margin: 0; white-space: pre; }
</style></head><body><p>XXXX</p><p style="font-weight: 700">XXXX</p><p style="font-weight: 600">XXXX</p></body></html>"#;

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
}

fn page() -> (Engine, EngineViewId, Server) {
    let server = serve_byte_routes(vec![
        ("/", "text/html", PAGE.as_bytes().to_vec()),
        ("/a-cyrext-400.ttf", "font/ttf", NOTO.to_vec()),
        ("/z-latin-400.ttf", "font/ttf", AHEM.to_vec()),
        ("/a-cyrext-700.ttf", "font/ttf", NOTO_BOLD.to_vec()),
        ("/z-latin-700.ttf", "font/ttf", AHEM.to_vec()),
    ]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 120 })
        .expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    rt().block_on(engine.load_url(view, url)).expect("load page");
    rt().block_on(engine.pump_live(view, 16));
    (engine, view, server)
}

/// Each line of text in the display list: its characters, the face it was
/// shaped in and its width.
fn lines(engine: &Engine, view: EngineViewId) -> Vec<(String, String, f32)> {
    engine.views[&view]
        .display_list
        .as_ref()
        .expect("a display list")
        .commands
        .iter()
        .filter_map(|c| match c {
            DisplayCommand::Text { text, run, advances, .. } => Some((
                text.clone(),
                run.as_ref().map_or(String::new(), |r| r.face.postscript_name.clone()),
                advances.as_ref().map_or(0.0, |a| a.iter().sum()),
            )),
            _ => None,
        })
        .collect()
}

/// Latin text is shaped in the latin subset (Ahem, 80px for "XXXX"), not in
/// the first-declared cyrillic-ext subset, at the declared weights and at a
/// weight between them; and paint draws it in that face (solid squares).
#[test]
fn latin_text_uses_the_subset_whose_unicode_range_covers_it() {
    let (engine, view, _server) = page();
    let lines = lines(&engine, view);
    assert_eq!(lines.len(), 3, "three lines of text: {lines:?}");
    for (weight, (text, face, width)) in ["400", "700", "600"].iter().zip(&lines) {
        assert_eq!(text, "XXXX");
        assert_eq!(face, "Ahem", "weight {weight}: shaped in the latin subset, {width} px wide");
        assert!((width - 80.0).abs() < 0.5, "weight {weight}: Chrome lays it out 80px wide, ours {width}");
    }

    // Paint: the first line's 80 x 20 px is solid ink, as Ahem's squares are.
    let viewhost_id = engine.views[&view].viewhost_id;
    let (width, _, rgba) =
        engine.presenter.as_ref().expect("presenter").read_headless_rgba(viewhost_id).expect("frame");
    let width = width as usize;
    let dark = (22..38)
        .flat_map(|y| (22..98).map(move |x| (y * width + x) * 4))
        .filter(|&i| rgba[i] < 96)
        .count();
    assert!(dark > 76 * 16 * 9 / 10, "the latin subset's squares are painted: {dark} dark px of {}", 76 * 16);
}

/// R1 HOLD (review on #1738, blocking item 1): the
/// weight is matched before the range. With no latin 700 face, weight 700
/// and 600 text falls to the next family (pinned Chrome 148: 53.36 px
/// Helvetica Bold for "XXXX" at 20px), not to the latin 400 Ahem face
/// (80 px, weight 400 only). The fallback family differs per OS, so this
/// pins what must not happen (Ahem, 80 px) and what Chrome keeps (Ahem at
/// 400). Run by `cargo test -p rustkit-engine --lib --features headless
/// unicode_range_web_font`.
#[test]
fn a_weight_with_no_covering_subset_falls_to_the_next_family() {
    const THREE: &str = r#"<!doctype html><html><head><style>
@font-face { font-family: S; font-weight: 400; src: url(/n.ttf); unicode-range: U+0460-052F; }
@font-face { font-family: S; font-weight: 400; src: url(/a.ttf); unicode-range: U+0000-00FF; }
@font-face { font-family: S; font-weight: 700; src: url(/nb.ttf); unicode-range: U+0460-052F; }
body { margin: 20px; font: 20px/20px S, Helvetica; background: white; color: black; }
p { margin: 0; white-space: pre; }
</style></head><body><p>XXXX</p><p style="font-weight: 700">XXXX</p><p style="font-weight: 600">XXXX</p></body></html>"#;
    let server = serve_byte_routes(vec![
        ("/", "text/html", THREE.as_bytes().to_vec()),
        ("/n.ttf", "font/ttf", NOTO.to_vec()),
        ("/a.ttf", "font/ttf", AHEM.to_vec()),
        ("/nb.ttf", "font/ttf", NOTO_BOLD.to_vec()),
    ]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 120 }).expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    rt().block_on(engine.load_url(view, url)).expect("load page");
    rt().block_on(engine.pump_live(view, 16));
    let lines = lines(&engine, view);
    assert_eq!(lines.len(), 3, "three lines of text: {lines:?}");
    assert_eq!(lines[0].1, "Ahem", "weight 400: the latin 400 subset");
    assert!((lines[0].2 - 80.0).abs() < 0.5, "weight 400 is 80 px: {}", lines[0].2);
    for (weight, (_, face, width)) in ["700", "600"].iter().zip(&lines[1..]) {
        assert_ne!(face, "Ahem", "weight {weight}: the matched set has no latin, so the next family");
        assert!((width - 80.0).abs() > 1.0, "weight {weight}: not the 80 px Ahem width, ours {width}");
    }
}

/// R1 HOLD 6292996167 (#1738): CJK-only text stays in the subset that covers it. The family has a Latin
/// subset (Ahem, `U+0000-00FF`) and a CJK subset declared first (`CjkSquare.ttf`: only 漢 and 字, each a
/// square on a 1.5 em advance, `U+4E00-9FFF`); the run's face comes from its first non-space character, not
/// from U+0020, so a CJK run is 4 x 30 = 120 px at 20px, as pinned Chrome 148 measures it (page 1 at 400;
/// page 2, which also has the CJK subset at 700 and no Latin 700, at 400 and 700: 120 px, with "XXXX" at 700
/// falling to the next family, 53.36 px Helvetica Bold). Mixed runs differ from Chrome both before and after
/// (a follow-up row). Run by `cargo test -p rustkit-engine --lib --features headless unicode_range_web_font`.
#[test]
fn cjk_only_text_stays_in_the_subset_that_covers_it() {
    const CJK: &[u8] = include_bytes!("../../../rustkit-text/tests/fixtures/CjkSquare.ttf");
    let sheet = |bold_cjk: bool| {
        format!(
            "@font-face {{ font-family: S; font-weight: 400; src: url(/c.ttf); unicode-range: U+4E00-9FFF; }}\n\
             @font-face {{ font-family: S; font-weight: 400; src: url(/a.ttf); unicode-range: U+0000-00FF; }}\n{}\
             body {{ margin: 20px; font: 20px/20px S, Helvetica; background: white; color: black; }}\n\
             p {{ margin: 0; white-space: pre; }}",
            if bold_cjk {
                "@font-face { font-family: S; font-weight: 700; src: url(/c.ttf); unicode-range: U+4E00-9FFF; }\n"
            } else {
                ""
            }
        )
    };
    let widths = |bold_cjk: bool, weight: u16| -> Vec<(String, f32)> {
        let html = format!(
            "<!doctype html><html><head><style>{}</style></head><body style=\"font-weight: {weight}\">\
             <p>XXXX</p><p>\u{6F22}\u{5B57}\u{6F22}\u{5B57}</p></body></html>",
            sheet(bold_cjk)
        );
        let server = serve_byte_routes(vec![
            ("/", "text/html", html.into_bytes()),
            ("/c.ttf", "font/ttf", CJK.to_vec()),
            ("/a.ttf", "font/ttf", AHEM.to_vec()),
        ]);
        let mut engine = Engine::new(EngineConfig::default()).expect("engine");
        let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 120 }).expect("view");
        let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
        rt().block_on(engine.load_url(view, url)).expect("load page");
        rt().block_on(engine.pump_live(view, 16));
        lines(&engine, view).into_iter().map(|(text, _, width)| (text, width)).collect()
    };
    let near = |got: f32, want: f32| (got - want).abs() < 0.5;
    let p1 = widths(false, 400);
    assert!(near(p1[0].1, 80.0), "page 1, XXXX at 400: Chrome 80.00 (the Latin subset), ours {p1:?}");
    assert!(near(p1[1].1, 120.0), "page 1, CJK only at 400: Chrome 120.00 (the CJK subset), ours {p1:?}");
    let p2 = widths(true, 400);
    assert!(near(p2[1].1, 120.0), "page 2, CJK only at 400: Chrome 120.00, ours {p2:?}");
    let p2b = widths(true, 700);
    assert!(near(p2b[0].1, 53.36), "page 2, XXXX at 700: Chrome 53.36 (Helvetica Bold), ours {p2b:?}");
    assert!(near(p2b[1].1, 120.0), "page 2, CJK only at 700: Chrome 120.00 (the CJK 700 subset), ours {p2b:?}");
}
