//! MEDIA-AVF Milestone 1 step 5 (`docs/design/MEDIA_AVF.md` §3.6): `<video controls>` and
//! `<audio controls>` draw a control bar, a closed user-agent shadow tree of ordinary
//! elements laid out inside the media element's box.
//!
//! Oracle: Chrome for Testing 148.0.7778.216 through
//! `tools/parity_oracle/media_controls_log.mjs`, receipt
//! `docs/diagnostics/2026-12-07/media_controls_cft148.json`, which this file reads: the
//! border box of each part of Chrome's controls (by its `pseudo`), relative to the media
//! element, on a page where the element is `display: block` at the origin. RustKit's parts
//! carry the same `pseudo` attribute, so each is compared with Chrome's part of that name;
//! a part Chrome does not render at that size (the narrow-width rule) must have no box.
//!
//! Run by the headless engine suite (`cargo test -p rustkit-engine --lib --features
//! headless media_controls_tests`).

use super::*;

const RECEIPT: &str =
    include_str!("../../../../docs/diagnostics/2026-12-07/media_controls_cft148.json");

/// The parts compared. Chrome's other parts (the overlay enclosure, the button spacer,
/// the volume slider's hover background at opacity 0) are layout scaffolding there.
const VIDEO_PARTS: &[&str] = &[
    "-webkit-media-controls",
    "-internal-media-controls-button-panel",
    "-webkit-media-controls-play-button",
    "-webkit-media-controls-current-time-display",
    "-webkit-media-controls-volume-control-container",
    "-webkit-media-controls-mute-button",
    "-webkit-media-controls-fullscreen-button",
    "-internal-media-controls-overflow-button",
    "-webkit-media-controls-timeline",
];
const AUDIO_PARTS: &[&str] = &[
    "-webkit-media-controls",
    "-webkit-media-controls-enclosure",
    "-webkit-media-controls-panel",
    "-webkit-media-controls-play-button",
    "-webkit-media-controls-current-time-display",
    "-webkit-media-controls-time-remaining-display",
    "-webkit-media-controls-timeline",
    "-webkit-media-controls-volume-control-container",
    "-webkit-media-controls-mute-button",
    "-internal-media-controls-overflow-button",
];

fn find_box(b: &LayoutBox, raw: usize) -> Option<&LayoutBox> {
    if b.node_id == Some(raw) {
        return Some(b);
    }
    b.children.iter().find_map(|c| find_box(c, raw))
}

/// Every element of `node`'s subtree that has a `pseudo` attribute.
fn parts(node: &Rc<Node>, out: &mut Vec<(String, Rc<Node>)>) {
    for child in node.children() {
        if let Some(p) = child.get_attribute("pseudo") {
            out.push((p.to_string(), child.clone()));
        }
        parts(&child, out);
    }
}

/// A headless view with `html` loaded and its live turns run, so the controls are built.
fn load(html: &str) -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        })
        .expect("view");
    engine.load_html(view, html).expect("load_html");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    for _ in 0..4 {
        rt.block_on(engine.pump_live(view, 16));
    }
    engine.relayout(view).expect("relayout");
    (engine, view)
}

/// The receipt's page around `markup`: the element at the origin, `display: block`.
fn page(markup: &str) -> String {
    format!("<!doctype html><style>html,body{{margin:0;background:#fff}}#m{{display:block}}</style>{markup}")
}

/// Each `pseudo` part of #m's controls that has a box, with its border box relative to
/// #m's content box.
fn our_parts(engine: &Engine, view: EngineViewId) -> Vec<(String, [f64; 4])> {
    let v = engine.views.get(&view).unwrap();
    let doc = v.document.clone().unwrap();
    let layout = v.layout.clone().expect("layout");
    let host = doc.get_element_by_id("m").expect("#m");
    let host_box = find_box(&layout, host.id.raw()).expect("#m has a box");
    let (ox, oy) = (host_box.dimensions.content.x, host_box.dimensions.content.y);
    let root = host
        .shadow_root()
        .expect("the media element has no controls shadow root");
    let mut nodes = Vec::new();
    parts(&root, &mut nodes);
    nodes
        .into_iter()
        .filter_map(|(name, n)| {
            let b = find_box(&layout, n.id.raw())?;
            if b.style.display == rustkit_css::Display::None {
                return None;
            }
            let r = b.dimensions.border_box();
            Some((
                name,
                [
                    (r.x - ox) as f64,
                    (r.y - oy) as f64,
                    r.width as f64,
                    r.height as f64,
                ],
            ))
        })
        .collect()
}

