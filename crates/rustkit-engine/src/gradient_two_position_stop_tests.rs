//! GRADIENT-TWO-POSITION-STOP: a color stop with two positions
//! (`#c4c4c400 70% 100%`, CSS Images 4 §3.4.3) is two stops of one color.
//! The stop reader took everything before the last space as the color, so
//! `#c4c4c400 70%` failed to parse and the stop was dropped: ebay.com's hero
//! gradient lost its second stop and painted as one flat grey square. Cases:
//! linear, radial and conic (percentages and angles) hard stops, and the
//! ebay shape with opaque colors. Expected pixels (`x,y:r,g,b`) from Chrome
//! for Testing 148.0.7778.216, 800 x 600, sampled away from the stop edges.

use super::*;
use rustkit_css::StopPosition;
use crate::script_net_tests::serve_routes;

const PAGE: &str = "<!doctype html><body style='margin:0;background:#fff'><style>div{position:absolute;width:200px;height:200px}</style><div style='left:0;top:0;height:20px;background:linear-gradient(to right, red 0 50%, blue 50% 100%)'></div><div style='left:0;top:40px;background:radial-gradient(circle closest-side, red 0 40%, blue 40% 100%)'></div><div style='left:220px;top:40px;background:conic-gradient(red 0 25%, lime 25% 50%, blue 50% 100%)'></div><div style='left:440px;top:40px;background:conic-gradient(red 0deg 90deg, blue 90deg 360deg)'></div><div style='left:0;top:260px;background:radial-gradient(circle,#030819 10%,#c4c4c4 70% 100%)'></div></body>";

const POINTS: [(u32, u32); 14] = [
    (40, 10), (160, 10), (100, 140), (100, 80), (100, 180), (380, 80), (380, 200),
    (260, 200), (260, 80), (600, 80), (480, 200), (100, 360), (3, 263), (196, 456),
];

#[test]
fn a_color_stop_with_two_positions_is_two_stops() {
    let server = serve_routes(vec![("/", "text/html", PAGE.to_string())]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 })
        .expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    let (w, _h, rgba) = engine.frame_rgba(view).expect("frame");
    let got = POINTS
        .iter()
        .map(|&(x, y)| {
            let i = ((y * w + x) * 4) as usize;
            format!("{x},{y}:{},{},{}", rgba[i], rgba[i + 1], rgba[i + 2])
        })
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(
        got,
        "40,10:255,0,0 160,10:0,0,255 100,140:255,0,0 100,80:0,0,255 100,180:0,0,255 \
         380,80:255,0,0 380,200:0,255,0 260,200:0,0,255 260,80:0,0,255 600,80:255,0,0 \
         480,200:0,0,255 100,360:3,8,25 3,263:196,196,196 196,456:196,196,196"
    );
}

/// R1 HOLD (review 6272266598): a position the reader does not understand
/// (`calc()`, `em`, `rem`, `vw`) must not cost the stop its colour. The stop
/// keeps its colour with an automatic position, as `develop` did; Chrome 148
/// paints `linear-gradient(calc(1px) red, calc(2px) blue)` red to blue. Run
/// by `cargo test -p rustkit-engine --features headless gradient_two_position`.
#[test]
fn a_position_the_reader_does_not_understand_keeps_the_colour() {
    let colours = |stop: &str, angular: bool| {
        parse_color_stops(stop, angular).unwrap().iter().map(|s| (s.color, s.position)).collect::<Vec<_>>()
    };
    let red = parse_color("red").unwrap();
    let blue = parse_color("blue").unwrap();
    for stop in ["red calc(10px + 5%)", "red 2em", "red 1.5rem", "red 10vw", "red calc(50% - 1px)"] {
        assert_eq!(colours(stop, false), vec![(red, None)], "{stop}");
    }
    assert_eq!(colours("blue calc(0.5turn)", true), vec![(blue, None)]);
    // A known position next to an unread one: the known stop, and one that is automatic.
    let both = parse_color_stops("red 10% calc(20% + 1px)", false).unwrap();
    assert_eq!(both.iter().map(|s| s.position.is_some()).collect::<Vec<_>>(), [true, false]);
}

/// Atlas's must-check on #1753 (seq 3076): a trailing token that is no
/// length-percentage at all (`red bogus`, `red 10% bogus`, `red 5q5`) makes
/// the whole gradient invalid, as in Chrome 148 (`linear-gradient(red bogus,
/// blue)` keeps the previous value). On develop `red bogus` painted; the
/// first #1753 head also painted `red 10% bogus`, which develop dropped.
#[test]
fn a_trailing_token_that_is_no_position_invalidates_the_gradient() {
    for stop in ["red bogus", "red 10% bogus", "red 5q5", "red calc", "red foo(1)"] {
        assert!(parse_color_stops(stop, false).is_none(), "{stop}");
    }
    for stop in ["red 5q", "red 3vmin", "red -2em", "red CALC(1px + 2%)", "red min(10px, 5%)"] {
        assert_eq!(parse_color_stops(stop, false).unwrap().len(), 1, "{stop}");
    }
    assert!(parse_color_stops("blue 10deg bogus", true).is_none());
}

