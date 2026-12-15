//! WEB-STORAGE-ORIGIN: `localStorage` and `sessionStorage` for the whole
//! process.
//!
//! `localStorage` is the origin's: every document of that origin, in every
//! view and every engine (the app runs one engine per content view, some on
//! their own threads), reads and writes the same area. `sessionStorage` is
//! the origin's within one tab: a view keeps its [`Tab`] across
//! navigations, so its session areas outlive them and a reload. Both last
//! as long as the process. Nothing is written to disk.
//!
//! A `localStorage` write that changes the area queues a `storage` event
//! for every other tab showing a document of that origin (Chrome 148; the
//! writer gets none). Each engine takes its views' events at its next script
//! turn and dispatches them ([`take_events`]).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// Chrome 148's quota per area: 10 MiB counted as UTF-16, keys and values
/// (`tools/parity_oracle/web_storage_log.mjs`: four 1 Mi-character values fit,
/// the fifth throws `QuotaExceededError`).
pub(crate) const QUOTA_BYTES: usize = 10 * 1024 * 1024;

/// Which storage a call is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Area {
    Local,
    Session,
}

/// One area: items in insertion order (`key(n)`; Chrome's own order is its
/// hash map's) and their size in UTF-16 bytes.
#[derive(Default, Clone)]
struct Items {
    order: Vec<String>,
    values: HashMap<String, String>,
    bytes: usize,
}

fn utf16_bytes(s: &str) -> usize {
    s.encode_utf16().count() * 2
}

impl Items {
    fn get(&self, key: &str) -> Option<String> {
        self.values.get(key).cloned()
    }

    /// The old value, or `Err` when the area would go over quota.
    fn set(&mut self, key: &str, value: &str) -> Result<Option<String>, ()> {
        let old = self.values.get(key).cloned();
        let before = old.as_deref().map_or(0, |v| utf16_bytes(key) + utf16_bytes(v));
        let after = utf16_bytes(key) + utf16_bytes(value);
        if after > before && self.bytes - before + after > QUOTA_BYTES {
            return Err(());
        }
        self.bytes = self.bytes - before + after;
        if old.is_none() {
            self.order.push(key.to_string());
        }
        self.values.insert(key.to_string(), value.to_string());
        Ok(old)
    }

    fn remove(&mut self, key: &str) -> Option<String> {
        let old = self.values.remove(key)?;
        self.bytes -= utf16_bytes(key) + utf16_bytes(&old);
        self.order.retain(|k| k != key);
        Some(old)
    }
}

/// A `storage` event for one tab to dispatch.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StorageEvent {
    pub key: Option<String>,
    pub old_value: Option<String>,
    pub new_value: Option<String>,
    /// The writing document's URL.
    pub url: String,
}

#[derive(Default)]
struct Store {
    local: HashMap<String, Items>,
    session: HashMap<(u64, String), Items>,
    /// Each live tab's current document origin and its undelivered events.
    tabs: HashMap<u64, (String, Vec<StorageEvent>)>,
}

fn store() -> &'static Mutex<Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE.get_or_init(Default::default)
}

fn with<R>(f: impl FnOnce(&mut Store) -> R) -> R {
    let mut guard = store().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    f(&mut guard)
}

/// A view's browsing context for storage: its session areas and its
/// events. Dropping it (the view goes) drops both.
#[derive(Debug)]
pub(crate) struct Tab(u64);

impl Tab {
    pub(crate) fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Tab(NEXT.fetch_add(1, Ordering::Relaxed))
    }

    pub(crate) fn id(&self) -> u64 {
        self.0
    }
}

impl Drop for Tab {
    fn drop(&mut self) {
        let id = self.0;
        with(|s| {
            s.tabs.remove(&id);
            s.session.retain(|(tab, _), _| *tab != id);
        });
    }
}

/// The app's tabs share a key space with the views' own [`Tab`]s: an app
/// tab's key has this bit set (#1839 R2: the app shows every tab in one
/// content view, so `sessionStorage` is keyed by the app's tab, which it
/// names with [`crate::Engine::set_storage_tab`]).
const APP_TAB: u64 = 1 << 63;

/// The store key of the app's tab `app_tab`.
pub(crate) fn app_tab_key(app_tab: u64) -> u64 {
    APP_TAB | app_tab
}