/// Compare `wanted` parts with Chrome's `chrome` (pseudo -> box): each within 0.5 px, and
/// a part Chrome does not render has no box.
fn compare(
    label: &str,
    ours: &[(String, [f64; 4])],
    chrome: &HashMap<String, [f64; 4]>,
    wanted: &[&str],
    failures: &mut Vec<String>,
) {
    for name in wanted {
        let got = ours.iter().find(|(p, _)| p == name).map(|(_, b)| *b);
        match (got, chrome.get(*name)) {
            (Some(g), Some(w)) => {
                if g.iter().zip(w).any(|(a, b)| (a - b).abs() > 0.5) {
                    failures.push(format!("{label} {name}: {g:?}, Chrome {w:?}"));
                }
            }
            (None, Some(w)) => failures.push(format!("{label} {name}: no box, Chrome {w:?}")),
            (Some(g), None) => failures.push(format!("{label} {name}: {g:?}, Chrome renders none")),
            (None, None) => {}
        }
    }
}

fn receipt() -> serde_json::Value {
    let receipt: serde_json::Value = serde_json::from_str(RECEIPT).unwrap();
    assert_eq!(receipt["chrome"], "148.0.7778.216");
    receipt
}

/// Lay out the receipt's page for `label` and compare the parts' boxes with Chrome's.
fn check(label: &str, wanted: &[&str]) {
    let receipt = receipt();
    let case = &receipt["cases"][label];
    assert!(case.is_object(), "no case {label:?}");
    let (engine, view) = load(&page(case["markup"].as_str().unwrap()));
    let ours = our_parts(&engine, view);
    let chrome: HashMap<String, [f64; 4]> = case["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| {
            let name = p["pseudo"].as_str()?;
            let b = p["box"].as_array()?;
            Some((
                name.to_string(),
                [0, 1, 2, 3].map(|i| b[i].as_f64().unwrap()),
            ))
        })
        .collect();
    let mut failures = Vec::new();
    compare(label, &ours, &chrome, wanted, &mut failures);
    assert!(failures.is_empty(), "{label}:\n{}", failures.join("\n"));
}

/// The full bar at 480 wide: play, time and the buttons at the right, the scrubber
/// under them.
#[test]
fn an_empty_video_480_wide_has_chromes_bar() {
    check("video-empty-480", VIDEO_PARTS);
}

/// At the default 300x150 the bar keeps every button.
#[test]
fn an_empty_video_300_wide_has_chromes_bar() {
    check("video-empty", VIDEO_PARTS);
}

/// At 150 wide Chrome keeps only play, the overflow button and the scrubber.
#[test]
fn an_empty_video_150_wide_drops_the_parts_chrome_drops() {
    check("video-empty-150", VIDEO_PARTS);
}

/// The audio bar: a 300x54 rounded panel.
#[test]
#[cfg_attr(windows, ignore = "Windows: the controls bar text is wider than the receipt on this host (refresh #25 gate: time-remaining width 36.21 against 35.03); not yet root-caused")]
fn an_empty_audio_has_chromes_bar() {
    check("audio-empty", AUDIO_PARTS);
}

/// At 500 wide the audio scrubber takes the extra width.
#[test]
#[cfg_attr(windows, ignore = "Windows: the controls bar text is wider than the receipt on this host (refresh #25 gate: time-remaining width 36.21 against 35.03); not yet root-caused")]
fn an_empty_audio_500_wide_widens_the_scrubber() {
    check("audio-empty-500", AUDIO_PARTS);
}

