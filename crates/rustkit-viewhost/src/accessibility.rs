//! CH3.A8: the accessibility tree each view answers the platform from.
//!
//! The platform asks synchronously, inside its own dispatch (on macOS, on
//! the main thread, from the accessibility server's requests), where the
//! page cannot be asked: the same trap the input queue and the text-input
//! mirror exist for. So the page sends its tree when it changes (the app
//! hands it to [`set_accessibility_tree`]) and the view answers from the
//! newest one; what a client asks the page to do goes back as an
//! [`InputKind::Accessibility`] on the input queue.
//!
//! Lazy on both ends: a view serves a tree only once the app enabled it
//! ([`enable_accessibility`], the app's own views), and the page builds
//! one only while a client has asked one of the app's views within
//! [`LISTEN_WINDOW`]
//! ([`accessibility_wanted`]). With no client, nothing is built.
//!
//! [`InputKind::Accessibility`]: crate::InputKind::Accessibility

use crate::ViewId;
use rustkit_a11y::{AxAction, AxSnapshot};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How long after a client's last question a view keeps its tree current.
/// A screen reader asks many times a second while it runs; once it has been
/// quiet this long the page stops building trees, and the next question
/// starts them again (it is answered with an empty view until the page's
/// tree arrives a turn later).
pub const LISTEN_WINDOW: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Entry {
    enabled: bool,
    tree: Option<Arc<AxSnapshot>>,
    asked: Option<Instant>,
    /// The window the view is shown in (`None`: in none, or hidden).
    window: Option<u64>,
}

fn store() -> &'static Mutex<HashMap<u64, Entry>> {
    static STORE: OnceLock<Mutex<HashMap<u64, Entry>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn with<R>(f: impl FnOnce(&mut HashMap<u64, Entry>) -> R) -> R {
    let mut map = store().lock().unwrap_or_else(|e| e.into_inner());
    f(&mut map)
}

/// Let `view` serve an accessibility tree (the app's own views: the chrome,
/// its panels, the settings page). A view not enabled keeps the platform's
/// default answers.
pub fn enable_accessibility(view: ViewId) {
    with(|map| map.entry(view.raw()).or_default().enabled = true);
}

/// Record the window `view` is shown in (an opaque key, the same for every
/// view of one window), or `None` when it is in none or hidden. The
/// platform glue keeps this current for the views of a window a client
/// asks about.
pub fn set_accessibility_window(view: ViewId, window: Option<u64>) {
    with(|map| map.entry(view.raw()).or_default().window = window);
}

/// Whether [`enable_accessibility`] was called for `view`.
pub fn accessibility_enabled(view: ViewId) -> bool {
    with(|map| map.get(&view.raw()).is_some_and(|e| e.enabled))
}

/// A client asked `view` something (the platform glue calls this on every
/// question a view or one of its elements answers, enabled or not). The
/// view starts its tree if it serves one, and so does every enabled view
/// shown in the same window ([`set_accessibility_window`]): the keyboard
/// can move to one the client has not asked yet (Cmd+L from the page to
/// the chrome), and that view's first answer must come from a tree, not
/// from its empty self. Views in other windows, or hidden, start only
/// when asked themselves.
pub fn note_accessibility_query(view: ViewId) {
    note_accessibility_query_at(view, Instant::now());
}

pub fn note_accessibility_query_at(view: ViewId, at: Instant) {
    with(|map| {
        let window = map.get(&view.raw()).and_then(|e| e.window);
        for (raw, entry) in map.iter_mut() {
            let mate = window.is_some() && entry.window == window;
            if entry.enabled && (*raw == view.raw() || mate) {
                entry.asked = Some(at);
            }
        }
    });
}

/// Whether the page behind `view` should keep its tree current: the view
/// is enabled and a client asked within [`LISTEN_WINDOW`]. The app asks
/// once a turn; it is a map lookup.
pub fn accessibility_wanted(view: ViewId) -> bool {
    accessibility_wanted_at(view, Instant::now())
}

pub fn accessibility_wanted_at(view: ViewId, now: Instant) -> bool {
    with(|map| {
        map.get(&view.raw()).is_some_and(|e| {
            e.enabled
                && e.asked
                    .is_some_and(|asked| now.saturating_duration_since(asked) < LISTEN_WINDOW)
        })
    })
}

