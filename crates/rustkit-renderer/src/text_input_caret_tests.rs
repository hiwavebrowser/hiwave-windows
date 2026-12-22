//! CARET-ONE-RUN: a text field's caret, selection and painted glyphs come
//! from one measurement. The caret used to be placed by
//! `measure_run_width`: one CTFont for the whole value (the first family in
//! the list that exists, weight 400, no per-character fallback), while the
//! glyphs are painted per character in the face and weight the run asks
//! for. Wherever the two disagree the caret drifts from the last typed
//! letter, a little more with every character (the owner's hand test 12-06;
//! ZeuzGb's live probe: youtube -0.645 px/char, x +0.889, bestbuy -0.172).
//!
//! Each case draws a focused `TextInput` and compares the caret's x with
//! the painted pen after the same characters (the end of the last glyph's
//! advance): the gap must be 0, within 0.5 px, at 1, 20, 40 and 60
//! characters. The GPU tests skip, loudly, where no adapter exists.

use super::*;

const VIEW_W: u32 = 1400;
const VIEW_H: u32 = 80;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

/// Sixty characters, wide and narrow mixed (`W`, `i`, digits, space).
const LATIN: &str = "WiWi quick brown fox jumps over the lazy dog 0123456789 WiWi";

struct Gpu {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
}

fn gpu() -> Option<Gpu> {
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
        backends: wgpu::Backends::all(),
        ..Default::default()
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))?;
    let (device, queue) = pollster::block_on(adapter.request_device(
        &wgpu::DeviceDescriptor {
            label: Some("text input caret test device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            memory_hints: wgpu::MemoryHints::Performance,
        },
        None,
    ))
    .ok()?;
    Some(Gpu {
        device: Arc::new(device),
        queue: Arc::new(queue),
    })
}

fn field(value: &str, family: &str, weight: u16, size: f32, caret: usize) -> DisplayCommand {
    DisplayCommand::TextInput {
        rect: Rect::new(10.0, 10.0, 1380.0, size * 2.0),
        value: value.to_string(),
        placeholder: String::new(),
        font_size: size,
        text_color: Color::new(0, 0, 0, 1.0),
        placeholder_color: Color::new(117, 117, 117, 1.0),
        background_color: Color::new(255, 255, 255, 1.0),
        border_color: Color::new(118, 118, 118, 1.0),
        border_width: 2.0,
        focused: true,
        caret_position: Some(caret),
        font_family: family.to_string(),
        font_weight: weight,
        padding: [1.0, 2.0, 1.0, 2.0],
        kind: rustkit_layout::TextControlKind::Text,
        selection: None,
        spacing: Default::default(),
    }
}

/// `caret x - painted pen` after the first `n` characters of `value`, the
/// caret at `n` in the whole value.
fn gap(r: &mut Renderer, value: &str, family: &str, weight: u16, size: f32, n: usize) -> f32 {
    r.caret_probe.clear();
    r.process_command(&field(value, family, weight, size, n));
    let caret = *r.caret_probe.last().expect("a caret");
    let pen = r.pen_probe[n - 1];
    caret - pen
}

/// The gaps at 1, 20, 40 and 60 characters (or the value's length).
fn gaps(r: &mut Renderer, value: &str, family: &str, weight: u16, size: f32) -> Vec<(usize, f32)> {
    let len = value.chars().count();
    [1, 20, 40, 60]
        .into_iter()
        .map(|n| n.min(len))
        .map(|n| (n, gap(r, value, family, weight, size, n)))
        .collect()
}

fn check(label: &str, got: Vec<(usize, f32)>, wrong: &mut Vec<String>) {
    if got.iter().any(|(_, g)| g.abs() > 0.5) {
        wrong.push(format!("{label}: {got:?}"));
    }
}