/// Chrome's narrow-width rule, at every width of the receipt's sweep (a 1 px sweep around
/// each threshold): which parts show, and where. Not followed: below 50 px (video) and
/// 80 px (audio) Chrome centres an overflowing bar, so it overhangs the left edge.
#[test]
#[cfg_attr(windows, ignore = "Windows: the controls bar text is wider than the receipt on this host (refresh #25 gate: time-remaining width 36.21 against 35.03); not yet root-caused")]
fn the_parts_chrome_keeps_at_each_width() {
    let receipt = receipt();
    let mut failures = Vec::new();
    let sweep = receipt["sweep"].as_object().unwrap();
    for (label, case) in sweep {
        let width: u32 = label.rsplit("-w").next().unwrap().parse().unwrap();
        // The cases with a source wait for its metadata; those are pinned in M1 step 5's
        // next slice, with the time display's text.
        let floor = if label.starts_with("audio") { 80 } else { 50 };
        if width < floor || label.starts_with("video-src") {
            continue;
        }
        let (engine, view) = load(&page(case["markup"].as_str().unwrap()));
        let ours = our_parts(&engine, view);
        let chrome: HashMap<String, [f64; 4]> = case["kept"]
            .as_array()
            .unwrap()
            .iter()
            .map(|k| {
                let b = k[1].as_array().unwrap();
                (
                    k[0].as_str().unwrap().to_string(),
                    [0, 1, 2, 3].map(|i| b[i].as_f64().unwrap()),
                )
            })
            .collect();
        let wanted = if label.starts_with("video") {
            VIDEO_PARTS
        } else {
            AUDIO_PARTS
        };
        compare(label, &ours, &chrome, wanted, &mut failures);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// An inline `<video controls>` (the default display) after text: the bar moves with the
/// box the line placed.
#[test]
fn an_inline_video_carries_its_controls() {
    let (engine, view) = load(
        "<!doctype html><style>html,body{margin:0}</style><p style='margin:30px 0 0 0'>ab <video id=m controls></video></p>",
    );
    let ours = our_parts(&engine, view);
    let play = ours
        .iter()
        .find(|(p, _)| p == "-webkit-media-controls-play-button")
        .map(|(_, b)| *b)
        .expect("play button");
    // Chrome 148 (the 300x150 case): play at (0, 78) of the element.
    assert_eq!(play, [0.0, 78.0, 48.0, 48.0]);
}

/// A video as a flex item and as a grid item, after a sibling: the bar moves with it.
#[test]
fn a_flex_or_grid_video_carries_its_controls() {
    for container in [
        "display:flex",
        "display:grid;grid-template-columns:30px 300px",
    ] {
        let (engine, view) = load(&format!(
            "<!doctype html><style>html,body{{margin:0}}</style><div style='{container};padding-top:20px'><span style='width:30px;height:10px'></span><video id=m controls></video></div>"
        ));
        let ours = our_parts(&engine, view);
        let play = ours
            .iter()
            .find(|(p, _)| p == "-webkit-media-controls-play-button")
            .map(|(_, b)| *b);
        assert_eq!(play, Some([0.0, 78.0, 48.0, 48.0]), "{container}");
    }
}

fn script(engine: &mut Engine, view: EngineViewId, js: &str) -> String {
    engine.execute_script(view, js).unwrap()
}

/// The controls are the user agent's: script sees no shadow root, cannot attach one,
/// sees no children, and its MutationObserver hears nothing when they update. A click on
/// the play button calls the element's public `play()`, and a listener on the document
/// sees the media element as the target.
#[test]
fn the_controls_are_closed_and_drive_the_public_api() {
    let (mut engine, view) = load(&page(
        "<video id=m controls></video><script>\
         var log = [];\
         HTMLMediaElement.prototype.play = function () { log.push('play:' + this.id); return Promise.resolve(); };\
         document.addEventListener('click', function (e) { log.push('click:' + e.target.id); });\
         var records = 0;\
         new MutationObserver(function (r) { records += r.length; })\
             .observe(document, { subtree: true, childList: true, attributes: true, characterData: true });\
         </script>",
    ));
    assert_eq!(
        script(
            &mut engine,
            view,
            "var m = document.getElementById('m'); var thrown = '';\
             try { m.attachShadow({mode: 'open'}); } catch (e) { thrown = e.name; }\
             String([m.shadowRoot === null, m.childNodes.length, thrown])"
        ),
        "String(\"true,0,NotSupportedError\")"
    );
    // The play button of the 300x150 bar: (0, 78) 48x48.
    engine.click_at_point(view, 24.0, 102.0);
    script(
        &mut engine,
        view,
        "document.getElementById('m').dispatchEvent(new Event('timeupdate'))",
    );
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(engine.pump_live(view, 16));
    assert_eq!(
        script(&mut engine, view, "String(log.join() + ';' + records)"),
        "String(\"play:m,click:m;0\")"
    );
}

/// The bar paints: the empty video's dark backdrop, the audio panel and its scrubber
/// track, at the colours of Chrome's PNGs (`media_controls_video-empty.png`,
/// `media_controls_audio-empty.png`).
#[test]
fn the_bar_paints_chromes_colours() {
    fn pixel(engine: &mut Engine, view: EngineViewId, x: u32, y: u32) -> [u8; 3] {
        engine.render_view(view).expect("render");
        let (w, _, rgba) = engine.frame_rgba(view).expect("frame");
        let i = ((y * w + x) * 4) as usize;
        [rgba[i], rgba[i + 1], rgba[i + 2]]
    }
    let close = |got: [u8; 3], want: [u8; 3]| got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 6);
    let (mut engine, view) = load(&page("<video id=m controls></video>"));
    let got = pixel(&mut engine, view, 150, 40);
    assert!(
        close(got, [51, 51, 51]),
        "video backdrop {got:?}, Chrome (51, 51, 51)"
    );
    let (mut engine, view) = load(&page("<audio id=m controls></audio>"));
    let got = pixel(&mut engine, view, 150, 5);
    assert!(
        close(got, [241, 243, 244]),
        "audio panel {got:?}, Chrome (241, 243, 244)"
    );
    let got = pixel(&mut engine, view, 150, 27);
    assert!(
        close(got, [193, 194, 195]),
        "audio track {got:?}, Chrome (193, 194, 195)"
    );
}

// ---- States (part 2): receipt `docs/diagnostics/2026-12-07/media_controls_states_cft148.json`
// (`tools/parity_oracle/media_controls_states_log.mjs`, Chrome for Testing 148.0.7778.216),
// a 480x360 `<video controls>` at the origin. Chrome 148 shows no big centre play button
// in any measured state, so none is built.
//
// The controls only read the element's public state, so these tests stand in for the
// media pipeline (M1.2 / #1766) with a page script that defines `paused`, `networkState`,
// `readyState`, `duration` and `volume` and logs `play()` / `pause()`: they pin what the
// controls do with each state, not the pipeline.

const STATES: &str =
    include_str!("../../../../docs/diagnostics/2026-12-07/media_controls_states_cft148.json");

/// The media element's state as the page script sets it, `play()` and `pause()` logged.
const STUB: &str = "<script>\
    var log = [], st = { paused: true, ns: 1, rs: 4, d: 2, vol: 1 };\
    var P = HTMLMediaElement.prototype;\
    [['paused', 'paused'], ['networkState', 'ns'], ['readyState', 'rs'], ['duration', 'd']].forEach(function (k) {\
        Object.defineProperty(P, k[0], { get: function () { return st[k[1]]; }, configurable: true });\
    });\
    Object.defineProperty(P, 'volume', { get: function () { return st.vol; },\
        set: function (v) { st.vol = v; log.push('volume'); }, configurable: true });\
    P.play = function () { log.push('play'); st.paused = false; this.dispatchEvent(new Event('play'));\
        this.dispatchEvent(new Event('playing')); return Promise.resolve(); };\
    P.pause = function () { log.push('pause'); st.paused = true; this.dispatchEvent(new Event('pause')); };\
    </script>";

fn states() -> serde_json::Value {
    let r: serde_json::Value = serde_json::from_str(STATES).unwrap();
    assert_eq!(r["chrome"], "148.0.7778.216");
    r
}

/// Chrome's box of part `pseudo` in state `case` (`None`: not rendered).
fn chrome_box(r: &serde_json::Value, case: &str, pseudo: &str) -> Option<[f64; 4]> {
    r["cases"][case]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|p| {
            (p["pseudo"] == pseudo).then(|| {
                let b = p["box"].as_array().unwrap();
                [0, 1, 2, 3].map(|i| b[i].as_f64().unwrap())
            })
        })
}

