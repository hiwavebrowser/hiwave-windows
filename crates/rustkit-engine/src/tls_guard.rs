//! Generic RAII guards for thread-local `Cell` / `RefCell` scopes and a
//! one-shot `OnceLock` environment-variable helper.

use std::cell::{Cell, RefCell};
use std::thread::LocalKey;

/// RAII guard that replaces a thread-local `Cell<T>` on entry and restores its
/// previous value on drop (including unwind).
pub(crate) struct TlsCellGuard<T: Copy + 'static> {
    key: &'static LocalKey<Cell<T>>,
    prev: T,
}

impl<T: Copy + 'static> TlsCellGuard<T> {
    pub(crate) fn replace(key: &'static LocalKey<Cell<T>>, next: T) -> Self {
        let prev = key.with(|c| c.replace(next));
        Self { key, prev }
    }
}

impl<T: Copy + 'static> Drop for TlsCellGuard<T> {
    fn drop(&mut self) {
        self.key.with(|c| c.set(self.prev));
    }
}

/// RAII guard that replaces a thread-local `RefCell<T>` on entry and restores
/// its previous value on drop (using `try_borrow_mut` so a panic inside an
/// active borrow never escalates to a double panic).
pub(crate) struct TlsRefCellGuard<T: 'static> {
    key: &'static LocalKey<RefCell<T>>,
    prev: Option<T>,
}

impl<T: 'static> TlsRefCellGuard<T> {
    pub(crate) fn replace(key: &'static LocalKey<RefCell<T>>, next: T) -> Self {
        let prev = key.with(|c| c.replace(next));
        Self { key, prev: Some(prev) }
    }

    pub(crate) fn take_default(key: &'static LocalKey<RefCell<T>>) -> Self
    where
        T: Default,
    {
        Self::replace(key, T::default())
    }
}

impl<T: 'static> Drop for TlsRefCellGuard<T> {
    fn drop(&mut self) {
        if let Some(prev) = self.prev.take() {
            self.key.with(|c| {
                if let Ok(mut slot) = c.try_borrow_mut() {
                    *slot = prev;
                }
            });
        }
    }
}

/// RAII guard that pushes one element onto a thread-local `RefCell<Vec<T>>` on
/// entry and pops it on drop (using `try_borrow_mut` so unwinds stay safe).
pub(crate) struct TlsVecGuard<T: 'static> {
    key: &'static LocalKey<RefCell<Vec<T>>>,
}

impl<T: 'static> TlsVecGuard<T> {
    pub(crate) fn push(key: &'static LocalKey<RefCell<Vec<T>>>, value: T) -> Self {
        key.with(|v| v.borrow_mut().push(value));
        Self { key }
    }
}

impl<T: 'static> Drop for TlsVecGuard<T> {
    fn drop(&mut self) {
        self.key.with(|v| {
            if let Ok(mut stack) = v.try_borrow_mut() {
                stack.pop();
            }
        });
    }
}

/// Cache a `Copy` value computed once from environment variables in a
/// process-global `OnceLock`.
macro_rules! env_once {
    ($ty:ty, $init:expr) => {{
        static VALUE: std::sync::OnceLock<$ty> = std::sync::OnceLock::new();
        *VALUE.get_or_init(|| $init)
    }};
}
pub(crate) use env_once;