/// A family of two `@font-face` subsets, the first one without Latin
/// (Coptic), as a Google Fonts css2 sheet lists cyrillic-ext first: the
/// registry's lookup answers the first face for every character.
fn install_subset_family() -> bool {
    let read = |p: &str| std::fs::read(p).ok().map(Arc::new);
    let (Some(coptic), Some(latin)) = (
        read("/System/Library/Fonts/Supplemental/NotoSansCoptic-Regular.ttf"),
        read("/System/Library/Fonts/Supplemental/Arial.ttf"),
    ) else {
        return false;
    };
    let face = |data: Arc<Vec<u8>>| rustkit_text::webfonts::WebFontFace {
        family: "SubsetSans".to_string(),
        weight: 400,
        italic: false,
        data,
        unicode_range: Vec::new(),
    };
    rustkit_text::webfonts::install("caret-subsets", &[face(coptic), face(latin)]) == 2
}

#[test]
fn the_caret_sits_at_the_painted_end_of_the_typed_text() {
    let Some(gpu) = gpu() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    let mut r = Renderer::new(gpu.device.clone(), gpu.queue.clone(), FORMAT).expect("renderer");
    r.set_viewport_size(VIEW_W, VIEW_H);
    let mut wrong = Vec::new();

    // Cause B: the measure ignored font-weight.
    check("Arial 700 16px", gaps(&mut r, LATIN, "Arial", 700, 16.0), &mut wrong);
    check("system-ui 600 16px", gaps(&mut r, LATIN, "system-ui", 600, 16.0), &mut wrong);
    // Cause C: the first family lacks the glyphs.
    check("'Geeza Pro' 17px", gaps(&mut r, LATIN, "'Geeza Pro', sans-serif", 400, 17.0), &mut wrong);
    // CJK and emoji in a Latin font: per-character fallback faces.
    let mixed = "abc 漢字かな 😀 def 中文 ✓ → ghi 日本語テキスト 🎉 jkl mno pqr stu vwx yz 0123";
    check("mixed Helvetica Neue 14px", gaps(&mut r, mixed, "Helvetica Neue", 400, 14.0), &mut wrong);
    check("mixed system-ui 16px", gaps(&mut r, mixed, "system-ui", 400, 16.0), &mut wrong);
    // Cause D's size: the default control font size.
    check("sans-serif 13.333px", gaps(&mut r, LATIN, "sans-serif", 400, 13.333), &mut wrong);
    check("system-ui 700 13.333px", gaps(&mut r, LATIN, "system-ui", 700, 13.333), &mut wrong);
    // Cause A: a web font of unicode-range subsets, Latin not first.
    if install_subset_family() {
        check("SubsetSans 17px", gaps(&mut r, LATIN, "SubsetSans, sans-serif", 400, 17.0), &mut wrong);
        rustkit_text::webfonts::clear();
    } else {
        eprintln!("SKIP SubsetSans: system font files not found");
    }
    // Mid-text: the caret after "café" (4 characters) of a longer value.
    let mid = gap(&mut r, "café au lait", "Arial", 400, 16.0, 4);
    if mid.abs() > 0.5 {
        wrong.push(format!("mid-text after é: {mid}"));
    }

    assert!(wrong.is_empty(), "caret off the painted end:\n{}", wrong.join("\n"));
}

/// The selection highlight is measured as the caret is: it ends where the
/// glyphs of the selected characters end.
#[test]
fn the_selection_ends_at_the_painted_end_of_the_selected_text() {
    let Some(gpu) = gpu() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    let mut r = Renderer::new(gpu.device.clone(), gpu.queue.clone(), FORMAT).expect("renderer");
    r.set_viewport_size(VIEW_W, VIEW_H);
    let mut cmd = field(LATIN, "Arial", 700, 16.0, 40);
    if let DisplayCommand::TextInput { selection, .. } = &mut cmd {
        *selection = Some((20, 40));
    }
    r.selection_probe.clear();
    r.process_command(&cmd);
    let pen = (r.pen_probe[19], r.pen_probe[39]);
    let highlight: Vec<(f32, f32)> = r.selection_probe.iter().map(|q| (q.x, q.x + q.width)).collect();
    assert_eq!(highlight.len(), 1, "{highlight:?}");
    let (x0, x1) = highlight[0];
    assert!(
        (x0 - pen.0).abs() <= 0.5 && (x1 - pen.1).abs() <= 0.5,
        "highlight {x0}..{x1}, painted {:?}",
        pen
    );
}