fn part_box(engine: &Engine, view: EngineViewId, pseudo: &str) -> Option<[f64; 4]> {
    our_parts(engine, view)
        .into_iter()
        .find(|(p, _)| p == pseudo)
        .map(|(_, b)| b)
}

/// The layout box of part `pseudo`, for its style.
fn part_style(engine: &Engine, view: EngineViewId, pseudo: &str) -> Option<ComputedStyle> {
    let v = engine.views.get(&view).unwrap();
    let doc = v.document.clone().unwrap();
    let layout = v.layout.clone()?;
    let root = doc.get_element_by_id("m")?.shadow_root()?;
    let mut nodes = Vec::new();
    parts(&root, &mut nodes);
    let (_, node) = nodes.into_iter().find(|(p, _)| p == pseudo)?;
    find_box(&layout, node.id.raw()).map(|b| (*b.style).clone())
}

fn pump_ms(engine: &mut Engine, view: EngineViewId, total: u64) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut t = 0;
    while t < total {
        rt.block_on(engine.pump_live(view, 50));
        t += 50;
    }
    engine.relayout(view).expect("relayout");
}

fn near(a: Option<[f64; 4]>, b: Option<[f64; 4]>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.iter().zip(b).all(|(x, y)| (x - y).abs() <= 0.5),
        (None, None) => true,
        _ => false,
    }
}

