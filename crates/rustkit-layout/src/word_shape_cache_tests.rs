//! WORD-SHAPE-CACHE: a page's first layout must shape each distinct word about once, not every
//! line, window and painted line.
//!
//! The first pass of census2x's text page and of real prose is mostly shaping (79% of the load's
//! samples on 2.6M characters of prose, 99% on the generated page), and most of that is Core
//! Text's kerning line (`kerning_deltas`, 55-66%). Wrapping shapes an overflow window and then the
//! line, and the display list shapes the line again, each a new string, so the whole text reaches
//! Core Text about three times, although 81-90% of the words on a real-prose page repeat an
//! earlier word (99% on the generated page). Blink shapes simple text word by word through a
//! per-font word cache (CachingWordShaper / ShapeCache).
//!
//! The count here is characters handed to the platform shaper (`platform_shaped_chars`, after
//! every memo), over a layout and a display list. Run by `cargo test -p rustkit-layout` (CI's f1
//! test job).

use super::*;
use crate::text::platform_shaped_chars;

/// Natural prose (from `float_line_wrap_tests`).
const PARA: &str = "A web browser is an application for accessing websites. When a user \
                    requests a web page from a particular website, the browser retrieves \
                    its files from a web server and then displays the page on the user's \
                    screen. Browsers run on a range of devices, including desktops, \
                    laptops, tablets, and smartphones, and the most used one is Chrome.";

const PARAGRAPHS: usize = 150;

/// Paragraph `i`: PARA's words rotated by `i` and numbered, so no two paragraphs (or lines) are
/// the same string but the words are.
fn paragraph(i: usize) -> String {
    let words: Vec<&str> = PARA.split_whitespace().collect();
    let k = i % words.len();
    let rotated: Vec<&str> = words[k..]
        .iter()
        .chain(words[..k].iter())
        .copied()
        .collect();
    format!("Paragraph {i}: {}", rotated.join(" "))
}

fn page() -> LayoutBox {
    let mut body = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    for i in 0..PARAGRAPHS {
        let mut p = LayoutBox::new(BoxType::Block, ComputedStyle::new());
        p.children = vec![LayoutBox::new(
            BoxType::Text(paragraph(i)),
            ComputedStyle::new(),
        )];
        body.children.push(p);
    }
    body
}

/// The characters of the page's distinct words (and one space).
fn distinct_word_chars() -> usize {
    let mut seen = std::collections::HashSet::new();
    let mut n = 1;
    for i in 0..PARAGRAPHS {
        for w in paragraph(i).split(' ') {
            if seen.insert(w.to_string()) {
                n += w.chars().count();
            }
        }
    }
    n
}

#[test]
fn a_first_layout_shapes_each_distinct_word_about_once() {
    let mut body = page();
    let total: usize = (0..PARAGRAPHS).map(|i| paragraph(i).chars().count()).sum();
    let words = distinct_word_chars();
    // The face is probed here, on this thread, so the count is the same every run (in the
    // browser a system face's probe runs off the layout thread: see
    // `a_system_face_is_probed_off_the_layout_thread`).
    crate::text::WORD_PROBE_INLINE.with(|c| c.set(true));
    let before = platform_shaped_chars();
    let cb = Dimensions {
        content: Rect::new(0.0, 0.0, 400.0, 0.0),
        ..Default::default()
    };
    let mut mc = MarginCollapseContext::new();
    let mut fc = FloatContext::new();
    body.layout_with_collapse(&cb, &mut mc, &mut fc);
    let list = DisplayList::build(&body);
    assert!(!list.commands.is_empty(), "the page paints");
    let shaped = platform_shaped_chars() - before;
    if crate::text::word_shape_mode_is_verify() {
        // Verify mode shapes every stored run whole as well: nothing to count.
        return;
    }
    eprintln!(
        "{PARAGRAPHS} paragraphs, {total} characters, {words} in distinct words: the first \
         layout and display list handed {shaped} characters to the platform shaper"
    );
    // Each distinct word once, the face's probe (a few thousand characters), and room for text
    // that is not shaped word by word; far below the text's own length.
    let stored = crate::text::word_store_bytes();
    assert!(
        stored > 0 && stored <= crate::text::WORD_SHAPE_MEMO_BYTES,
        "the word store holds {stored} bytes"
    );
    assert!(
        shaped <= 4 * words + 4_000,
        "the first layout shaped {shaped} characters through the platform shaper for \
         {words} characters of distinct words ({total} characters of text)"
    );
}

