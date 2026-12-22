use std::cell::Cell;
thread_local! {
    pub(crate) static PANIC_NEXT: Cell<bool> = const { Cell::new(false) };
    /// The next script or lifecycle step `load_html` runs panics.
    pub(crate) static PANIC_LOAD_SCRIPT: Cell<bool> = const { Cell::new(false) };
}
thread_local! {
    /// Panic at the next call of `at` with this name (the catch sites of LIVE-TURN-PANIC-RETIRE).
    pub(crate) static PANIC_AT: std::cell::RefCell<Option<&'static str>> = const { std::cell::RefCell::new(None) };
}
pub(crate) fn at(name: &'static str) {
    if PANIC_AT.with(|n| {
        let hit = *n.borrow() == Some(name);
        if hit {
            *n.borrow_mut() = None;
        }
        hit
    }) {
        panic!("timer_turn_tests_hook: {name} panics");
    }
}
pub(crate) fn before_load_script() {
    if PANIC_LOAD_SCRIPT.with(|n| n.replace(false)) {
        panic!("timer_turn_tests_hook: a load script panics");
    }
}
pub(crate) fn before_timers() {
    if PANIC_NEXT.with(|n| n.replace(false)) {
        panic!("timer_turn_tests_hook: the timers panic");
    }
}