/// TEXTINPUT-SPACING: a field's value is drawn with its letter-spacing,
/// word-spacing and text-transform, and the caret and selection stay on the
/// glyphs drawn. Chrome 148.0.7778.216 (span widths, 16px Arial, the field's
/// text drawn as a span is), with trailing letter-spacing counted (n x ls):
const SPACED: &str = "quick brown fox jump";

fn spaced(value: &str, ls: f32, ws: f32, tt: rustkit_css::TextTransform, caret: usize) -> DisplayCommand {
    let mut cmd = field(value, "Arial", 400, 16.0, caret);
    if let DisplayCommand::TextInput { spacing, .. } = &mut cmd {
        *spacing = rustkit_layout::forms::TextInputSpacing { letter_spacing: ls, word_spacing: ws, text_transform: tt };
    }
    cmd
}

#[test]
fn the_value_is_drawn_with_its_spacing_and_transform_and_the_caret_follows() {
    let Some(gpu) = gpu() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    let mut r = Renderer::new(gpu.device.clone(), gpu.queue.clone(), FORMAT).expect("renderer");
    r.set_viewport_size(VIEW_W, VIEW_H);
    use rustkit_css::TextTransform as T;
    let mut wrong = Vec::new();
    // (label, value, letter-spacing, word-spacing, transform, Chrome width)
    let cases: [(&str, &str, f32, f32, T, f32); 11] = [
        ("base", SPACED, 0.0, 0.0, T::None, 150.297),
        ("letter-spacing 1px", SPACED, 1.0, 0.0, T::None, 170.297),
        ("word-spacing 8px", SPACED, 0.0, 8.0, T::None, 174.297),
        ("uppercase", SPACED, 0.0, 0.0, T::Uppercase, 201.781),
        ("lowercase", "QUICK BROWN FOX JUMP", 0.0, 0.0, T::Lowercase, 150.297),
        ("capitalize", "Quick bROWN 1imi foX", 0.0, 0.0, T::Capitalize, 174.250),
        ("ls 1 + ws 8 + uppercase", SPACED, 1.0, 8.0, T::Uppercase, 245.781),
        ("letter-spacing 0.17px (yahoo)", SPACED, 0.17, 0.0, T::None, 153.703),
        ("letter-spacing 0.216px (apple)", SPACED, 0.216, 0.0, T::None, 154.609),
        ("uppercase ß -> SS", "straße straße", 0.0, 0.0, T::Uppercase, 153.828),
        ("uppercase ß + letter-spacing 1px", "straße straße", 1.0, 0.0, T::Uppercase, 168.828),
    ];
    for (label, value, ls, ws, tt, chrome) in cases {
        let n = value.chars().count();
        r.process_command(&spaced(value, ls, ws, tt, 0));
        let x0 = *r.caret_probe.last().expect("a caret");
        r.process_command(&spaced(value, ls, ws, tt, n));
        let caret = *r.caret_probe.last().expect("a caret");
        let pen = *r.pen_probe.last().expect("a pen");
        let (painted, gap) = (pen - x0, caret - pen);
        if (painted - chrome).abs() > 0.5 || gap.abs() > 0.5 {
            wrong.push(format!("{label}: painted {painted:.3} vs Chrome {chrome:.3} ({:+.3}), caret gap {gap:+.3}", painted - chrome));
        }
    }

    // Mid-text through the transform: after "straß" (5 characters of the
    // value) the caret is after "STRASS" (6 drawn), 64.016 px in Chrome; a
    // selection of those 5 characters spans the same 6 glyphs.
    r.process_command(&spaced("straße straße", 0.0, 0.0, T::Uppercase, 0));
    let x0 = *r.caret_probe.last().expect("a caret");
    r.process_command(&spaced("straße straße", 0.0, 0.0, T::Uppercase, 5));
    let caret = *r.caret_probe.last().expect("a caret") - x0;
    if (caret - 64.016).abs() > 0.5 || (r.pen_probe[5] - x0 - caret).abs() > 0.5 {
        wrong.push(format!("caret after straß: {caret:.3} vs Chrome 64.016, glyph end {:.3}", r.pen_probe[5] - x0));
    }
    let mut cmd = spaced("straße straße", 0.0, 0.0, T::Uppercase, 5);
    if let DisplayCommand::TextInput { selection, .. } = &mut cmd {
        *selection = Some((0, 5));
    }
    r.selection_probe.clear();
    r.process_command(&cmd);
    let width: f32 = r.selection_probe.iter().map(|rect| rect.width).sum();
    if (width - 64.016).abs() > 0.5 {
        wrong.push(format!("selection of straß: {width:.3} vs Chrome 64.016"));
    }
    assert!(wrong.is_empty(), "spacing/transform off Chrome:\n{}", wrong.join("\n"));
}