/// The page's newest tree for `view`, or `None` once nobody listens (the
/// view then answers as empty rather than from a stale tree). A tree of
/// an older generation than the one held is dropped: the page sent it
/// before it built the held one for a question
/// ([`accessibility_tree_now`]), and the window handled it after.
pub fn set_accessibility_tree(view: ViewId, tree: Option<Arc<AxSnapshot>>) {
    let replaced = with(|map| {
        let entry = map.entry(view.raw()).or_default();
        let older = match (&entry.tree, &tree) {
            (Some(held), Some(new)) => new.generation < held.generation,
            _ => false,
        };
        (!older).then(|| std::mem::replace(&mut entry.tree, tree.clone()))
    });
    let Some(old) = replaced else { return };
    #[cfg(target_os = "macos")]
    crate::macos_accessibility::tree_changed(view, old.as_deref(), tree.as_deref());
    #[cfg(not(target_os = "macos"))]
    let _ = old;
}

/// The tree `view` answers from now.
pub fn accessibility_tree(view: ViewId) -> Option<Arc<AxSnapshot>> {
    with(|map| map.get(&view.raw()).and_then(|e| e.tree.clone()))
}

/// What a client asked a node of `view`'s page to do: queued with the
/// view's input, in arrival order.
pub fn push_accessibility_action(view: ViewId, action: AxAction) {
    crate::input_queue::push_input(view, crate::InputKind::Accessibility(action));
}

/// How long a question waits for the page to build its tree now
/// ([`accessibility_tree_now`]) before it answers from the tree it has.
pub const ANSWER_WAIT: Duration = Duration::from_millis(250);

/// The app's handle on a view's page, for the platform glue's questions
/// (main thread only).
pub trait AccessibilitySource {
    /// The page's accessibility generation now ([`AxSnapshot::generation`]).
    fn generation(&self) -> u64;
    /// The page's tree as it is now, waiting at most `wait`.
    fn build(&self, wait: Duration) -> Option<Arc<AxSnapshot>>;
}

thread_local! {
    static SOURCES: std::cell::RefCell<HashMap<u64, Box<dyn AccessibilitySource>>> =
        std::cell::RefCell::new(HashMap::new());
}

/// Let the platform glue ask `view`'s page for its tree while it answers
/// a client (`None` removes it). Called on the main thread, where the
/// glue answers.
pub fn set_accessibility_source(view: ViewId, source: Option<Box<dyn AccessibilitySource>>) {
    SOURCES.with(|s| match source {
        Some(source) => s.borrow_mut().insert(view.raw(), source),
        None => s.borrow_mut().remove(&view.raw()),
    });
}

/// The tree to answer a client's question from now. The held tree when
/// it is of the page's current generation (no wait); else one the page
/// builds for the question (within [`ANSWER_WAIT`]), kept as the view's
/// newest as a sent tree is (a client is told what changed); else the
/// held one. Without this the first question of a view nobody asked yet,
/// or one asked after the focus moved and before the page's tree came,
/// is answered from no tree or an old one.
///
/// The generation moves when the page publishes a change; a command the
/// page has not run yet (a Cmd+L script just queued) is not in it.
pub fn accessibility_tree_now(view: ViewId) -> Option<Arc<AxSnapshot>> {
    if !accessibility_enabled(view) {
        return None;
    }
    let held = accessibility_tree(view);
    let built = SOURCES
        .try_with(|s| {
            let sources = s.borrow();
            let source = sources.get(&view.raw())?;
            if held
                .as_ref()
                .is_some_and(|t| t.generation == source.generation())
            {
                return None;
            }
            source.build(ANSWER_WAIT)
        })
        .ok()
        .flatten();
    match built {
        Some(tree) => {
            set_accessibility_tree(view, Some(tree));
            accessibility_tree(view)
        }
        None => held,
    }
}

