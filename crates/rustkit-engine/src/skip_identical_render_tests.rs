//! SKIP-IDENTICAL-RENDER: a relayout whose frame is the one already presented (the same display list,
//! scroll, viewport, fonts, background, and no image still loading, no video or GPU canvas whose content
//! lives outside the list) is committed but not drawn again. On shield-off yahoo 74% of commits were such
//! frames, about 4.5 s of render per 60 s on legion5 (UNCHANGED-FRAME-COUNT, 2026-12-06).
//!
//! Anything the list does not hold, or that this check does not know, draws.

use std::sync::Arc;

use super::*;
use crate::script_net_tests::serve_routes;

const PAGE: &str = "<html><head><style>body{margin:0} #box{width:100px;height:100px;background:#c00}\
    </style></head><body><div id=box></div></body></html>";

fn load() -> (Engine, EngineViewId, crate::script_net_tests::Server, tokio::runtime::Runtime) {
    let server = serve_routes(vec![("/", "text/html", PAGE.to_string())]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 200 })
        .expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    (engine, view, server, rt)
}

/// The red: a relayout that changes nothing builds a new list equal to the presented one. It is
/// committed (the generation moves, and what was presented is that generation) but not drawn.
#[test]
fn a_relayout_that_changes_nothing_is_not_drawn_again() {
    let (mut engine, view, _server, _rt) = load();
    let generation = engine.views[&view].frame_generation;
    let frames = engine.views[&view].frames_presented;
    let list = Arc::clone(engine.latest_commit(view).unwrap().list.as_ref().unwrap());

    engine.relayout(view).expect("relayout");

    let state = &engine.views[&view];
    assert!(state.frame_generation > generation, "precondition: the relayout made a new frame");
    let commit = engine.latest_commit(view).expect("committed");
    assert_eq!(commit.generation, state.frame_generation, "committed");
    assert!(!Arc::ptr_eq(commit.list.as_ref().unwrap(), &list), "precondition: a new list was built");
    assert_eq!(state.frames_presented, frames, "the same frame is not drawn again");
    assert_eq!(
        state.presented.as_ref().unwrap().generation,
        state.frame_generation,
        "what is on screen is this generation's frame"
    );
}

/// A guard: a relayout that changes the paint is drawn.
#[test]
fn a_relayout_that_changes_the_paint_is_drawn() {
    let (mut engine, view, _server, _rt) = load();
    let frames = engine.views[&view].frames_presented;
    engine
        .execute_script(view, "document.getElementById('box').style.background = '#00c'; 1")
        .expect("script");
    engine.relayout(view).expect("relayout");
    // The script's turn relays out and draws the change itself; the relayout after it changes nothing more.
    assert!(engine.views[&view].frames_presented > frames, "a changed frame is drawn");
}

/// A guard: a draw asked for without a new frame (an image that arrived, a resize, the refresh) still
/// presents the commit held. Only a moved commit equal to the presented frame is skipped.
#[test]
fn a_draw_without_a_new_frame_still_presents() {
    let (mut engine, view, _server, _rt) = load();
    let frames = engine.views[&view].frames_presented;
    engine.render_view(view).expect("render");
    assert_eq!(engine.views[&view].frames_presented, frames + 1);
}

fn commit_with(list: Arc<rustkit_layout::DisplayList>) -> crate::presenter::FrameCommit {
    crate::presenter::FrameCommit {
        generation: 2,
        nav_generation: 1,
        list: Some(list),
        root_scrollbar: None,
        wheel: Default::default(),
        scroll_offset: (0.0, 0.0),
        max_scroll_offset: (0.0, 0.0),
        laid_out_for: (400, 200),
        inputs: Vec::new(),
        inputs_unpresented: 0,
        visit: crate::wgate::VisitTag::none(),
        canvas: [1.0; 4],
        modal_popup: false,
        web_fonts: Default::default(),
        page_work: None,
    }
}

fn list_of(commands: Vec<rustkit_layout::DisplayCommand>) -> Arc<rustkit_layout::DisplayList> {
    let mut list = rustkit_layout::DisplayList::new();
    list.commands = commands.into();
    Arc::new(list)
}

fn image(url: &str) -> rustkit_layout::DisplayCommand {
    let rect = rustkit_layout::Rect::new(0.0, 0.0, 10.0, 10.0);
    rustkit_layout::DisplayCommand::Image {
        url: url.to_string(),
        src_rect: None,
        dest_rect: rect,
        object_fit: rustkit_layout::ObjectFit::Fill,
        content_box: rect,
        object_position: (0.5, 0.5),
        object_position_offset: (0.0, 0.0),
        opacity: 1.0,
        current_color: rustkit_css::Color::BLACK,
    }
}

fn shown(missing: Vec<Url>) -> PresentedFrame {
    PresentedFrame {
        generation: 2,
        scroll_offset: (0.0, 0.0),
        surface: (400, 200),
        missing_images: missing,
        at: std::time::Instant::now(),
    }
}

