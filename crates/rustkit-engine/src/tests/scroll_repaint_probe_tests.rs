//! SCROLL-LAG-2 (a): what a pure scroll-offset change costs, in counters. The owner's frame log
//! (release build, 2026-12-10) shows scroll frames over budget on every site: wikipedia builds its
//! display list again on almost every scroll frame, yahoo and autotrader turn their whole
//! retained list into quads again (68k and 115k quads a frame).
//!
//! Each step scrolls a headless view by `STEP_PX` the way a wheel does (`scroll_view`: the frame
//! at the new offset, then the page hears the scroll), gives the page one 16 ms live turn, and
//! draws the view's list at its new offset with the renderer's measure mode on, as the window's
//! presenter would. Per step it records:
//!
//! - page side (work counters): display lists built and their items, elements restyled, layout
//!   passes, and which path built a list (relayouts, animation frames painted, layouts skipped,
//!   relists over the same boxes);
//! - the draw (`FrameStats`): commands, culled, quads handed to the GPU, quads with no pixel in
//!   the viewport, vertex/index bytes uploaded, flushes and submits; and quads by command kind.
//!
//! Counters only; the draw's CPU time is printed for reference, not compared. Run:
//! `cargo test --release -p rustkit-engine --features headless --lib -- --ignored scroll_repaint_probe --nocapture`
//! Fixed pages are built in. `SCROLL_PROBE_URL` adds a page (with `SCROLL_PROBE_PROXY`, a HAR
//! replay server on 127.0.0.1, so no network); `SCROLL_PROBE_OUT` writes the steps as JSON lines.

use super::*;
use crate::script_net_tests::serve_routes;
use std::io::Write as _;

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 800;
const STEP_PX: f32 = 100.0;
const STEPS: usize = 30;

/// A long article: text runs, a few headings and links (a wikipedia-like page).
fn article() -> String {
    let words = "the quick brown fox jumps over the lazy dog while a scroll moves the page ";
    let mut body = String::from("<h1>Article</h1>");
    for i in 0..600 {
        if i % 20 == 0 {
            body += &format!("<h2>Section {i}</h2>");
        }
        body += &format!("<p>{} <a href='#a{i}'>link {i}</a> {}</p>", words.repeat(3), words.repeat(2));
    }
    format!(
        "<html><head><style>body{{margin:0;font:16px/1.5 sans-serif}} p,h1,h2{{margin:0 24px 12px}}</style></head>\
         <body>{body}</body></html>"
    )
}

/// A card feed: rounded, shadowed, gradient-headed cards with text, a sticky header and a fixed
/// bar (a yahoo/autotrader-like page).
fn feed() -> String {
    let mut cards = String::new();
    for i in 0..400 {
        cards += &format!(
            "<div class='c'><div class='h'></div><b>Story {i}: a headline that wraps onto a second line</b>\
             <p>Summary text of the story with a few more words to fill two lines of a card.</p>\
             <span class='t'>tag</span><span class='t'>tag two</span></div>"
        );
    }
    format!(
        "<html><head><style>body{{margin:0;font:14px/1.4 sans-serif}} \
         header{{position:sticky;top:0;height:56px;background:#fff;box-shadow:0 2px 4px rgba(0,0,0,.2)}} \
         nav{{position:fixed;bottom:0;left:0;right:0;height:40px;background:#333}} \
         main{{display:flex;flex-wrap:wrap;gap:16px;padding:16px}} \
         .c{{width:280px;border-radius:10px;box-shadow:0 1px 4px rgba(0,0,0,.25);border:1px solid #ddd;overflow:hidden}} \
         .h{{height:120px;background:linear-gradient(135deg,#36c,#9cf)}} \
         .t{{display:inline-block;margin:4px;padding:2px 8px;border-radius:12px;background:#eee}}</style></head>\
         <body><header>Header</header><main>{cards}</main><nav></nav></body></html>"
    )
}

struct Loaded {
    engine: Engine,
    view: EngineViewId,
    _server: Option<crate::script_net_tests::Server>,
}

fn load(url: Option<Url>, page: Option<String>, proxy: Option<Url>) -> Loaded {
    let (server, url) = match (url, page) {
        (Some(url), _) => (None, url),
        (None, Some(page)) => {
            let server = serve_routes(vec![("/", "text/html", page)]);
            let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
            (Some(server), url)
        }
        (None, None) => unreachable!(),
    };
    // A replayed page's running script is stopped where the app stops it (30 s), as parity-capture's `--url`
    // captures do (REPLAY-INTERRUPT-DEFAULT): a page script that never ends (wordpress, 16 GB) is
    // stopped instead of holding the probe.
    let replay = proxy.is_some();
    let config = EngineConfig {
        replay_proxy: proxy,
        interrupt_scripts_at_budget: replay,
        live_script_stop_ms: replay.then_some(LIVE_SCRIPT_STOP_MS),
        ..EngineConfig::default()
    };
    let mut engine = Engine::new(config).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: WIDTH, height: HEIGHT })
        .expect("view");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    // Let the page settle: its load-time timers and images.
    for _ in 0..20 {
        rt.block_on(engine.pump_live(view, 50));
    }
    Loaded { engine, view, _server: server }
}