/// R1 HOLD 6273568457 and R2 6273484793 on #1753: stop positions are
/// classified by CSS token type, case-insensitively. A <dimension> with any
/// unit, a <percentage>, 0 and a math function are valid (read, or kept with
/// an automatic position when not read yet); an ident, a bare non-zero
/// number, another function, a non-trailing junk token, and a length where
/// a conic gradient wants an angle (or the reverse) invalidate the whole
/// gradient, as in Chrome 148 (cases as the review measured them).
#[test]
fn stop_positions_are_classified_by_token_type() {
    for stop in [
        "red 10cqw", "red 10PX", "red round(10px, 5px)", "red 0.5em", "red 10VW", "red 10dvb", "red 10cqmin",
        "red -webkit-calc(1px + 2%)", "red mod(7px, 3px)", "red hypot(3px, 4px)", "red 0", "red 10% 20PX",
    ] {
        assert!(parse_color_stops(stop, false).is_some(), "{stop} is valid");
    }
    assert_eq!(parse_color_stops("red 10PX", false).unwrap()[0].position, Some(StopPosition::Pixels(10.0)));
    for stop in ["red foo", "red 50", "red foo 10%", "red 10% foo", "red url(x)", "red 10deg", "red 5q5"] {
        assert!(parse_color_stops(stop, false).is_none(), "{stop} is invalid");
    }
    for stop in ["red 0.5TURN", "red 90DEG", "red 25%", "red calc(1deg + 1deg)", "red 0"] {
        assert!(parse_color_stops(stop, true).is_some(), "conic {stop} is valid");
    }
    for stop in ["red 2em", "red 10px", "red 50", "red foo"] {
        assert!(parse_color_stops(stop, true).is_none(), "conic {stop} is invalid");
    }
}

/// GRADIENT-STOP-TOKEN-NITS (Atlas seq 3095, R2 6273879853 and 6282539558),
/// the follow-ups to #1753. Every case is a stop of `<kind>-gradient(<stop>,
/// blue)` as pinned Chrome for Testing 148.0.7778.216 kept or dropped it
/// (`docs/diagnostics/2026-12-10/gradient-stop-tokens-chrome148.tsv`; linear
/// and radial agree on every stop). Run by `cargo test -p rustkit-engine
/// --lib --features headless gradient_two_position`.
#[test]
fn stop_tokens_match_chrome_148() {
    let linear_valid = [
        "red 10px",
        "red 1e3px",
        "red 1.5E-1em",
        "red calc(10px + 5%)",
        "red calc(10px * sin(30deg))",
        "red calc(cos(0.5turn) * 50%)",
        "red calc(sibling-index() * 10px)",
        "red calc(sign(10px) * 10px)",
        "red calc(pow(2, 3) * 1px)",
        "red calc(sqrt(4) * 1px)",
        "red calc(hypot(3px, 4px))",
        "red calc(abs(-5px))",
        "red calc(10px * 2)",
        "red calc(10px / 2)",
        "red min(10px, 5%)",
        "red clamp(1px, 5%, 9px)",
        "red round(10px, 3px)",
        "red round(up, 10px, 3px)",
        "red calc(e * 1px)",
        "red calc(pi * 1px)",
        "red 10Q",
        "red 10cqw",
        "red 10PX",
        "red round(10px, 5px)",
        "red 0",
    ];
    let linear_invalid = [
        "red 10s",
        "red 1fr",
        "red 10foo",
        "red 10dpi",
        "red calc(1deg)",
        "red calc(10px + 1s)",
        "red calc(10px * progress(5px from 0px to 10px))",
        "red progress(5px from 0px to 10px)",
        "red sibling-count()",
        "red sibling-index()",
        "red calc(10)",
        "red calc(sibling-index())",
        "red atan2(10px, 20px)",
        "red calc(10px / 2px)",
        "red calc(10px * 2px)",
        "red max(1px, 2deg)",
        "red calc(1px + 1)",
        "red 50",
        "red foo",
        "red foo 10%",
        "red 10% foo",
    ];
    let conic_valid = [
        "red calc(10% + 5%)",
        "red calc(10%)",
        "red calc(50% * 2)",
        "red min(10%, 20%)",
        "red calc(1turn - 10deg)",
        "red calc(10deg + 0.5turn)",
        "red calc(abs(10deg))",
        "red calc(hypot(3deg, 4deg))",
        "red round(10deg, 3deg)",
        "red calc(sin(1) * 1deg)",
        "red 10deg",
        "red 0.5turn",
        "red 1e3turn",
        "red calc(0.5turn)",
        "red atan2(10px, 20px)",
        "red calc(sign(10px) * 1turn)",
        "red calc(10deg * sin(30deg))",
        "red calc(1turn * cos(0.5turn))",
        "red calc(sibling-index() * 10deg)",
        "red atan(1)",
        "red 25%",
    ];
    let conic_invalid = [
        "red min(10deg, 20%)",
        "red calc(1px * 0)",
        "red sign(1deg)",
        "red 10dppx",
        "red 2em",
        "red calc(10px)",
        "red calc(10% + 5deg)",
        "red calc(progress(5px from 0px to 10px) * 1turn)",
        "red sibling-count()",
        "red calc(atan2(1px,2px) + 10%)",
        "red calc(10)",
        "red calc(1deg + 1px)",
    ];
    for (cases, angular, valid) in [
        (&linear_valid[..], false, true),
        (&linear_invalid[..], false, false),
        (&conic_valid[..], true, true),
        (&conic_invalid[..], true, false),
    ] {
        for stop in cases {
            let kind = if angular { "conic" } else { "linear" };
            assert_eq!(parse_color_stops(stop, angular).is_some(), valid, "{kind}: {stop}");
        }
    }
    let exp = parse_color_stops("red 1e3px", false).unwrap();
    assert_eq!(exp[0].position, Some(rustkit_css::StopPosition::Pixels(1000.0)));
}