/// Forget `view` (it was destroyed).
pub fn retire_accessibility(view: ViewId) {
    with(|map| map.remove(&view.raw()));
    let _ = SOURCES.try_with(|s| s.borrow_mut().remove(&view.raw()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustkit_a11y::{AxNode, Role};

    /// The store is the process's: tests that enable views and ask them
    /// take turns.
    fn turn() -> std::sync::MutexGuard<'static, ()> {
        static TURN: Mutex<()> = Mutex::new(());
        TURN.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn a_view_listens_only_when_enabled_and_asked_recently() {
        let _turn = turn();
        let view = ViewId::new();
        let t0 = Instant::now();
        assert!(!accessibility_wanted_at(view, t0));
        note_accessibility_query_at(view, t0);
        assert!(
            !accessibility_wanted_at(view, t0),
            "a view the app did not enable never listens"
        );
        enable_accessibility(view);
        assert!(
            !accessibility_wanted_at(view, t0),
            "enabled, but nobody asked yet"
        );
        note_accessibility_query_at(view, t0);
        assert!(accessibility_wanted_at(view, t0 + Duration::from_secs(1)));
        assert!(
            !accessibility_wanted_at(view, t0 + LISTEN_WINDOW),
            "quiet for the whole window"
        );
        retire_accessibility(view);
        assert!(!accessibility_enabled(view));
    }

    /// Real-window a8 (2 passes): the keyboard was on the page, so the
    /// client's first question went to the page's view, which serves no
    /// tree. Cmd+L moved the keyboard to the chrome, whose first question
    /// then started its tree and was answered by the empty view (AXGroup),
    /// not the address field. A question to the page starts the trees of
    /// the views shown in its window.
    #[test]
    fn a_question_to_a_view_without_a_tree_starts_the_enabled_views_trees() {
        let _turn = turn();
        let page = ViewId::new();
        let chrome = ViewId::new();
        enable_accessibility(chrome);
        set_accessibility_window(page, Some(1));
        set_accessibility_window(chrome, Some(1));
        let t0 = Instant::now();
        note_accessibility_query_at(page, t0);
        assert!(
            accessibility_wanted_at(chrome, t0 + Duration::from_secs(1)),
            "the chrome's tree is current before the keyboard reaches it"
        );
        assert!(
            !accessibility_wanted_at(page, t0 + Duration::from_secs(1)),
            "the page's view still serves no tree"
        );
        assert!(!accessibility_wanted_at(chrome, t0 + LISTEN_WINDOW));
        retire_accessibility(chrome);
        retire_accessibility(page);
    }

    /// Scope: a question starts the trees of the enabled views shown in
    /// the asked view's window only. A view in another window, or hidden
    /// in this one, builds nothing until it is asked itself.
    #[test]
    fn a_question_starts_only_the_trees_of_views_shown_in_the_asked_views_window() {
        let _turn = turn();
        let page = ViewId::new();
        let chrome = ViewId::new();
        let hidden = ViewId::new();
        let panel = ViewId::new();
        for view in [chrome, hidden, panel] {
            enable_accessibility(view);
        }
        set_accessibility_window(page, Some(1));
        set_accessibility_window(chrome, Some(1));
        set_accessibility_window(hidden, None);
        set_accessibility_window(panel, Some(2));
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_secs(1);
        note_accessibility_query_at(page, t0);
        assert!(
            accessibility_wanted_at(chrome, t1),
            "window 1's chrome starts"
        );
        assert!(
            !accessibility_wanted_at(panel, t1),
            "window 2's panel does not"
        );
        assert!(
            !accessibility_wanted_at(hidden, t1),
            "a hidden view does not"
        );

        // Asked itself, a view starts, whatever its window.
        note_accessibility_query_at(hidden, t0);
        assert!(accessibility_wanted_at(hidden, t1));
        assert!(!accessibility_wanted_at(panel, t1));
        for view in [page, chrome, hidden, panel] {
            retire_accessibility(view);
        }
    }

    /// A page for the source tests: its generation, and how many trees
    /// it was asked to build.
    #[derive(Default)]
    struct FakePage {
        generation: std::cell::Cell<u64>,
        answers: std::cell::Cell<bool>,
        builds: std::cell::Cell<u32>,
    }

    struct Source(std::rc::Rc<FakePage>);

    impl AccessibilitySource for Source {
        fn generation(&self) -> u64 {
            self.0.generation.get()
        }
        fn build(&self, _wait: Duration) -> Option<Arc<AxSnapshot>> {
            self.0.builds.set(self.0.builds.get() + 1);
            self.0
                .answers
                .get()
                .then(|| Arc::new(focused_on(4).with_generation(self.0.generation.get())))
        }
    }

    fn focused_on(id: u64) -> AxSnapshot {
        let mut field = AxNode::new(id, Role::TextBox);
        field.focused = true;
        let mut root = AxNode::new(1, Role::Document);
        root.children = vec![id];
        AxSnapshot::new(vec![root, field])
    }

    fn with_fake_page(view: ViewId, generation: u64) -> std::rc::Rc<FakePage> {
        let page = std::rc::Rc::new(FakePage::default());
        page.generation.set(generation);
        page.answers.set(true);
        set_accessibility_source(view, Some(Box::new(Source(page.clone()))));
        page
    }

    /// Real-window a8 on 0e039c5ab: after Cmd+L the chrome's first
    /// question was still answered by its empty view (AXGroup). Whoever
    /// asked before, a view whose page can build a tree answers from one
    /// built now, not from what it held (nothing, or a tree from before
    /// the focus moved).
    #[test]
    fn a_question_is_answered_from_a_tree_the_page_builds_now() {
        let view = ViewId::new();
        enable_accessibility(view);
        let page = with_fake_page(view, 1);
        assert!(accessibility_tree(view).is_none(), "nothing held yet");
        let tree = accessibility_tree_now(view).expect("a tree built now");
        assert_eq!(tree.focused, Some(4));
        assert_eq!(
            accessibility_tree(view).as_deref(),
            Some(&*tree),
            "and kept for the questions after it"
        );

        // A page that cannot answer in time leaves the held tree.
        page.answers.set(false);
        page.generation.set(2);
        assert_eq!(accessibility_tree_now(view).as_deref(), Some(&*tree));
        retire_accessibility(view);
    }

    /// R1 (ff74142c1): every focus question waited on the page. A held
    /// tree of the page's current generation is the answer, with no wait;
    /// the page is asked only once its generation moved.
    #[test]
    fn a_second_question_with_nothing_changed_does_not_ask_the_page() {
        let view = ViewId::new();
        enable_accessibility(view);
        let page = with_fake_page(view, 1);
        let first = accessibility_tree_now(view).expect("built");
        assert_eq!(page.builds.get(), 1);
        let second = accessibility_tree_now(view).expect("held");
        assert_eq!(
            page.builds.get(),
            1,
            "nothing changed: the page is not asked"
        );
        assert!(Arc::ptr_eq(&first, &second));

        page.generation.set(2);
        let third = accessibility_tree_now(view).expect("built again");
        assert_eq!(page.builds.get(), 2, "the generation moved: asked again");
        assert_eq!(third.generation, 2);
        retire_accessibility(view);
    }

    /// R1 (ff74142c1): a tree the page sent before it answered a question,
    /// handled after it, replaced the newer tree built for the question.
    #[test]
    fn an_older_tree_never_replaces_a_newer_one() {
        let view = ViewId::new();
        enable_accessibility(view);
        with_fake_page(view, 5);
        let built = accessibility_tree_now(view).expect("built at 5");
        set_accessibility_tree(view, Some(Arc::new(focused_on(9).with_generation(3))));
        assert_eq!(
            accessibility_tree(view).map(|t| t.generation),
            Some(5),
            "the in-flight tree from generation 3 is dropped"
        );
        assert_eq!(accessibility_tree(view).as_deref(), Some(&*built));
        set_accessibility_tree(view, Some(Arc::new(focused_on(9).with_generation(6))));
        assert_eq!(accessibility_tree(view).map(|t| t.generation), Some(6));
        set_accessibility_tree(view, None);
        assert!(
            accessibility_tree(view).is_none(),
            "stopping still drops it"
        );
        retire_accessibility(view);
    }

    #[test]
    fn the_newest_tree_is_kept_and_an_action_is_queued_for_its_view() {
        let view = ViewId::new();
        enable_accessibility(view);
        let tree = Arc::new(AxSnapshot::new(vec![AxNode::new(1, Role::Document)]));
        set_accessibility_tree(view, Some(tree.clone()));
        assert_eq!(accessibility_tree(view).as_deref(), Some(&*tree));
        push_accessibility_action(view, AxAction::Press(7));
        let queued = crate::input_queue::drain_input_view(view);
        assert_eq!(queued.len(), 1);
        assert_eq!(
            queued[0].kind,
            crate::InputKind::Accessibility(AxAction::Press(7))
        );
        set_accessibility_tree(view, None);
        assert!(accessibility_tree(view).is_none());
        retire_accessibility(view);
    }
}