#[derive(Default, Clone)]
struct Step {
    offset: f32,
    display_lists: u64,
    display_items: u64,
    elements_restyled: u64,
    layout_passes: u64,
    relayouts: u32,
    animation_frames: u32,
    layouts_skipped: u32,
    relists: u32,
    list_rebuilt: bool,
    stats: rustkit_renderer::FrameStats,
    kinds: Vec<(&'static str, rustkit_renderer::KindStats)>,
    draw_ms: f64,
}

fn probe(name: &str, mut loaded: Loaded, out: &mut Option<std::fs::File>) {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let (engine, view) = (&mut loaded.engine, loaded.view);
    crate::work_counters::force_on_for_this_thread(true);
    if let Some(r) = engine.presenter.as_mut().and_then(|p| p.renderer_mut()) {
        r.set_measure(true);
    }
    let max = engine.views[&view].max_scroll_offset.1;
    let mut steps = Vec::new();
    for _ in 0..STEPS {
        let before = crate::work_counters::work_counters().unwrap();
        let rs = engine.views[&view].relayout_stats.clone();
        let list_before = engine.views[&view].display_list.clone();
        if !engine.scroll_view(view, 0.0, -STEP_PX).unwrap_or(false) {
            break;
        }
        rt.block_on(engine.pump_live(view, 16));
        let after = crate::work_counters::work_counters().unwrap().since(&before);
        let v = &engine.views[&view];
        let rs2 = &v.relayout_stats;
        let list = v.display_list.clone().expect("display list");
        let (offset, viewhost_id) = (v.scroll_offset, v.viewhost_id);
        let rebuilt = !list_before.as_ref().is_some_and(|b| Arc::ptr_eq(b, &list));
        let mut step = Step {
            offset: offset.1,
            display_lists: after.display_lists,
            display_items: after.display_items,
            elements_restyled: after.elements_restyled,
            layout_passes: after.layout_passes,
            relayouts: rs2.relayouts.saturating_sub(rs.relayouts),
            animation_frames: rs2.animation_frames_painted.saturating_sub(rs.animation_frames_painted),
            layouts_skipped: rs2.layouts_skipped.saturating_sub(rs.layouts_skipped),
            relists: rs2.relists.saturating_sub(rs.relists),
            list_rebuilt: rebuilt,
            ..Step::default()
        };
        let presenter = engine.presenter.as_mut().expect("presenter");
        let t = std::time::Instant::now();
        presenter.draw_scrolled(viewhost_id, &list, offset, None).expect("draw");
        step.draw_ms = t.elapsed().as_secs_f64() * 1e3;
        presenter.wait_for_gpu();
        let r = presenter.renderer_mut().expect("renderer");
        step.stats = r.last_frame_stats();
        step.kinds = r.last_kind_stats();
        steps.push(step);
    }
    crate::work_counters::force_on_for_this_thread(false);
    report(name, max, &steps, out);
}

fn median<T: Copy + PartialOrd>(mut v: Vec<T>) -> T {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
}

fn report(name: &str, max: f32, steps: &[Step], out: &mut Option<std::fs::File>) {
    println!("\n== {name}: max scroll {max:.0} px, {} steps of {STEP_PX} px", steps.len());
    if steps.is_empty() {
        println!("   (did not scroll)");
        return;
    }
    let m = |f: &dyn Fn(&Step) -> f64| median(steps.iter().map(f).collect::<Vec<f64>>());
    let rebuilt = steps.iter().filter(|s| s.list_rebuilt).count();
    println!(
        "   page: list rebuilt on {rebuilt}/{} steps; per step median display_lists {} items {} restyled {} layout_passes {}; \
         totals relayouts {} animation_frames {} layouts_skipped {} relists {}",
        steps.len(),
        m(&|s| s.display_lists as f64),
        m(&|s| s.display_items as f64),
        m(&|s| s.elements_restyled as f64),
        m(&|s| s.layout_passes as f64),
        steps.iter().map(|s| s.relayouts).sum::<u32>(),
        steps.iter().map(|s| s.animation_frames).sum::<u32>(),
        steps.iter().map(|s| s.layouts_skipped).sum::<u32>(),
        steps.iter().map(|s| s.relists).sum::<u32>(),
    );
    println!(
        "   draw: median commands {} culled {} quads {} offscreen {} bytes_uploaded {} batch_flushes {} submits {} | cpu {:.2} ms (reference)",
        m(&|s| s.stats.commands as f64),
        m(&|s| s.stats.culled as f64),
        m(&|s| s.stats.quads as f64),
        m(&|s| s.stats.quads_offscreen as f64),
        m(&|s| s.stats.bytes_uploaded as f64),
        m(&|s| s.stats.batch_flushes as f64),
        m(&|s| s.stats.submits as f64),
        m(&|s| s.draw_ms),
    );
    println!(
        "   bake: median draws {} | mean quads {:.0} | totals gradient_bakes {} texels {} bake {:.2} ms",
        m(&|s| s.stats.draws as f64),
        steps.iter().map(|s| s.stats.quads as f64).sum::<f64>() / steps.len() as f64,
        steps.iter().map(|s| s.stats.gradient_bakes).sum::<u64>(),
        steps.iter().map(|s| s.stats.gradient_bake_texels).sum::<u64>(),
        steps.iter().map(|s| s.stats.gradient_bake_ns).sum::<u64>() as f64 / 1e6,
    );
    // Quads by command kind, summed over the steps, largest first.
    let mut kinds: std::collections::BTreeMap<&str, rustkit_renderer::KindStats> = Default::default();
    for s in steps {
        for (k, v) in &s.kinds {
            let e = kinds.entry(k).or_default();
            e.drawn += v.drawn;
            e.culled += v.culled;
            e.quads += v.quads;
        }
    }
    let mut kinds: Vec<_> = kinds.into_iter().collect();
    kinds.sort_by_key(|(_, v)| std::cmp::Reverse(v.quads));
    let n = steps.len() as u64;
    for (k, v) in kinds.iter().take(12) {
        println!(
            "     {k:<22} per step: drawn {:>7} culled {:>7} quads {:>8}",
            v.drawn / n,
            v.culled / n,
            v.quads / n
        );
    }
    if let Some(f) = out.as_mut() {
        for (i, s) in steps.iter().enumerate() {
            let kinds: Vec<String> = s
                .kinds
                .iter()
                .map(|(k, v)| format!("\"{k}\":[{},{},{}]", v.drawn, v.culled, v.quads))
                .collect();
            let _ = writeln!(
                f,
                "{{\"page\":\"{name}\",\"step\":{i},\"offset\":{},\"list_rebuilt\":{},\"display_lists\":{},\"display_items\":{},\
                 \"elements_restyled\":{},\"layout_passes\":{},\"relayouts\":{},\"animation_frames\":{},\"layouts_skipped\":{},\
                 \"relists\":{},\"commands\":{},\"culled\":{},\"quads\":{},\"quads_offscreen\":{},\"bytes_uploaded\":{},\
                 \"batch_flushes\":{},\"submits\":{},\"draw_ms\":{:.3},\"kinds\":{{{}}}}}",
                s.offset,
                s.list_rebuilt,
                s.display_lists,
                s.display_items,
                s.elements_restyled,
                s.layout_passes,
                s.relayouts,
                s.animation_frames,
                s.layouts_skipped,
                s.relists,
                s.stats.commands,
                s.stats.culled,
                s.stats.quads,
                s.stats.quads_offscreen,
                s.stats.bytes_uploaded,
                s.stats.batch_flushes,
                s.stats.submits,
                s.draw_ms,
                kinds.join(",")
            );
        }
    }
}

#[test]
#[ignore = "SCROLL-LAG-2 counters, run by hand"]
fn scroll_repaint_probe() {
    let mut out = std::env::var("SCROLL_PROBE_OUT").ok().map(|p| std::fs::File::create(p).expect("out"));
    probe("article", load(None, Some(article()), None), &mut out);
    probe("feed", load(None, Some(feed()), None), &mut out);
    if let Ok(urls) = std::env::var("SCROLL_PROBE_URL") {
        // Unset or empty: no proxy (an empty value is how a job leaves it off).
        let proxy = std::env::var("SCROLL_PROBE_PROXY")
            .ok()
            .filter(|p| !p.trim().is_empty())
            .map(|p| Url::parse(&p).expect("proxy url"));
        for url in urls.split_whitespace() {
            let url = Url::parse(url).expect("url");
            probe(url.as_str(), load(Some(url.clone()), None, proxy.clone()), &mut out);
        }
    }
}
