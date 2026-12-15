//! BroadcastChannel's host side (HTML §9.6): one hub for the process, so a
//! message reaches every same-key channel of every page and frame, whichever
//! view it belongs to.
//!
//! A channel's key is made here, never from anything page script can write:
//! the storage partition (the top-level document's origin, as the engine set
//! it on the top page's bindings and handed to each frame's at creation), the
//! realm's origin (as the engine set it: `set_location`, or the creator's for
//! about:blank) and the channel's name. An opaque origin is a token of its
//! realm alone. The sender's origin on the event is the engine's too. A post
//! appends `(channel, data, origin)` to the inbox of every OTHER open
//! channel with the sender's key, in channel creation order, and wakes the
//! live loop. Each realm drains its own inbox from the timer pump
//! (`__rk.broadcastPump`), so a message is always a task of the receiving
//! page, never a call inside the sender's script. `data` is a structured
//! clone's string (structured_clone.js): no object crosses realms.
//!
//! A realm's channels leave the hub when its bindings drop (a navigation,
//! a closed tab or frame): [`Guard`].

use rustkit_js::{JsRuntime, JsValue};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// One realm's undelivered messages: `(channel id, data, origin)`.
type Inbox = Arc<Mutex<VecDeque<(u64, String, String)>>>;

/// At most this many messages wait in one realm's inbox; later ones are
/// dropped (a page that never yields cannot grow another page's memory).
const MAX_INBOX: usize = 4096;
/// At most this many messages a realm's pump delivers in one turn; the
/// rest wait, in order, for the next turns.
const MAX_ITEMS_PER_POLL: usize = 256;

struct Channel {
    key: String,
    inbox: Inbox,
}

#[derive(Default)]
struct Hub {
    next_id: u64,
    channels: HashMap<u64, Channel>,
    /// Open channel ids by key, in creation order (ids only grow and are appended).
    by_key: HashMap<String, Vec<u64>>,
}

impl Hub {
    fn remove(&mut self, id: u64) {
        if let Some(ch) = self.channels.remove(&id) {
            if let Some(ids) = self.by_key.get_mut(&ch.key) {
                ids.retain(|&x| x != id);
                if ids.is_empty() {
                    self.by_key.remove(&ch.key);
                }
            }
        }
    }
}

fn hub() -> &'static Mutex<Hub> {
    static HUB: OnceLock<Mutex<Hub>> = OnceLock::new();
    HUB.get_or_init(|| Mutex::new(Hub { next_id: 1, ..Hub::default() }))
}

/// Realm identities, for opaque origins (equal only to themselves).
static NEXT_REALM: AtomicU64 = AtomicU64::new(1);

type Wake = Arc<dyn Fn() + Send + Sync>;

fn wake_slot() -> &'static Mutex<Option<Wake>> {
    static WAKE: OnceLock<Mutex<Option<Wake>>> = OnceLock::new();
    WAKE.get_or_init(|| Mutex::new(None))
}

/// What wakes the live loop after a post (the engine sets its live wake
/// here). Without one, tests run the receiving pages' turns themselves.
pub fn set_wake(wake: Wake) {
    *wake_slot().lock().unwrap_or_else(|e| e.into_inner()) = Some(wake);
}

fn wake() {
    let wake = wake_slot().lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(wake) = wake {
        wake();
    }
}

/// One realm's channels and inbox, and who it is.
struct Registry {
    inbox: Inbox,
    open: RefCell<HashSet<u64>>,
    uid: u64,
    /// The realm's origin as the engine set it ("null": opaque).
    origin: RefCell<String>,
    /// The top-level document's partition, for a frame; `None` on a top-level page (its own).
    partition: RefCell<Option<String>>,
}

impl Registry {
    /// The origin as a key part: an opaque one is this realm's alone.
    fn origin_key(&self) -> String {
        let o = self.origin.borrow();
        if o.as_str() == "null" || o.is_empty() {
            format!("opaque#{}", self.uid)
        } else {
            o.clone()
        }
    }

    fn partition(&self) -> String {
        self.partition.borrow().clone().unwrap_or_else(|| self.origin_key())
    }