fn chain(family: &str) -> crate::text::FontFamilyChain {
    crate::text::FontFamilyChain {
        primary: family.into(),
        fallbacks: vec![],
    }
}

const FAMILIES: [&str; 8] = [
    "Times",
    "Helvetica",
    "Arial",
    "Georgia",
    "Verdana",
    "Menlo",
    "-apple-system",
    "sans-serif",
];

/// The fonts pages use most kern with a space only by pairs, which the word shaper carries: they
/// shape word by word (Times, Helvetica and Arial kern " A", "T " and the like).
#[test]
fn the_common_system_fonts_shape_word_by_word() {
    for family in FAMILIES {
        assert!(
            crate::text::TextShaper::new().word_safe_for_test(&chain(family), 16.0),
            "{family} shapes word by word"
        );
    }
}

/// A small deterministic generator (no dependency).
struct Lcg(u64);
impl Lcg {
    fn next(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 33) as usize) % n
    }
}

/// Composed from words, a run is the run shaping it whole gives, glyph for glyph and float for
/// float: prose, punctuation, Latin-1, runs of spaces, leading and trailing spaces, and random
/// strings over every word-shapeable character (every pair across a space), in several fonts,
/// sizes, weights and styles.
#[test]
fn a_run_composed_from_words_is_the_run_shaped_whole() {
    use rustkit_css::{FontStretch, FontStyle, FontWeight};
    let shapeable: Vec<char> = (0x21u32..0x2100)
        .filter_map(char::from_u32)
        .filter(|&c| {
            matches!(c, '\u{21}'..='\u{7E}' | '\u{A1}'..='\u{AC}' | '\u{AE}'..='\u{FF}'
                | '\u{2013}' | '\u{2014}' | '\u{2018}' | '\u{2019}' | '\u{201C}' | '\u{201D}'
                | '\u{2026}')
        })
        .collect();
    let mut rng = Lcg(20261203);
    let mut texts: Vec<String> = vec![
        PARA.to_string(),
        paragraph(7),
        "\u{201C}Quoted,\u{201D} she said \u{2014} \u{2018}AV To Ty\u{2019} \u{2026} (fin).".into(),
        "Caf\u{E9} na\u{EF}ve \u{C5}ngstr\u{F6}m \u{C6}sir \u{BF}Qu\u{E9}? \u{A1}S\u{ED}! 50\u{B0} \u{A9} 2026".into(),
        "  two  spaces, then   three   ".into(),
        " A T V W Y . , ; : f j ' \" ".into(),
    ];
    for _ in 0..300 {
        let words = 2 + rng.next(10);
        let t: Vec<String> = (0..words)
            .map(|_| {
                (0..1 + rng.next(6))
                    .map(|_| shapeable[rng.next(shapeable.len())])
                    .collect()
            })
            .collect();
        texts.push(t.join(" "));
    }
    let shaper = crate::text::TextShaper::new();
    let mut checked = 0;
    for family in FAMILIES {
        for (size, weight, style) in [
            (16.0, 400, FontStyle::Normal),
            (13.0, 700, FontStyle::Normal),
            (23.5, 400, FontStyle::Italic),
        ] {
            for text in &texts {
                let composed = shaper.shape_by_words_for_test(
                    text,
                    &chain(family),
                    FontWeight(weight),
                    style,
                    size,
                );
                let whole = shaper
                    .shape_whole_for_test(
                        text,
                        &chain(family),
                        FontWeight(weight),
                        style,
                        FontStretch::Normal,
                        size,
                    )
                    .expect("shapes");
                // A part with a fallback face's extents is shaped whole; anything else composes.
                if let Some(run) = composed {
                    assert_eq!(
                        format!("{run:?}"),
                        format!("{whole:?}"),
                        "{family} {size}px {weight} {style:?}: {text:?}"
                    );
                    checked += 1;
                }
            }
        }
    }
    eprintln!("{checked} composed runs equal their whole shapes");
    assert!(
        checked > texts.len() * FAMILIES.len() * 2,
        "most runs compose ({checked})"
    );
}

