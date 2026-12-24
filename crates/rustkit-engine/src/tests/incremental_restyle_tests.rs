use super::*;
use rustkit_layout::{Dimensions, DisplayList, Rect};

fn engine() -> Engine {
    Engine::new(EngineConfig::default()).expect("engine")
}

const PAGE: &str = r#"<!DOCTYPE html><html><head><style>
    :root { --accent: #c00; --gap: 12px; }
    html { font-size: 15px; line-height: 1.4; }
    body { margin: 0; font-family: sans-serif; }
    .card { padding: var(--gap); border: 1px solid var(--accent); width: 30ch; }
    .card > h2 { font-size: 1.5em; color: var(--accent); }
    ul li:nth-child(2n) { background: #eee; }
    ul li + li { margin-top: 4px; }
    .card:not(.muted) p { font-weight: bold; }
    .tag::before { content: "*"; color: blue; }
    </style></head><body>
    <div class="card"><h2>Title</h2><p>Body <span class="tag">x</span></p></div>
    <div class="card muted" style="--gap: 20px"><p>Muted</p></div>
    <ul><li>one</li><li>two</li><li>three</li><li>four</li></ul>
    </body></html>"#;

fn paint(e: &Engine, d: &Document) -> String {
    let mut root = e.build_layout_from_document(d, &[]);
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 800.0, 600.0);
    root.layout(&cb);
    DisplayList::build(&root)
        .commands
        .iter()
        .map(|c| format!("{c:?}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn memo_counts() -> Option<(usize, usize, usize)> {
    STYLE_MEMO.with(|m| {
        m.borrow()
            .as_ref()
            .map(|memo| (memo.hits, memo.mismatches, memo.memoized()))
    })
}

#[test]
fn a_replayed_build_paints_what_a_full_cascade_paints() {
    let e = engine();
    let d = Document::parse_html(PAGE).expect("parse");
    let full = paint(&e, &d);

    let _scope = StyleMemoScope::arm_with(RestyleMode::Reuse).expect("armed");
    let recorded = paint(&e, &d);
    let (_, _, memoized) = memo_counts().expect("memo");
    let replayed = paint(&e, &d);
    let (hits, _, _) = memo_counts().expect("memo");

    assert!(memoized > 10, "the recording build memoized {memoized} styles");
    assert_eq!(hits, memoized, "every element replays");
    assert_eq!(recorded, full);
    assert_eq!(replayed, full);
}

#[test]
fn verify_mode_finds_no_difference_between_memo_and_fresh_cascade() {
    let e = engine();
    let d = Document::parse_html(PAGE).expect("parse");
    let _scope = StyleMemoScope::arm_with(RestyleMode::Verify).expect("armed");
    paint(&e, &d);
    paint(&e, &d);
    let (hits, mismatches, memoized) = memo_counts().expect("memo");
    assert_eq!(hits, memoized);
    assert_eq!(mismatches, 0);
}

#[test]
fn a_build_of_another_document_records_afresh() {
    let e = engine();
    let first = Document::parse_html(PAGE).expect("parse");
    let other_html = PAGE.replace("#c00", "#0c0");
    let other = Document::parse_html(&other_html).expect("parse");
    let other_full = paint(&e, &other);

    let _scope = StyleMemoScope::arm_with(RestyleMode::Reuse).expect("armed");
    paint(&e, &first);
    assert_eq!(paint(&e, &other), other_full, "a key mismatch cascades in full");
    let (_, _, memoized) = memo_counts().expect("memo");
    assert_eq!(paint(&e, &other), other_full);
    let (hits, _, _) = memo_counts().expect("memo");
    assert_eq!(hits, memoized, "the other document's own recording replays");
}

#[test]
fn every_style_relevant_key_change_restarts_the_recording() {
    fn assert_restarts(name: &str, mutate: impl FnOnce(&mut StyleMemoKey)) {
        let original = StyleMemoKey {
            view: None,
            document: std::ptr::null(),
            external_sheets: 0,
            viewport: None,
            focus: None,
            page_focus: None,
            hover: None,
            active: None,
            fonts: 0,
            containers: 0,
        };
        let mut changed = original.clone();
        mutate(&mut changed);
        assert_ne!(changed, original, "{name} must change the key");

        let _scope = StyleMemoScope::arm_with(RestyleMode::Reuse).expect("armed");
        {
            let _build = StyleMemoBuild::begin(original).expect("records");
            memoized_style(rustkit_dom::NodeId::new(3), ComputedStyle::new);
        }
        let build = StyleMemoBuild::begin(changed.clone()).expect("records afresh");
        assert!(!build.replays(), "{name} must not replay stale styles");
        let (_, _, memoized) = memo_counts().expect("memo");
        assert_eq!(memoized, 0, "{name} must drop the old recording");
        let key = STYLE_MEMO.with(|m| m.borrow().as_ref().and_then(|m| m.key.clone()));
        assert_eq!(key, Some(changed), "{name}: the new build's key is recorded");
    }

    assert_restarts("view", |key| key.view = Some(EngineViewId::new()));
    assert_restarts("external sheets", |key| key.external_sheets = 1);
    assert_restarts("viewport", |key| key.viewport = Some((800.0, 600.0)));
    assert_restarts("focus", |key| {
        key.focus = Some(rustkit_dom::NodeId::new(1))
    });
    assert_restarts("page focus", |key| key.page_focus = Some((1, false)));
    assert_restarts("hover", |key| key.hover = Some(1));
    assert_restarts("active", |key| key.active = Some(1));
    assert_restarts("web fonts", |key| key.fonts = 1);
    // CQ1 (#1070): measured container sizes fingerprint the memo key so a
    // kept cascade is never replayed across different @container answers.
    assert_restarts("containers", |key| key.containers = 1);
}

#[test]
fn an_inner_scope_joins_the_armed_span_and_leaves_it_armed() {
    let e = engine();
    let d = Document::parse_html(PAGE).expect("parse");
    let _outer = StyleMemoScope::arm_with(RestyleMode::Reuse).expect("armed");
    paint(&e, &d);
    let (_, _, memoized) = memo_counts().expect("memo");
    {
        let _inner = StyleMemoScope::arm_with(RestyleMode::Reuse).expect("joined");
        paint(&e, &d);
        let (hits, _, _) = memo_counts().expect("memo");
        assert_eq!(hits, memoized, "the inner span replays the outer recording");
    }
    assert!(memo_counts().is_some(), "only the outer scope discards the memo");
}

const IMG_PAGE: &str = r#"<!DOCTYPE html><html><head><style>
    .card { padding: 8px; }
    .card::before { content: ">"; }
    img { display: block; }
    </style></head><body>
    <div class="card"><p>One <b>two</b> three</p>
    <img src="https://tree-reuse.test/a.png" width="40" height="30">
    <img src="https://tree-reuse.test/b.png" width="25"></div>
    <svg width="10" height="10"><rect width="10" height="10"/></svg>
    <input type="text" value="typed"><ul><li>a</li><li>b</li></ul>
    </body></html>"#;

fn kept_tree() -> Option<bool> {
    STYLE_MEMO.with(|m| m.borrow().as_ref().map(|memo| memo.tree.is_some()))
}

#[test]
fn a_reused_tree_paints_what_a_fresh_walk_paints() {
    let e = engine();
    for page in [PAGE, IMG_PAGE] {
        let d = Document::parse_html(page).expect("parse");
        let full = paint(&e, &d);

        let _scope =
            StyleMemoScope::arm_with_tree(RestyleMode::Reuse, TreeReuse::Reuse).expect("armed");
        assert_eq!(paint(&e, &d), full);
        assert_eq!(kept_tree(), Some(true), "the recording build keeps its tree");
        assert_eq!(paint(&e, &d), full, "the reused tree lays out and paints the same");
        assert_eq!(kept_tree(), Some(false), "the second build took the tree");
        let (hits, _, _) = memo_counts().expect("memo");
        assert_eq!(hits, 0, "a reused tree replays no style");
        assert_eq!(paint(&e, &d), full, "a third build walks again");
    }
}

#[test]
fn tree_reuse_off_keeps_no_tree() {
    let e = engine();
    let d = Document::parse_html(IMG_PAGE).expect("parse");
    let _scope = StyleMemoScope::arm_with(RestyleMode::Reuse).expect("armed");
    paint(&e, &d);
    assert_eq!(kept_tree(), Some(false));
}

#[test]
fn tree_reuse_verify_finds_no_difference_from_a_fresh_walk() {
    let e = engine();
    for page in [PAGE, IMG_PAGE] {
        let d = Document::parse_html(page).expect("parse");
        let _scope = StyleMemoScope::arm_with_tree(RestyleMode::Reuse, TreeReuse::Verify)
            .expect("armed");
        paint(&e, &d);
        assert_eq!(kept_tree(), Some(true));
        paint(&e, &d);
        assert_eq!(kept_tree(), Some(false), "the verifying build compared the tree");
        let mismatches =
            STYLE_MEMO.with(|m| m.borrow().as_ref().map(|memo| memo.tree_mismatches));
        assert_eq!(mismatches, Some(0));
    }
}

#[test]
fn tree_reuse_verify_counts_a_box_that_differs() {
    let e = engine();
    let d = Document::parse_html(IMG_PAGE).expect("parse");
    let _scope =
        StyleMemoScope::arm_with_tree(RestyleMode::Reuse, TreeReuse::Verify).expect("armed");
    paint(&e, &d);
    STYLE_MEMO.with(|m| {
        let mut slot = m.borrow_mut();
        let tree = slot.as_mut().and_then(|memo| memo.tree.as_mut()).expect("kept");
        tree.children[0].z_index += 1;
    });
    paint(&e, &d);
    let mismatches = STYLE_MEMO.with(|m| m.borrow().as_ref().map(|memo| memo.tree_mismatches));
    assert_eq!(mismatches, Some(1));
}

/// The natural sizes of every `<img>` box, in tree order.
fn image_sizes(b: &LayoutBox, out: &mut Vec<(String, f32, f32)>) {
    if let BoxType::Image {
        url,
        natural_width,
        natural_height,
    } = &b.box_type
    {
        if b.identity.is_some() {
            out.push((url.clone(), *natural_width, *natural_height));
        }
    }
    for child in &b.children {
        image_sizes(child, out);
    }
}

#[test]
fn a_reused_tree_resolves_image_sizes_again() {
    fn zero_images(b: &mut LayoutBox) {
        if let BoxType::Image {
            natural_width,
            natural_height,
            ..
        } = &mut b.box_type
        {
            (*natural_width, *natural_height) = (0.0, 0.0);
        }
        b.children.iter_mut().for_each(zero_images);
    }

    let e = engine();
    let d = Document::parse_html(IMG_PAGE).expect("parse");
    let mut fresh = Vec::new();
    image_sizes(&e.build_layout_from_document(&d, &[]), &mut fresh);
    assert_eq!(
        fresh.iter().map(|(_, w, h)| (*w, *h)).collect::<Vec<_>>(),
        [(40.0, 30.0), (25.0, 25.0)]
    );

    let _scope =
        StyleMemoScope::arm_with_tree(RestyleMode::Reuse, TreeReuse::Reuse).expect("armed");
    e.build_layout_from_document(&d, &[]);
    // Stand in for sizes the recording build could not know yet.
    STYLE_MEMO.with(|m| {
        let mut slot = m.borrow_mut();
        zero_images(slot.as_mut().and_then(|memo| memo.tree.as_mut()).expect("kept"));
    });
    let mut reused = Vec::new();
    image_sizes(&e.build_layout_from_document(&d, &[]), &mut reused);
    assert_eq!(kept_tree(), Some(false), "the build reused the tree");
    assert_eq!(reused, fresh);
}

#[test]
fn a_tree_is_not_reused_under_another_key() {
    let e = engine();
    let first = Document::parse_html(IMG_PAGE).expect("parse");
    let other_html = IMG_PAGE.replace("8px", "9px");
    let other = Document::parse_html(&other_html).expect("parse");
    let other_full = paint(&e, &other);

    let _scope =
        StyleMemoScope::arm_with_tree(RestyleMode::Reuse, TreeReuse::Reuse).expect("armed");
    paint(&e, &first);
    assert_eq!(paint(&e, &other), other_full, "another document walks its own tree");
    assert_eq!(kept_tree(), Some(true), "and keeps that one");
    assert_eq!(paint(&e, &other), other_full);
}

#[cfg(feature = "headless")]
#[tokio::test(flavor = "current_thread")]
async fn an_image_relayout_reuses_the_tree_through_the_real_view_path() {
    const HTML: &str = r#"<!DOCTYPE html><html><head><style>
            p { color: rgb(1, 2, 3); font-weight: 700; }
            img { width: 100px; height: auto; }
        </style></head><body>
            <p>styled</p>
            <img src="data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==">
        </body></html>"#;
    for tree_reuse in [TreeReuse::Reuse, TreeReuse::Verify] {
        let mut e = engine();
        let id = e
            .create_headless_view(Bounds::new(0, 0, 800, 600))
            .expect("headless view");
        e.load_html(id, HTML).expect("initial view load");

        let _scope =
            StyleMemoScope::arm_with_tree(RestyleMode::Reuse, tree_reuse).expect("armed");
        e.relayout(id).expect("sheets relayout keeps its tree");
        assert_eq!(kept_tree(), Some(true));
        assert_eq!(e.load_images(id).await.expect("load data image"), 1);
        e.relayout(id).expect("images relayout");
        assert_eq!(kept_tree(), Some(false), "{tree_reuse:?} must take the kept tree");
        let (hits, _, memoized) = memo_counts().expect("memo");
        match tree_reuse {
            TreeReuse::Reuse => assert_eq!(hits, 0, "a reused tree replays no style"),
            _ => assert_eq!(hits, memoized, "a verifying build walks"),
        }
        let mismatches =
            STYLE_MEMO.with(|m| m.borrow().as_ref().map(|memo| memo.tree_mismatches));
        assert_eq!(mismatches, Some(0));
    }
}

#[cfg(feature = "headless")]
#[tokio::test(flavor = "current_thread")]
async fn an_image_relayout_replays_styles_through_the_real_view_path() {
    let mut e = engine();
    let id = e
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    e.load_html(
        id,
        r#"<!DOCTYPE html><html><head><style>
            p { color: rgb(1, 2, 3); font-weight: 700; }
            img { width: 100px; height: auto; }
        </style></head><body>
            <p>styled</p>
            <img src="data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==">
        </body></html>"#,
    )
    .expect("initial view load");

    let _scope = StyleMemoScope::arm_with(RestyleMode::Reuse).expect("armed");
    e.relayout(id).expect("sheets relayout records styles");
    let (_, _, memoized) = memo_counts().expect("recording");
    assert!(memoized > 0, "the real view build must record styles");

    assert_eq!(
        e.load_images(id).await.expect("load data image"),
        1,
        "the second relayout must follow an actual image load"
    );
    e.relayout(id).expect("images relayout replays styles");
    let (hits, mismatches, _) = memo_counts().expect("replay");
    assert_eq!(hits, memoized, "every recorded style must replay");
    assert_eq!(mismatches, 0);
}

#[test]
fn replay_skips_the_cascade_and_an_unrecorded_node_still_cascades() {
    let key = StyleMemoKey {
        view: None,
        document: std::ptr::null(),
        external_sheets: 0,
        viewport: None,
        focus: None,
        page_focus: None,
        hover: None,
        active: None,
        fonts: 0,
        containers: 0,
    };
    let recorded_node = rustkit_dom::NodeId::new(7);
    let fresh_node = rustkit_dom::NodeId::new(8);
    let mut marked = ComputedStyle::new();
    marked.z_index = 42;

    let _scope = StyleMemoScope::arm_with(RestyleMode::Reuse).expect("armed");
    {
        let _build = StyleMemoBuild::begin(key.clone()).expect("records");
        memoized_style(recorded_node, || marked.clone());
    }
    let _build = StyleMemoBuild::begin(key).expect("replays");
    let replayed = memoized_style(recorded_node, || panic!("replay must not cascade"));
    assert_eq!(replayed.z_index, 42);
    let fresh = memoized_style(fresh_node, ComputedStyle::new);
    assert_eq!(fresh.z_index, ComputedStyle::new().z_index);
}

#[test]
fn pseudo_element_styles_replay_including_no_match() {
    let e = engine();
    let d = Document::parse_html(PAGE).expect("parse");
    let _scope = StyleMemoScope::arm_with(RestyleMode::Reuse).expect("armed");
    paint(&e, &d);
    let (pseudos, some) = STYLE_MEMO.with(|m| {
        let m = m.borrow();
        let memo = m.as_ref().expect("memo");
        (memo.pseudos.len(), memo.pseudos.values().filter(|s| s.is_some()).count())
    });
    // Both pseudos of every element, whether or not a rule matched.
    assert!(pseudos > 2 * some, "{pseudos} pseudo entries, {some} matched");
    assert!(some >= 1, "`.tag::before` matched");

    let key = STYLE_MEMO.with(|m| m.borrow().as_ref().and_then(|memo| memo.key.clone()));
    let _build = StyleMemoBuild::begin(key.expect("recorded")).expect("replays");
    let before = memoized_pseudo_style(rustkit_dom::NodeId::new(usize::MAX), Pseudo::Before, || None);
    assert!(before.is_none(), "an unrecorded pseudo still computes");
}

#[test]
fn a_replay_the_recording_does_not_cover_cascades_without_an_index() {
    let e = engine();
    let d = Document::parse_html(PAGE).expect("parse");
    let full = paint(&e, &d);

    let _scope = StyleMemoScope::arm_with(RestyleMode::Reuse).expect("armed");
    {
        // An empty recording with this build's key: every lookup misses.
        let _build = StyleMemoBuild::begin(StyleMemoKey {
            view: None,
            document: &d as *const Document,
            external_sheets: 0,
            viewport: None,
            focus: None,
            page_focus: None,
            hover: None,
            active: None,
            fonts: 0,
            containers: 0,
        })
        .expect("records");
    }
    assert_eq!(paint(&e, &d), full);
    let (hits, misses) = STYLE_MEMO.with(|m| {
        let m = m.borrow();
        let memo = m.as_ref().expect("memo");
        (memo.hits, memo.misses)
    });
    assert_eq!(hits, 0);
    assert!(misses > 10, "{misses} lookups cascaded by the unindexed scan");
}

#[test]
fn nothing_is_memoized_outside_an_armed_scope() {
    {
        let _scope = StyleMemoScope::arm_with(RestyleMode::Reuse).expect("armed");
    }
    assert!(memo_counts().is_none());
    assert!(StyleMemoScope::arm_with(RestyleMode::Off).is_none());
}