fn next_of(previous: &crate::presenter::FrameCommit) -> crate::presenter::FrameCommit {
    let list = previous.list.as_ref().map(|l| Arc::new((**l).clone()));
    let mut next = previous.clone();
    next.generation += 1;
    next.list = list;
    next
}

const NOTHING_ARRIVED: fn(&Url) -> bool = |_| false;

#[test]
fn window_skips_only_the_paint_that_is_really_on_screen() {
    use crate::presenter::same_window_frame;
    let previous = commit_with(list_of(vec![image("https://x.test/a.png")]));
    let mut next = next_of(&previous);
    let mut drawn = shown(Vec::new());
    assert!(!same_window_frame(&previous, &drawn, &next, NOTHING_ARRIVED));
    next.share_equal_paint(&previous);
    assert!(same_window_frame(&previous, &drawn, &next, NOTHING_ARRIVED));
    let mut moved = next.clone();
    moved.scroll_offset.1 += 25.0;
    assert!(!same_window_frame(&previous, &drawn, &moved, NOTHING_ARRIVED));
    let mut changed = next.clone();
    changed.list = Some(list_of(vec![image("https://x.test/b.png")]));
    changed.share_equal_paint(&previous);
    assert!(!same_window_frame(&previous, &drawn, &changed, NOTHING_ARRIVED));
    drawn.missing_images.push(Url::parse("https://x.test/a.png").unwrap());
    assert!(!same_window_frame(&previous, &drawn, &next, |_| true));
    drawn.at -= PRESENTED_FRAME_MAX_AGE;
    assert!(!same_window_frame(&previous, &drawn, &next, NOTHING_ARRIVED));
    for key in [format!("{}7", crate::media::VIDEO_KEY_PREFIX), "rustkit-canvas:7@g1".to_string()] {
        let previous = commit_with(list_of(vec![image(&key)]));
        let mut next = next_of(&previous);
        next.share_equal_paint(&previous);
        assert!(!same_window_frame(&previous, &shown(Vec::new()), &next, NOTHING_ARRIVED));
    }
}

/// (a), Atlas 2026-12-06: an image that was still loading when the frame was presented has arrived.
/// The list doesn't change when it does, so an equal list is not the same frame: draw. Still loading:
/// the same frame (its arrival draws it, `frame_is_current`).
#[test]
fn an_image_that_arrived_behind_an_equal_list_draws() {
    let previous = commit_with(list_of(vec![image("http://x.test/a.png")]));
    let next = next_of(&previous);
    let a = Url::parse("http://x.test/a.png").unwrap();
    assert!(same_frame(&previous, &shown(Vec::new()), &next, NOTHING_ARRIVED), "all loaded: the same frame");
    assert!(same_frame(&previous, &shown(vec![a.clone()]), &next, NOTHING_ARRIVED), "still loading: the same frame");
    assert!(!same_frame(&previous, &shown(vec![a]), &next, |_| true), "it arrived: draw");
}

/// A video's frames and a GPU canvas's draws live under a stable key the list names unchanged: draw.
#[test]
fn a_video_or_gpu_canvas_in_the_list_always_draws() {
    for key in [format!("{}7", crate::media::VIDEO_KEY_PREFIX), "rustkit-canvas:7@g1".to_string()] {
        assert!(crate::media::is_video_key(&key) || crate::canvas_paint::is_gpu_key(&key), "precondition: {key}");
        let previous = commit_with(list_of(vec![image(&key)]));
        assert!(!same_frame(&previous, &shown(Vec::new()), &next_of(&previous), NOTHING_ARRIVED), "{key}");
    }
}

/// Every other input of the frame: a different value draws.
#[test]
fn a_different_scroll_viewport_background_or_document_draws() {
    let previous = commit_with(list_of(vec![image("http://x.test/a.png")]));
    assert!(same_frame(&previous, &shown(Vec::new()), &next_of(&previous), NOTHING_ARRIVED));
    let changes: Vec<(&str, Box<dyn Fn(&mut crate::presenter::FrameCommit)>)> = vec![
        ("scroll", Box::new(|c| c.scroll_offset = (0.0, 5.0))),
        ("max scroll", Box::new(|c| c.max_scroll_offset = (0.0, 5.0))),
        ("viewport", Box::new(|c| c.laid_out_for = (401, 200))),
        ("background", Box::new(|c| c.canvas = [0.0, 0.0, 0.0, 1.0])),
        ("document", Box::new(|c| c.nav_generation = 2)),
        ("popup", Box::new(|c| c.modal_popup = true)),
        ("no list", Box::new(|c| c.list = None)),
        ("list", Box::new(|c| c.list = Some(list_of(vec![image("http://x.test/b.png")])))),
    ];
    for (name, change) in changes {
        let mut next = next_of(&previous);
        change(&mut next);
        assert!(!same_frame(&previous, &shown(Vec::new()), &next, NOTHING_ARRIVED), "{name}");
    }
    let mut stale = shown(Vec::new());
    stale.generation = 1;
    assert!(
        !same_frame(&previous, &stale, &next_of(&previous), NOTHING_ARRIVED),
        "what was presented is not the previous commit"
    );
}