/// A run of one word is the word memo's, which is the word shaped whole.
#[test]
fn one_word_is_the_word_memos_and_shaped_whole() {
    use rustkit_css::{FontStretch, FontStyle, FontWeight};
    let shaper = crate::text::TextShaper::new();
    for word in ["oneword", "AVATAR", "f", "co-operate,", "Caf\u{E9}"] {
        let memo = shaper
            .shape_by_words_for_test(
                word,
                &chain("Times"),
                FontWeight(400),
                FontStyle::Normal,
                16.0,
            )
            .expect("a word-shapeable word is the word memo's");
        let whole = shaper
            .shape_whole_for_test(
                word,
                &chain("Times"),
                FontWeight(400),
                FontStyle::Normal,
                FontStretch::Normal,
                16.0,
            )
            .expect("shapes");
        assert_eq!(format!("{memo:?}"), format!("{whole:?}"), "{word:?}");
    }
}

/// Text outside the word-shapeable set is shaped whole: other scripts, combining marks, emoji,
/// joiners, no-break spaces.
#[test]
fn complex_text_is_shaped_whole() {
    use rustkit_css::{FontStyle, FontWeight};
    let shaper = crate::text::TextShaper::new();
    for text in [
        "\u{41F}\u{440}\u{438}\u{432}\u{435}\u{442} \u{43C}\u{438}\u{440}",
        "e\u{301}t\u{E9} combining",
        "coffee \u{2615} break",
        "family \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} here",
        "no\u{A0}break here",
        "\u{5E9}\u{5DC}\u{5D5}\u{5DD} world",
    ] {
        assert!(
            shaper
                .shape_by_words_for_test(
                    text,
                    &chain("Times"),
                    FontWeight(400),
                    FontStyle::Normal,
                    16.0
                )
                .is_none(),
            "{text:?} is shaped whole"
        );
    }
}

/// A web font installed under a family name is shaped from that face's own words (this thread's,
/// keyed by its web-font generation); when the set is cleared the system face's words answer
/// again. Each answer is the run shaped whole.
#[test]
fn a_web_font_under_a_family_name_has_its_own_words() {
    use rustkit_css::{FontStretch, FontStyle, FontWeight};
    let shaper = crate::text::TextShaper::new();
    let text = "Hello wide world";
    let both = |label: &str| {
        let words = shaper
            .shape_by_words_for_test(
                text,
                &chain("Helvetica"),
                FontWeight(400),
                FontStyle::Normal,
                16.0,
            )
            .expect("composes");
        let whole = shaper
            .shape_whole_for_test(
                text,
                &chain("Helvetica"),
                FontWeight(400),
                FontStyle::Normal,
                FontStretch::Normal,
                16.0,
            )
            .expect("shapes");
        assert_eq!(format!("{words:?}"), format!("{whole:?}"), "{label}");
        words.metrics.width
    };
    let system = both("the system face");
    let installed = rustkit_text::webfonts::install(
        "word-store-web-face",
        &[rustkit_text::webfonts::WebFontFace {
            family: "Helvetica".into(),
            weight: 400,
            italic: false,
            data: std::sync::Arc::new(
                include_bytes!("../../rustkit-text/tests/fixtures/Ahem.ttf").to_vec(),
            ),
            unicode_range: Vec::new(),
        }],
    );
    assert_eq!(installed, 1, "Ahem installs");
    let web = both("Ahem under the name Helvetica");
    // Ahem: every glyph is 1em, so 16 characters at 16px.
    assert_eq!(
        web,
        16.0 * 16.0,
        "the web face's words, not the system face's"
    );
    rustkit_text::webfonts::clear();
    assert_eq!(both("the system face again"), system);
}

