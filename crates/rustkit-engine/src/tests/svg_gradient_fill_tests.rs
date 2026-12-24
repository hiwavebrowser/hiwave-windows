//! SVG-GRADIENT-SHADED: a gradient-filled SVG shape paints its gradient as
//! Chrome does, per pixel, and costs a handful of display commands, not one
//! per pixel.
//!
//! Until this, `rustkit-svg`'s `fill_gradient` cut every gradient fill into a
//! grid of flat-coloured cells, one device pixel each on a shape under 64 px
//! and wider steps on a larger one. MotionMark Suits' 30-70 px particles each
//! became thousands of `FillPolygon`s every frame (display list 55 ms and
//! render 15 ms of a 77 ms frame at 100 particles, develop a05525a2, Windows
//! headless), and a large shape showed steps.
//!
//! Every expected pixel is Chrome for Testing 148.0.7778.216's, from the same
//! pages (`tools/parity_oracle/svg_gradient_fill_log.mjs`, output
//! `svg_gradient_fill_cases.json`): a 400x300 page holding one inline 400x300
//! `<svg>`, sampled only well inside the shape (the antialiased edge is not
//! what these pin). `steep_small` is sampled at every pixel: black to white
//! over 12 px, about 21 levels a pixel, where banding would show.
//!
//! Run by: `cargo test -p rustkit-engine --lib --features headless
//! svg_gradient_fill_tests` (the headless engine suite, batch gate stage 1).

use super::*;

const W: u32 = 400;
const H: u32 = 300;
const TOL: u8 = 3;

#[derive(serde::Deserialize)]
struct Case {
    name: String,
    defs: String,
    shape: String,
    samples: Vec<[u32; 5]>,
}

#[derive(serde::Deserialize)]
struct Oracle {
    chrome: String,
    cases: Vec<Case>,
}

fn oracle() -> Oracle {
    serde_json::from_str(include_str!(
        "../../../../tools/parity_oracle/svg_gradient_fill_cases.json"
    ))
    .expect("svg_gradient_fill_cases.json")
}

fn case(name: &str) -> Case {
    let oracle = oracle();
    assert!(
        oracle.chrome.starts_with("148.0.7778.216"),
        "pinned Chrome, got {}",
        oracle.chrome
    );
    oracle
        .cases
        .into_iter()
        .find(|c| c.name == name)
        .expect("case")
}

/// The same page `svg_gradient_fill_log.mjs` builds, the shape filled with
/// the case's gradient.
fn page(case: &Case) -> String {
    format!(
        "<!DOCTYPE html><html><head><style>html,body{{margin:0;background:#fff}}svg{{display:block}}</style></head>\
         <body><svg width=\"{W}\" height=\"{H}\"><defs>{}</defs>{}</svg></body></html>",
        case.defs,
        case.shape.replace("FILL", "url(#g)")
    )
}

fn load(html: &str) -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds {
            x: 0,
            y: 0,
            width: W,
            height: H,
        })
        .expect("view");
    engine.load_html(view, html).expect("load_html");
    (engine, view)
}

/// The view's frame, row-major RGB.
fn frame(html: &str) -> Vec<[u8; 3]> {
    let (mut engine, view) = load(html);
    let viewhost_id = engine.views[&view].viewhost_id;
    let list = engine.views[&view]
        .display_list
        .clone()
        .expect("display list");
    let path = std::env::temp_dir().join(format!(
        "rustkit-svg-gradient-{}-{:?}.ppm",
        std::process::id(),
        std::thread::current().id()
    ));
    engine
        .presenter
        .as_mut()
        .expect("presenter")
        .draw_scrolled(viewhost_id, &list, (0.0, 0.0), Some(path.to_str().unwrap()))
        .expect("capture");
    let ppm = std::fs::read(&path).expect("frame");
    let _ = std::fs::remove_file(&path);
    let pixels = (W * H) as usize;
    assert!(ppm.len() >= pixels * 3, "a {W}x{H} frame");
    ppm[ppm.len() - pixels * 3..]
        .chunks(3)
        .map(|p| [p[0], p[1], p[2]])
        .collect()
}

/// Every sample of `name` against Chrome's: the count past `tol` and the
/// worst offender.
fn check(name: &str, tol: u8) {
    let case = case(name);
    assert!(!case.samples.is_empty(), "{name}: no samples");
    let f = frame(&page(&case));
    let mut off = 0;
    let mut worst = (0u8, 0, 0, [0u8; 3], [0u8; 3]);
    for &[x, y, r, g, b] in &case.samples {
        let want = [r as u8, g as u8, b as u8];
        let got = f[(y * W + x) as usize];
        let d = got
            .iter()
            .zip(want)
            .map(|(g, w)| g.abs_diff(w))
            .max()
            .unwrap();
        if d > tol {
            off += 1;
        }
        if d > worst.0 {
            worst = (d, x, y, got, want);
        }
    }
    let (d, x, y, got, want) = worst;
    assert!(
        off == 0,
        "{name}: {off} of {} samples past ±{tol}; worst ({x}, {y}) got {got:?}, Chrome {want:?} (off {d})",
        case.samples.len()
    );
}

macro_rules! cases {
    ($($test:ident => $name:literal $(, $tol:literal)?;)*) => {
        $(
            #[test]
            fn $test() {
                check($name, TOL $(.max($tol))?);
            }
        )*
    };
}

cases! {
    suits_heart_gradient_matches_chrome => "suits_heart";
    suits_clipped_rect_gradient_matches_chrome => "suits_clip_rect";
    steep_gradient_on_a_small_shape_matches_chrome => "steep_small";
    wide_three_stop_gradient_matches_chrome => "wide_three_stops";
    inner_stops_pad_past_both_ends_like_chrome => "inner_stops_pad";
    user_space_gradient_on_a_rotated_shape_matches_chrome => "user_space_rotated";
    translucent_stop_over_the_page_matches_chrome => "translucent_stop";
}

/// The cost half: one Suits particle (a 60 px heart with a 2-stop gradient)
/// is a handful of display commands. A per-pixel grid made it thousands.
/// Counts the whole list, so it holds whatever command the fill uses; the
/// page itself (white background, the svg box) is a few more.
#[test]
fn a_gradient_filled_heart_is_a_handful_of_display_commands() {
    for name in ["suits_heart", "suits_clip_rect"] {
        let (engine, view) = load(&page(&case(name)));
        let list = engine.views[&view]
            .display_list
            .clone()
            .expect("display list");
        let n = list.commands.len();
        assert!(
            n <= 200,
            "{name}: a gradient-filled 60-70 px shape built {n} display commands"
        );
    }
}
