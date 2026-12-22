use std::cell::Cell;
thread_local! {
    /// Panic after this many more link events have been dispatched.
    pub(crate) static PANIC_AFTER: Cell<Option<u32>> = const { Cell::new(None) };
}
pub(crate) fn after_dispatch() {
    let hit = PANIC_AFTER.with(|n| match n.get() {
        Some(0) => {
            n.set(None);
            true
        }
        Some(k) => {
            n.set(Some(k - 1));
            false
        }
        None => false,
    });
    if hit {
        panic!("link_event_tests_hook: a listener turn panics");
    }
}