/// Wait for `face`'s off-thread probe: long calls warm the face past
/// `WORD_SHAPE_WARMUP_CHARS` and starts the probe without shaping anything on this thread; then
/// `text` is asked again until it comes back composed.
fn composed_after_background_probe(
    shaper: &crate::text::TextShaper,
    face: &crate::text::FontFamilyChain,
    weight: rustkit_css::FontWeight,
    style: rustkit_css::FontStyle,
    size: f32,
    text: &str,
) -> crate::text::ShapedRun {
    // Runs of 10,000 characters (under WORD_COMPOSE_MAX_UNITS), enough of them to warm the face.
    let long = "warm ".repeat(2_000);
    let before = platform_shaped_chars();
    for _ in 0..crate::text::WORD_SHAPE_WARMUP_CHARS / long.len() + 1 {
        assert!(shaper
            .shape_by_words_warm_for_test(&long, face, weight, style, size)
            .is_none());
    }
    assert!(
        shaper
            .shape_by_words_warm_for_test(text, face, weight, style, size)
            .is_none(),
        "whole while the probe runs"
    );
    assert_eq!(
        platform_shaped_chars() - before,
        0,
        "the probe ran off this thread"
    );
    let started = std::time::Instant::now();
    loop {
        if let Some(run) = shaper.shape_by_words_warm_for_test(text, face, weight, style, size) {
            return run;
        }
        assert!(
            started.elapsed().as_secs() < 20,
            "the background probe never answered"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// A face is probed off the layout thread once it has warmed up: until then, and while the probe
/// runs, its runs are shaped whole and this thread shapes no probe; then runs are composed. No
/// layout waits on the probe, and a small page never starts one.
#[test]
fn a_system_face_is_probed_off_the_layout_thread() {
    use rustkit_css::{FontStretch, FontStyle, FontWeight};
    let shaper = crate::text::TextShaper::new();
    // A face no other test shapes (the answer is kept for the process).
    let face = chain("Verdana");
    let (weight, style, size) = (FontWeight(700), FontStyle::Italic, 13.0);
    let text = "probe me off the thread";
    let composed = composed_after_background_probe(&shaper, &face, weight, style, size, text);
    let whole = shaper
        .shape_whole_for_test(text, &face, weight, style, FontStretch::Normal, size)
        .expect("shapes");
    assert_eq!(format!("{composed:?}"), format!("{whole:?}"));
}

/// A web face's probe runs on a thread given this thread's web-font set, and its answer reaches
/// this thread: the composed run is the web face's (Ahem: 1em a glyph) and equals the whole shape.
#[test]
fn a_web_face_is_probed_off_the_layout_thread_with_this_threads_fonts() {
    use rustkit_css::{FontStretch, FontStyle, FontWeight};
    let shaper = crate::text::TextShaper::new();
    let installed = rustkit_text::webfonts::install(
        "word-probe-web-face",
        &[rustkit_text::webfonts::WebFontFace {
            family: "WordProbeWebFace".into(),
            weight: 400,
            italic: false,
            data: std::sync::Arc::new(
                include_bytes!("../../rustkit-text/tests/fixtures/Ahem.ttf").to_vec(),
            ),
            unicode_range: Vec::new(),
        }],
    );
    assert_eq!(installed, 1, "Ahem installs");
    let face = chain("WordProbeWebFace");
    let text = "web face words";
    let composed = composed_after_background_probe(
        &shaper,
        &face,
        FontWeight(400),
        FontStyle::Normal,
        10.0,
        text,
    );
    let whole = shaper
        .shape_whole_for_test(
            text,
            &face,
            FontWeight(400),
            FontStyle::Normal,
            FontStretch::Normal,
            10.0,
        )
        .expect("shapes");
    assert_eq!(
        composed.metrics.width,
        10.0 * text.chars().count() as f32,
        "the web face's words"
    );
    assert_eq!(format!("{composed:?}"), format!("{whole:?}"));
    rustkit_text::webfonts::clear();
}

/// Verify mode (RUSTKIT_WORD_SHAPE=verify) catches a composed run that differs from the whole
/// shape in any bit: here the width, by 1/1024 px.
#[test]
#[should_panic(expected = "WORD-SHAPE-CACHE verify")]
fn verify_mode_refuses_a_composed_run_that_differs_from_the_whole_shape() {
    use rustkit_css::{FontStretch, FontStyle, FontWeight};
    let shaper = crate::text::TextShaper::new();
    let whole = shaper
        .shape_whole_for_test(
            "verify these words",
            &chain("Helvetica"),
            FontWeight(400),
            FontStyle::Normal,
            FontStretch::Normal,
            16.0,
        )
        .expect("shapes");
    let mut composed = whole.clone();
    composed.metrics.width += 1.0 / 1024.0;
    crate::text::word_shape_verify("verify these words", &composed, &whole);
}

/// The output does not depend on whether a run came from the word store: a page laid out and
/// painted in verify mode at three widths (every run taken from the store is also shaped whole
/// and compared glyph by glyph, position by position, advance by advance) does not panic, and
/// the store was used.
#[test]
fn a_page_in_verify_mode_shapes_every_stored_run_as_the_whole_shaper_does() {
    crate::text::WORD_SHAPE_VERIFY.with(|v| v.set(true));
    crate::text::WORD_PROBE_INLINE.with(|c| c.set(true));
    for width in [250.0, 400.0, 700.0] {
        let mut body = page();
        let cb = Dimensions {
            content: Rect::new(0.0, 0.0, width, 0.0),
            ..Default::default()
        };
        let mut mc = MarginCollapseContext::new();
        let mut fc = FloatContext::new();
        body.layout_with_collapse(&cb, &mut mc, &mut fc);
        assert!(!DisplayList::build(&body).commands.is_empty());
    }
    assert!(
        crate::text::word_store_bytes() > 0,
        "runs came from the word store"
    );
    crate::text::WORD_SHAPE_VERIFY.with(|v| v.set(false));
}

/// Core Text kerns no pair in a line longer than `WORD_COMPOSE_MAX_UNITS` (10,240 UTF-16 units),
/// so the word shaper composes runs up to that length, which then equal the whole shape kerned,
/// and shapes longer runs whole, unkerned as before. Found by verify mode on
/// `wrapping_against_the_window_breaks_where_the_whole_text_does` (35,840 characters of pre-wrap
/// text: "11" at 2,535 kerned when composed, not when shaped whole).
#[test]
fn a_run_longer_than_core_text_kerns_is_shaped_whole() {
    use rustkit_css::{FontStretch, FontStyle, FontWeight};
    crate::text::WORD_PROBE_INLINE.with(|c| c.set(true));
    let shaper = crate::text::TextShaper::new();
    let f = chain("Arial");
    let max = crate::text::WORD_COMPOSE_MAX_UNITS;
    let text = |n: usize| -> String {
        let mut t = String::from("11 ");
        while t.len() < n {
            t.push_str("word ");
        }
        t.truncate(n);
        t
    };
    let whole = |t: &str| {
        shaper
            .shape_whole_for_test(
                t,
                &f,
                FontWeight(400),
                FontStyle::Normal,
                FontStretch::Normal,
                13.0,
            )
            .expect("shapes")
    };
    let at_limit = text(max);
    let composed = shaper
        .shape_by_words_for_test(&at_limit, &f, FontWeight(400), FontStyle::Normal, 13.0)
        .expect("a run of 10,240 units is composed");
    let kerned = whole(&at_limit);
    assert_eq!(format!("{composed:?}"), format!("{kerned:?}"));
    assert!(
        kerned.glyphs[0].advance < whole("1").glyphs[0].advance,
        "\"11\" is kerned at the limit"
    );
    let past = text(max + 1);
    assert!(
        shaper
            .shape_by_words_for_test(&past, &f, FontWeight(400), FontStyle::Normal, 13.0)
            .is_none(),
        "a run of 10,241 units is shaped whole"
    );
    // Windows: DirectWrite-side shaping kerns the whole run at any length; only Core Text stops.
    #[cfg(not(windows))]
    assert_eq!(
        whole(&past).glyphs[0].advance,
        whole("1").glyphs[0].advance,
        "Core Text does not kern it"
    );
}