/// The app closed tab `app_tab`: its `sessionStorage` areas go, and it
/// hears no more events.
pub(crate) fn close_app_tab(app_tab: u64) {
    let key = app_tab_key(app_tab);
    with(|s| {
        s.tabs.remove(&key);
        s.session.retain(|(tab, _), _| *tab != key);
    });
}

/// The tab no longer shows a document (another tab took its view): it
/// hears no events until it shows one again.
pub(crate) fn hide(tab: u64) {
    with(|s| {
        s.tabs.remove(&tab);
    });
}

/// How many `sessionStorage` areas the store holds for the app's tab
/// `app_tab` (tests: closing a tab drops them).
pub(crate) fn session_areas_of_app_tab(app_tab: u64) -> usize {
    let key = app_tab_key(app_tab);
    with(|s| s.session.keys().filter(|(tab, _)| *tab == key).count())
}

/// The tab now shows a document of `origin`: it hears that origin's
/// events from here on, and any it had not taken are dropped.
pub(crate) fn show(tab: u64, origin: &str) {
    with(|s| {
        s.tabs.insert(tab, (origin.to_string(), Vec::new()));
    });
}

/// The events queued for `tab` since it last took them.
pub(crate) fn take_events(tab: u64) -> Vec<StorageEvent> {
    with(|s| s.tabs.get_mut(&tab).map(|(_, queue)| std::mem::take(queue)).unwrap_or_default())
}

/// True when some event waits for `tab`.
pub(crate) fn has_events(tab: u64) -> bool {
    with(|s| s.tabs.get(&tab).is_some_and(|(_, queue)| !queue.is_empty()))
}

fn items<'a>(s: &'a mut Store, area: Area, tab: u64, origin: &str) -> &'a mut Items {
    match area {
        Area::Local => s.local.entry(origin.to_string()).or_default(),
        Area::Session => s.session.entry((tab, origin.to_string())).or_default(),
    }
}

fn notify(s: &mut Store, writer: u64, origin: &str, event: StorageEvent) {
    for (tab, (shown, queue)) in s.tabs.iter_mut() {
        if *tab != writer && shown == origin {
            queue.push(event.clone());
        }
    }
}

/// One Storage operation from script. `op` is `get`, `set`, `remove`,
/// `clear`, `key`, `length` or `keys`; `Err` is a quota failure.
pub(crate) enum Answer {
    Value(Option<String>),
    Length(usize),
    Keys(Vec<String>),
    Done,
}

pub(crate) fn call(
    area: Area,
    tab: u64,
    origin: &str,
    url: &str,
    op: &str,
    key: Option<&str>,
    value: Option<&str>,
) -> Result<Answer, ()> {
    with(|s| {
        let key = key.unwrap_or("");
        let answer = match op {
            "get" => Answer::Value(items(s, area, tab, origin).get(key)),
            "length" => Answer::Length(items(s, area, tab, origin).order.len()),
            "keys" => Answer::Keys(items(s, area, tab, origin).order.clone()),
            "key" => {
                let n: usize = key.parse().unwrap_or(usize::MAX);
                Answer::Value(items(s, area, tab, origin).order.get(n).cloned())
            }
            "set" => {
                let value = value.unwrap_or("");
                let old = items(s, area, tab, origin).set(key, value)?;
                if area == Area::Local && old.as_deref() != Some(value) {
                    let event = StorageEvent {
                        key: Some(key.to_string()),
                        old_value: old,
                        new_value: Some(value.to_string()),
                        url: url.to_string(),
                    };
                    notify(s, tab, origin, event);
                }
                Answer::Done
            }
            "remove" => {
                let old = items(s, area, tab, origin).remove(key);
                if area == Area::Local && old.is_some() {
                    let event = StorageEvent { key: Some(key.to_string()), old_value: old, new_value: None, url: url.to_string() };
                    notify(s, tab, origin, event);
                }
                Answer::Done
            }
            "clear" => {
                let area_items = items(s, area, tab, origin);
                let had = !area_items.order.is_empty();
                *area_items = Items::default();
                if area == Area::Local && had {
                    let event = StorageEvent { key: None, old_value: None, new_value: None, url: url.to_string() };
                    notify(s, tab, origin, event);
                }
                Answer::Done
            }
            _ => Answer::Done,
        };
        Ok(answer)
    })
}