/// The shared measure the engine's click-to-caret uses
/// (`text_control_advances`, no GPU) is the advance paint's glyph atlas
/// gives each character, for every case above.
#[test]
fn the_shared_control_measure_is_the_painted_advance() {
    let Some(gpu) = gpu() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    let mut r = Renderer::new(gpu.device.clone(), gpu.queue.clone(), FORMAT).expect("renderer");
    r.set_viewport_size(VIEW_W, VIEW_H);
    let mixed = "abc 漢字かな 😀 def 中文 ✓ → ghi";
    let black = Color::new(0, 0, 0, 1.0);
    for (text, family, weight, size) in [
        (LATIN, "Arial", 700, 16.0),
        (LATIN, "system-ui", 600, 13.333),
        (LATIN, "'Geeza Pro', sans-serif", 400, 17.0),
        (mixed, "Helvetica Neue", 400, 14.0),
        (mixed, "system-ui", 400, 16.0),
    ] {
        // Each character's advance is the pen's glyph advance plus at most a
        // pair-kerning delta (INPUT-PAIR-KERNING), and is page text's advance
        // for that character: layout's shaper, which kerns only glyphs the
        // primary face draws. Checked against layout per character, not
        // against `text_pair_kerning` and not on the run's total (deltas of
        // both signs cancel), so a delta on a fallback glyph (the first
        // face's .notdef against the fallback's advance, #1750 HOLD) shows.
        let pen = r.text_pen_advances(text, 12.0, black, size, family, weight, 0);
        let shared = text_control_advances(text, 12.0, black, size, family, weight);
        assert_eq!(pen.len(), shared.len(), "{family} {weight} {size}px");
        for (i, (p, s)) in pen.iter().zip(&shared).enumerate() {
            assert!((p - s).abs() <= size * 0.2, "{family} {size}px char {i}: pen {p}, shared {s}");
        }
        // Every size, 13.333px included: the glyph keys hold the exact size
        // (GLYPHKEY-SIZE-TRUNCATION, #1752), so the control's advances are
        // page text's there too. Geeza Pro (no Latin letters or digits:
        // Helvetica draws them, Geeza the spaces) is checked too: 496.174 in
        // both, Chrome 148 496.188.
        let mut style = rustkit_css::ComputedStyle::new();
        style.font_family = family.to_string();
        style.font_weight = rustkit_css::FontWeight(weight);
        let page = rustkit_layout::shape_line_advances(text, &style, size).expect("page text advances");
        assert_eq!(page.len(), shared.len(), "{family} {weight} {size}px");
        let off: Vec<String> = text
            .chars()
            .zip(page.iter().zip(&shared))
            .filter(|(_, (p, s))| (*p - *s).abs() > 0.05)
            .map(|(c, (p, s))| format!("{c:?} page {p:.3} control {s:.3}"))
            .collect();
        assert!(off.is_empty(), "{family} {weight} {size}px: control advances off page text's:\n{}", off.join("\n"));
    }
}