    fn close_all(&self) {
        let ids: Vec<u64> = self.open.borrow_mut().drain().collect();
        if ids.is_empty() {
            return;
        }
        let mut h = hub().lock().unwrap_or_else(|e| e.into_inner());
        for id in ids {
            h.remove(id);
        }
        drop(h);
        self.inbox.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// Takes the realm's channels out of the hub when the realm's bindings go
/// away (the JS context may keep the host functions alive past the page).
pub struct Guard(Rc<Registry>);

impl Guard {
    /// Messages waiting for this realm's pump.
    pub fn pending(&self) -> usize {
        self.0.inbox.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// The realm's origin, from the engine (`DomBindings::set_location`, `inherit_origin_from`).
    pub(crate) fn set_origin(&self, origin: &str) {
        *self.0.origin.borrow_mut() = origin.to_string();
    }

    /// The storage partition this realm's frames inherit: a top-level page's own origin key,
    /// or the one it inherited.
    pub(crate) fn partition(&self) -> String {
        self.0.partition()
    }

    /// A frame's partition: its top-level document's ([`Self::partition`] of its parent).
    pub(crate) fn set_partition(&self, partition: String) {
        *self.0.partition.borrow_mut() = Some(partition);
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.close_all();
    }
}

/// Tests: how many open channels' keys mention `needle` (an origin).
#[cfg(test)]
pub(crate) fn open_channels_with(needle: &str) -> usize {
    hub().lock().unwrap_or_else(|e| e.into_inner()).channels.values().filter(|c| c.key.contains(needle)).count()
}

fn arg_str(args: &[JsValue], i: usize) -> String {
    match args.get(i) {
        Some(JsValue::String(s)) => s.clone(),
        _ => String::new(),
    }
}

fn arg_id(args: &[JsValue], i: usize) -> u64 {
    match args.get(i) {
        Some(JsValue::Number(n)) if *n >= 1.0 => *n as u64,
        _ => 0,
    }
}

/// Install `__rustkit_bc_*` on a realm's runtime.
pub fn install(runtime: &mut JsRuntime) -> Result<Guard, rustkit_js::JsError> {
    let reg = Rc::new(Registry {
        inbox: Arc::new(Mutex::new(VecDeque::new())),
        open: RefCell::new(HashSet::new()),
        uid: NEXT_REALM.fetch_add(1, Ordering::Relaxed),
        origin: RefCell::new("null".to_string()),
        partition: RefCell::new(None),
    });

    // open(name) -> channel id. The key's partition and origin are this realm's, as the engine set them.
    let r = reg.clone();
    runtime.register_host_function(
        "__rustkit_bc_open",
        1,
        Box::new(move |args| {
            let key = json!([r.partition(), r.origin_key(), arg_str(args, 0)]).to_string();
            let mut h = hub().lock().unwrap_or_else(|e| e.into_inner());
            let id = h.next_id;
            h.next_id += 1;
            h.by_key.entry(key.clone()).or_default().push(id);
            h.channels.insert(id, Channel { key, inbox: r.inbox.clone() });
            r.open.borrow_mut().insert(id);
            JsValue::Number(id as f64)
        }),
    )?;

    // post(id, data): every other open channel with the sender's key. The event's origin is the
    // realm's own, serialized ("null" when opaque).
    let r = reg.clone();
    runtime.register_host_function(
        "__rustkit_bc_post",
        2,
        Box::new(move |args| {
            let (id, data) = (arg_id(args, 0), arg_str(args, 1));
            let origin = {
                let o = r.origin.borrow();
                if o.is_empty() { "null".to_string() } else { o.clone() }
            };
            if !r.open.borrow().contains(&id) {
                return JsValue::Undefined;
            }
            let mut delivered = false;
            {
                let h = hub().lock().unwrap_or_else(|e| e.into_inner());
                let Some(key) = h.channels.get(&id).map(|c| c.key.clone()) else {
                    return JsValue::Undefined;
                };
                for &to in h.by_key.get(&key).map(|v| v.as_slice()).unwrap_or(&[]) {
                    if to == id {
                        continue;
                    }
                    let Some(ch) = h.channels.get(&to) else { continue };
                    let mut q = ch.inbox.lock().unwrap_or_else(|e| e.into_inner());
                    if q.len() < MAX_INBOX {
                        q.push_back((to, data.clone(), origin.clone()));
                        delivered = true;
                    }
                }
            }
            if delivered {
                wake();
            }
            JsValue::Undefined
        }),
    )?;

    // close(id)
    let r = reg.clone();
    runtime.register_host_function(
        "__rustkit_bc_close",
        1,
        Box::new(move |args| {
            let id = arg_id(args, 0);
            if r.open.borrow_mut().remove(&id) {
                hub().lock().unwrap_or_else(|e| e.into_inner()).remove(id);
                // What was queued for it is not delivered (HTML: a closed channel gets no message).
                r.inbox.lock().unwrap_or_else(|e| e.into_inner()).retain(|(to, _, _)| *to != id);
            }
            JsValue::Undefined
        }),
    )?;

    // poll() -> JSON [[id, data, origin], ...], at most MAX_ITEMS_PER_POLL
    let r = reg.clone();
    runtime.register_host_function(
        "__rustkit_bc_poll",
        0,
        Box::new(move |_| {
            let mut q = r.inbox.lock().unwrap_or_else(|e| e.into_inner());
            if q.is_empty() {
                return JsValue::String("[]".into());
            }
            let n = q.len().min(MAX_ITEMS_PER_POLL);
            let items: Vec<Value> = q.drain(..n).map(|(id, d, o)| json!([id, d, o])).collect();
            JsValue::String(Value::Array(items).to_string())
        }),
    )?;

    Ok(Guard(reg))
}