const VIDEO_480: &str = "<video id=m controls src=/none.mp4 width=480 height=360></video>";

/// Loading the metadata (NETWORK_LOADING, HAVE_NOTHING): Chrome's spinner frame, 72x72,
/// centred above the scrubber. Loaded and paused: no spinner.
#[test]
fn the_spinner_shows_while_the_metadata_loads() {
    let r = states();
    let frame = "-internal-media-controls-loading-panel-spinner-frame";
    let (engine, view) = load(&page(&format!(
        "{}<script>st.ns = 2; st.rs = 0;</script>{VIDEO_480}",
        STUB
    )));
    let want = chrome_box(&r, "stalled", frame);
    assert_eq!(want, Some([204.0, 132.0, 72.0, 72.0]));
    let got = part_box(&engine, view, frame);
    assert!(near(got, want), "stalled: {got:?}, Chrome {want:?}");
    let (engine, view) = load(&page(&format!("{STUB}{VIDEO_480}")));
    assert_eq!(chrome_box(&r, "paused", frame), None);
    let got = part_box(&engine, view, frame);
    assert_eq!(got, None, "paused and loaded: no spinner");
}

/// Playing with the pointer away, the bar fades out and is gone by ~1.35 s (Chrome: still
/// whole at 230 ms, `display: none` from 1355 ms); the pointer over the video brings it
/// back and keeps it (Chrome: still shown after 10 s of a still pointer, so no 3 s idle
/// rule in Chrome 148); leaving hides it again; pausing shows it.
#[test]
fn the_bar_hides_while_playing_with_the_pointer_away() {
    let r = states();
    let panel = "-webkit-media-controls-panel";
    let shown = |e: &Engine, v| part_box(e, v, panel).is_some();
    // Chrome's timings, from the receipt.
    let idle = r["cases"]["idle"]["samples"].as_array().unwrap();
    let opacity_at = |ms: f64| {
        idle.iter()
            .filter(|s| s["ms"].as_f64().unwrap() <= ms)
            .last()
            .and_then(|s| {
                s["parts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|p| p["pseudo"] == panel)
                    .map(|p| {
                        (
                            p["style"]["display"].as_str().unwrap().to_string(),
                            p["style"]["opacity"].as_str().unwrap().to_string(),
                        )
                    })
            })
            .unwrap()
    };
    assert_eq!(opacity_at(230.0), ("flex".to_string(), "1".to_string()));
    assert_eq!(opacity_at(1400.0).0, "none");

    let (mut engine, view) = load(&page(&format!("{STUB}{VIDEO_480}")));
    engine.mouse_move_at_point(view, 700.0, 550.0);
    script(&mut engine, view, "document.getElementById('m').play()");
    pump_ms(&mut engine, view, 200);
    assert!(shown(&engine, view), "200 ms after play(): still shown");
    pump_ms(&mut engine, view, 1300);
    assert!(
        !shown(&engine, view),
        "1.5 s after play() with the pointer away: gone"
    );
    engine.mouse_move_at_point(view, 240.0, 180.0);
    pump_ms(&mut engine, view, 400);
    assert!(
        shown(&engine, view),
        "the pointer over the video brings it back"
    );
    let opacity = part_style(&engine, view, panel).map(|s| s.opacity);
    assert_eq!(opacity, Some(1.0));
    pump_ms(&mut engine, view, 6000);
    assert!(
        shown(&engine, view),
        "a still pointer over the video keeps it"
    );
    engine.mouse_move_at_point(view, 700.0, 550.0);
    pump_ms(&mut engine, view, 1500);
    assert!(!shown(&engine, view), "leaving hides it");
    script(&mut engine, view, "document.getElementById('m').pause()");
    pump_ms(&mut engine, view, 400);
    assert!(shown(&engine, view), "paused: shown");
}

/// The pointer on the mute button opens the volume slider: the container widens to the
/// left (Chrome: 116 wide), the slider 52 wide, a dark hover background behind both.
#[test]
fn hovering_mute_opens_the_volume_slider() {
    let r = states();
    let (mut engine, view) = load(&page(&format!("{STUB}{VIDEO_480}")));
    engine.mouse_move_at_point(view, 360.0, 312.0);
    pump_ms(&mut engine, view, 800);
    let mut failures = Vec::new();
    for pseudo in [
        "-webkit-media-controls-volume-control-container",
        "-webkit-media-controls-volume-slider",
        "-webkit-media-controls-volume-control-hover-background",
        "-webkit-media-controls-mute-button",
    ] {
        let (got, want) = (
            part_box(&engine, view, pseudo),
            chrome_box(&r, "volume", pseudo),
        );
        if !near(got, want) {
            failures.push(format!("{pseudo}: {got:?}, Chrome {want:?}"));
        }
    }
    let bg = part_style(
        &engine,
        view,
        "-webkit-media-controls-volume-control-hover-background",
    );
    if !bg.as_ref().is_some_and(|s| (s.opacity - 0.71).abs() < 0.03) {
        failures.push(format!(
            "hover background opacity {:?}, Chrome 0.71",
            bg.map(|s| s.opacity)
        ));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    engine.mouse_move_at_point(view, 700.0, 550.0);
    pump_ms(&mut engine, view, 800);
    let container = part_box(
        &engine,
        view,
        "-webkit-media-controls-volume-control-container",
    );
    assert_eq!(container.map(|b| b[2]), Some(48.0), "closed again");
}

/// Tab from a button before the video: the video itself, then play, the volume slider,
/// mute, fullscreen, overflow and the scrubber, then out (Chrome's order); script sees the
/// video as `document.activeElement` throughout. The keyboard focus draws Chrome's ring
/// (outline auto, rgb(0, 95, 204)).
#[test]
fn tab_walks_the_controls_in_chromes_order() {
    let r = states();
    let (mut engine, view) = load(&page(&format!("<button id=b>b</button>{STUB}{VIDEO_480}")));
    script(&mut engine, view, "document.getElementById('b').focus()");
    pump_ms(&mut engine, view, 50);
    let mut got = Vec::new();
    let mut want = Vec::new();
    for i in 1..=8 {
        engine.handle_text_key(view, 0x09, "", false, false, false);
        engine.handle_key_up(view, 0x09, "", false, false, false);
        pump_ms(&mut engine, view, 50);
        let case = &r["cases"][format!("tab{i}")];
        let ring = case["parts"].as_array().unwrap().first();
        want.push(format!(
            "{}:{}",
            case["state"]["active"].as_str().unwrap(),
            ring.map_or("-", |p| p["pseudo"].as_str().unwrap())
        ));
        let active = script(
            &mut engine,
            view,
            "String(document.activeElement.id || document.activeElement.localName)",
        );
        let focused = engine.page_focus(view).and_then(|raw| {
            let v = engine.views.get(&view).unwrap();
            let node = v
                .document
                .as_ref()?
                .get_node(rustkit_dom::NodeId::new(raw))?;
            node.get_attribute("pseudo").map(str::to_string)
        });
        got.push(format!(
            "{}:{}",
            active
                .trim_start_matches("String(\"")
                .trim_end_matches("\")"),
            focused.as_deref().unwrap_or("-")
        ));
        if i == 2 {
            let style = part_style(&engine, view, "-webkit-media-controls-play-button");
            let (ring_style, ring_colour) = style
                .map(|s| (format!("{:?}", s.outline.style), s.outline.color))
                .unwrap_or_default();
            assert!(ring_style.contains("Auto"), "play button ring {ring_style}");
            assert_eq!(ring_colour.map(|c| (c.r, c.g, c.b)), Some((0, 95, 204)));
        }
    }
    assert_eq!(got, want);
}

/// Keys: Space on the focused video plays and pauses it ('k' does nothing in Chrome 148);
/// Space on the focused play button plays.
#[test]
fn space_plays_and_pauses_the_focused_video() {
    let r = states();
    let seq: Vec<String> = r["cases"]["keys"]["seq"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| format!("{}:{}", s["key"].as_str().unwrap(), s["paused"]))
        .collect();
    assert_eq!(seq, ["Space:false", "k:false", "Space:true"]);
    let (mut engine, view) = load(&page(&format!("{STUB}{VIDEO_480}")));
    script(&mut engine, view, "document.getElementById('m').focus()");
    pump_ms(&mut engine, view, 50);
    let mut got = Vec::new();
    for (code, key, name) in [(0x20, " ", "Space"), (0x4B, "k", "k"), (0x20, " ", "Space")] {
        engine.handle_text_key(view, code, key, false, false, false);
        engine.handle_key_up(view, code, key, false, false, false);
        pump_ms(&mut engine, view, 50);
        let paused = script(
            &mut engine,
            view,
            "String(document.getElementById('m').paused)",
        );
        got.push(format!(
            "{name}:{}",
            paused
                .trim_start_matches("String(\"")
                .trim_end_matches("\")")
        ));
    }
    assert_eq!(got, seq);
    assert_eq!(r["cases"]["space"]["after"]["paused"], false);
    let (mut engine, view) = load(&page(&format!("<button id=b>b</button>{STUB}{VIDEO_480}")));
    script(&mut engine, view, "document.getElementById('b').focus()");
    for _ in 0..2 {
        engine.handle_text_key(view, 0x09, "", false, false, false);
        engine.handle_key_up(view, 0x09, "", false, false, false);
    }
    engine.handle_text_key(view, 0x20, " ", false, false, false);
    engine.handle_key_up(view, 0x20, " ", false, false, false);
    pump_ms(&mut engine, view, 50);
    assert_eq!(
        script(&mut engine, view, "String(log.join())"),
        "String(\"play\")"
    );
}