/// TEXTINPUT-PLACEHOLDER-SPACING: an empty field's placeholder is drawn
/// with the field's letter-spacing, word-spacing and text-transform, as
/// Chrome 148.0.7778.216 draws it (headless element screenshots: the
/// placeholder's ink spans exactly what the same text in a span with the
/// same style does, for each case here). Widths are the span widths
/// measured for TEXTINPUT-SPACING; the placeholder was drawn bare.
#[test]
fn the_placeholder_is_drawn_with_the_fields_spacing_and_transform() {
    let Some(gpu) = gpu() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    let mut r = Renderer::new(gpu.device.clone(), gpu.queue.clone(), FORMAT).expect("renderer");
    r.set_viewport_size(VIEW_W, VIEW_H);
    use rustkit_css::TextTransform as T;
    let mut wrong = Vec::new();
    for (label, ls, ws, tt, chrome) in [
        ("base", 0.0, 0.0, T::None, 150.297),
        ("letter-spacing 1px", 1.0, 0.0, T::None, 170.297),
        ("word-spacing 8px", 0.0, 8.0, T::None, 174.297),
        ("uppercase", 0.0, 0.0, T::Uppercase, 201.781),
        ("ls 1 + ws 8 + uppercase", 1.0, 8.0, T::Uppercase, 245.781),
    ] {
        let mut cmd = spaced("", ls, ws, tt, 0);
        if let DisplayCommand::TextInput { placeholder, .. } = &mut cmd {
            *placeholder = SPACED.to_string();
        }
        r.process_command(&cmd);
        let x0 = *r.caret_probe.last().expect("a caret");
        let painted = *r.pen_probe.last().expect("a pen") - x0;
        if (painted - chrome).abs() > 0.5 {
            wrong.push(format!("{label}: placeholder painted {painted:.3} vs Chrome {chrome:.3}"));
        }
    }
    assert!(wrong.is_empty(), "placeholder off Chrome:\n{}", wrong.join("\n"));
}

/// GLYPHKEY-SIZE-TRUNCATION (#1752) on the text-control paths CARET-ONE-RUN
/// added: at rest a control's glyphs are keyed at the exact font size, in
/// paint (`run_glyph`) and in the shared measure (`text_control_advances`).
/// Keyed in tenths, the default control size 13.333px rasterizes at 13.3,
/// 0.25% narrow: 381.39 for this line where Chrome for Testing 148 spans
/// 382.3438 (the span width `glyph::tests` pins the atlas to).
#[test]
fn a_text_controls_glyphs_are_keyed_at_the_exact_size_at_rest() {
    let Some(gpu) = gpu() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    let mut r = Renderer::new(gpu.device.clone(), gpu.queue.clone(), FORMAT).expect("renderer");
    r.set_viewport_size(VIEW_W, VIEW_H);
    const LINE: &str = "quick brown fox jumps over the lazy dog 0123456789 WiWi abcd";
    let black = Color::new(0, 0, 0, 1.0);
    let mut wrong = Vec::new();
    for family in ["Arial", "Helvetica"] {
        let painted: f32 = r.text_pen_advances(LINE, 0.0, black, 13.333, family, 400, 0).iter().sum();
        let shared: f32 = text_control_advances(LINE, 0.0, black, 13.333, family, 400).iter().sum();
        for (path, width) in [("paint", painted), ("shared measure", shared)] {
            if (width - 382.3438).abs() > 0.1 {
                wrong.push(format!("{family} 13.333px {path}: {width:.4}, Chrome 382.3438"));
            }
        }
    }
    assert!(wrong.is_empty(), "text-control glyphs keyed off the exact size:\n{}", wrong.join("\n"));
}

/// #1752 R1 nit 3: a control whose font-size changes frame to frame. Paint
/// follows the size history: the size that arrives while sizes change
/// draws in tenths (13.333px at 13.3), keeps that key on the next frame,
/// and is exact the frame after. The shared measure, which has no history,
/// is exact on every frame (the known gap while a size animates: paint's
/// tenths rasters sit at exact positions).
#[test]
fn a_control_whose_size_changes_paints_by_the_history_and_measures_exact() {
    let Some(gpu) = gpu() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    const LINE: &str = "quick brown fox jumps over the lazy dog 0123456789 WiWi abcd";
    let black = Color::new(0, 0, 0, 1.0);
    let sum = |v: Vec<f32>| v.iter().sum::<f32>();
    let mut rest = Renderer::new(gpu.device.clone(), gpu.queue.clone(), FORMAT).expect("renderer");
    let exact = sum(rest.text_pen_advances(LINE, 0.0, black, 13.333, "Arial", 400, 0));
    let tenths = sum(rest.text_pen_advances(LINE, 0.0, black, 13.3, "Arial", 400, 0));
    assert!((exact - tenths).abs() > 0.5, "13.333 and 13.3 draw apart: {exact} vs {tenths}");

    let mut r = Renderer::new(gpu.device.clone(), gpu.queue.clone(), FORMAT).expect("renderer");
    let mut painted = Vec::new();
    for size in [13.0f32, 13.2, 13.333, 13.333, 13.333] {
        r.size_history.begin_frame();
        painted.push(sum(r.text_pen_advances(LINE, 0.0, black, size, "Arial", 400, 0)));
        let measured = sum(text_control_advances(LINE, 0.0, black, size, "Arial", 400));
        let at_rest = sum(rest.text_pen_advances(LINE, 0.0, black, size, "Arial", 400, 0));
        assert!((measured - at_rest).abs() < 0.001, "{size}px measures {measured}, exact {at_rest}");
    }
    let close = |a: f32, b: f32| (a - b).abs() < 0.001;
    assert!(close(painted[2], tenths), "arriving while sizes change: {} want tenths {tenths}", painted[2]);
    assert!(close(painted[3], tenths), "the next frame keeps its key: {} want {tenths}", painted[3]);
    assert!(close(painted[4], exact), "settled: {} want exact {exact}", painted[4]);
}

/// INPUT-PAIR-KERNING: a text control's run is pair-kerned, as page text and
/// Chrome's inputs are. Chrome for Testing 148.0.7778.216 draws an input's
/// value with the ink of the kerned span (Arial "AVATAR Wolf To." ink
/// 0..119 in both; with `font-kerning: none` 0..126), so the run's width
/// is the kerned span's `getBoundingClientRect().width`. The run summed
/// per-character raster advances with no kerning: 60 kerning-heavy
/// characters were 30 px wider than Chrome's (and bestbuy's footer input
/// +11.7 px, ZeuzGb 12-07).
#[test]
#[cfg(target_os = "macos")]
fn the_text_control_run_is_pair_kerned_as_in_chrome() {
    // 60 characters of kerning pairs and no ligature candidates (Chrome
    // draws them with ligatures off at the same width).
    const LONG: &str = "AVA To Wa Ty Yo We Av Ta Pa Yu LT AWAY Tokyo LTAV yo. AVATAR";
    let mut wrong = Vec::new();
    for (family, size, text, chrome) in [
        ("Arial", 16.0, "AVATAR Wolf To.", 120.922),
        ("Arial", 16.0, LONG, 484.109),
        ("Helvetica", 16.0, "AVATAR Wolf To.", 120.969),
        ("Helvetica", 16.0, LONG, 484.344),
        ("Times New Roman", 16.0, "AVATAR Wolf To.", 119.156),
        ("Times New Roman", 16.0, LONG, 465.234),
    ] {
        let ours: f32 = text_control_advances(text, 0.0, Color::BLACK, size, family, 400).iter().sum();
        if (ours - chrome).abs() > 0.5 {
            wrong.push(format!("{family} {size}px {:?}: {ours:.3}, Chrome {chrome:.3}", text.chars().take(6).collect::<String>()));
        }
    }
    assert!(wrong.is_empty(), "text control runs off Chrome's kerned width:\n{}", wrong.join("\n"));
}
