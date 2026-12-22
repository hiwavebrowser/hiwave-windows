//! The cookie jar (RFC 6265 §5): what `Set-Cookie` and `document.cookie`
//! store, and the `Cookie` header each request carries.
//!
//! In memory, shared by every client cloned from the one that made it. Its
//! owner may keep the persistent cookies across runs (PROFILE-PERSISTENCE:
//! [`CookieJar::restore`], [`CookieJar::set_observer`]); session cookies
//! are gone with the process. A `Domain` attribute naming a public suffix
//! (`co.uk`, `github.io`) is refused, so one site cannot set cookies for its
//! siblings. Not here (stated, not half-built): `SameSite` enforcement and
//! cookie prefixes.

use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use url::Url;

/// Most cookies the jar keeps; past it the least recently set go first.
const MAX_COOKIES: usize = 3000;
/// Largest name plus value kept (RFC 6265 §6.1 asks for at least 4096).
const MAX_COOKIE_BYTES: usize = 4096;

#[derive(Debug, Clone)]
struct Cookie {
    name: String,
    value: String,
    /// Lowercase, without a leading dot.
    domain: String,
    host_only: bool,
    path: String,
    expires: Option<SystemTime>,
    secure: bool,
    http_only: bool,
    /// Set order, for the Cookie header's tie-break and eviction.
    created: u64,
}

/// Who is writing a cookie.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CookieSource {
    /// A response's `Set-Cookie`.
    Http,
    /// `document.cookie = ...`: may not set or replace an `HttpOnly` one.
    Script,
}

/// A persistent cookie (one with `Expires` or `Max-Age`) as its owner
/// keeps it on disk (PROFILE-PERSISTENCE). A session cookie is never one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistentCookie {
    pub name: String,
    pub value: String,
    /// Lowercase, without a leading dot.
    pub domain: String,
    pub host_only: bool,
    pub path: String,
    pub expires: SystemTime,
    pub secure: bool,
    pub http_only: bool,
    /// Set order: the `Cookie` header's tie-break and eviction.
    pub created: u64,
}

/// A cookie's identity in the jar (RFC 6265 §5.3 step 11).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CookieKey {
    pub name: String,
    pub domain: String,
    pub path: String,
}

/// What changed in the jar that its owner keeps on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CookieChange {
    /// A persistent cookie was set: keep it (replacing any with its key).
    Upsert(PersistentCookie),
    /// The cookie with this key is gone, or is now a session cookie: drop
    /// any kept copy.
    Remove(CookieKey),
}

/// Told each [`CookieChange`], in order, under the jar's lock: it must
/// only queue (no I/O).
pub type CookieObserver = Box<dyn Fn(CookieChange) + Send + Sync>;

#[derive(Default)]
struct Observer(Option<CookieObserver>);

impl std::fmt::Debug for Observer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() { "Observer(set)" } else { "Observer(none)" })
    }
}

#[derive(Debug, Default)]
pub struct CookieJar {
    inner: Mutex<(Vec<Cookie>, u64)>,
    /// PROFILE-PERSISTENCE: who keeps the persistent cookies (none in the
    /// tools and tests).
    observer: Mutex<Observer>,
}

impl CookieJar {
    pub fn new() -> Self {
        Self::default()
    }

    /// PROFILE-PERSISTENCE: put back the persistent cookies kept from an
    /// earlier run, before any page uses the jar. Expired ones are skipped.
    /// Not reported to the observer. Returns the keys of the ones the
    /// 3,000 cap left out (the oldest), for the owner to drop too.
    pub fn restore(&self, cookies: Vec<PersistentCookie>) -> Vec<CookieKey> {
        let now = SystemTime::now();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let (jar, counter) = &mut *guard;
        for kept in cookies.into_iter().filter(|c| c.expires > now) {
            jar.retain(|c| !(c.name == kept.name && c.domain == kept.domain && c.path == kept.path));
            *counter = (*counter).max(kept.created);
            jar.push(Cookie {
                name: kept.name,
                value: kept.value,
                domain: kept.domain,
                host_only: kept.host_only,
                path: kept.path,
                expires: Some(kept.expires),
                secure: kept.secure,
                http_only: kept.http_only,
                created: kept.created,
            });
        }
        if jar.len() <= MAX_COOKIES {
            return Vec::new();
        }
        jar.sort_by_key(|c| c.created);
        let excess = jar.len() - MAX_COOKIES;
        jar.drain(..excess).filter(|c| c.persistent()).map(|c| c.key()).collect()
    }

    /// PROFILE-PERSISTENCE: report every change to persistent cookies to
    /// `observer` from here on.
    pub fn set_observer(&self, observer: CookieObserver) {
        self.observer.lock().unwrap_or_else(|e| e.into_inner()).0 = Some(observer);
    }

    /// Store one `Set-Cookie` value (or a `document.cookie` assignment)
    /// received for `url`. One that is malformed or not allowed for `url`
    /// changes nothing.
    pub fn set(&self, url: &Url, header: &str, source: CookieSource) {
        let Some(cookie) = parse(url, header, source) else { return };
        let now = SystemTime::now();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let (cookies, counter) = &mut *guard;
        let same = |c: &Cookie| c.name == cookie.name && c.domain == cookie.domain && c.path == cookie.path;
        let mut created = None;
        if let Some(old) = cookies.iter().find(|c| same(c)) {
            // A replacement keeps the old one's place (§5.3 step 11).
            created = Some(old.created);
            if old.http_only && source == CookieSource::Script {
                return;
            }
            // A cookie set over plain http does not replace a secure one.
            if old.secure && url.scheme() != "https" {
                return;
            }
        }
        // PROFILE-PERSISTENCE: what the owner must change on disk, told
        // under this lock so changes to one key arrive in order.
        let observer = self.observer.lock().unwrap_or_else(|e| e.into_inner());
        let observer = observer.0.as_ref();
        let mut changes = Vec::new();
        let replaced_persistent = cookies.iter().any(|c| same(c) && c.persistent());
        cookies.retain(|c| {
            if same(c) {
                return false;
            }
            let live = c.expires.is_none_or(|e| e > now);
            if !live && observer.is_some() {
                changes.push(CookieChange::Remove(c.key()));
            }
            live
        });
        if cookie.expires.is_some_and(|e| e <= now) {
            if replaced_persistent {
                changes.push(CookieChange::Remove(cookie.key()));
            }
            notify(observer, changes);
            return;
        }
        *counter += 1;
        let cookie = Cookie { created: created.unwrap_or(*counter), ..cookie };
        if observer.is_some() {
            if let Some(kept) = cookie.kept() {
                changes.push(CookieChange::Upsert(kept));
            } else if replaced_persistent {
                // A session cookie never reaches disk, and the persistent
                // one it replaced must not come back after a restart.
                changes.push(CookieChange::Remove(cookie.key()));
            }
        }
        cookies.push(cookie);
        if cookies.len() > MAX_COOKIES {
            cookies.sort_by_key(|c| c.created);
            let excess = cookies.len() - MAX_COOKIES;
            for evicted in cookies.drain(..excess) {
                if evicted.persistent() && observer.is_some() {
                    changes.push(CookieChange::Remove(evicted.key()));
                }
            }
        }
        notify(observer, changes);
    }

    /// Forget every cookie (clearing browsing data). The owner is told to
    /// drop each persistent one, under the lock as [`Self::set`] does, so
    /// none comes back on the next launch (R1 6302569261 on #1843).
    pub fn clear(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let observer = self.observer.lock().unwrap_or_else(|e| e.into_inner());
        let observer = observer.0.as_ref();
        let changes = if observer.is_some() {
            guard.0.iter().filter(|c| c.persistent()).map(|c| CookieChange::Remove(c.key())).collect()
        } else {
            Vec::new()
        };
        guard.0.clear();
        notify(observer, changes);
    }

    /// The `Cookie` header for a request to `url`, or `None` with nothing
    /// to send. `for_script` leaves out `HttpOnly` ones (`document.cookie`).
    pub fn header_for(&self, url: &Url, for_script: bool) -> Option<String> {
        let host = url.host_str()?.to_ascii_lowercase();
        let secure = is_secure(url);
        let now = SystemTime::now();
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut matching: Vec<&Cookie> = guard
            .0
            .iter()
            .filter(|c| c.expires.is_none_or(|e| e > now))
            .filter(|c| if c.host_only { host == c.domain } else { domain_matches(&host, &c.domain) })
            .filter(|c| path_matches(url.path(), &c.path))
            .filter(|c| !c.secure || secure)
            .filter(|c| !(for_script && c.http_only))
            .collect();
        if matching.is_empty() {
            return None;
        }
        // Longer paths first, then the earlier set (§5.4 step 2).
        matching.sort_by(|a, b| b.path.len().cmp(&a.path.len()).then(a.created.cmp(&b.created)));
        Some(
            matching
                .iter()
                .map(|c| if c.name.is_empty() { c.value.clone() } else { format!("{}={}", c.name, c.value) })
                .collect::<Vec<_>>()
                .join("; "),
        )
    }
}

fn notify(observer: Option<&CookieObserver>, changes: Vec<CookieChange>) {
    if let Some(observer) = observer {
        changes.into_iter().for_each(observer);
    }
}

impl Cookie {
    /// PROFILE-PERSISTENCE: set with `Expires` or `Max-Age`. A session
    /// cookie (neither) ends with the process and never reaches disk.
    fn persistent(&self) -> bool {
        self.expires.is_some()
    }

    fn key(&self) -> CookieKey {
        CookieKey { name: self.name.clone(), domain: self.domain.clone(), path: self.path.clone() }
    }

    /// What the owner keeps of it: a persistent cookie only.
    fn kept(&self) -> Option<PersistentCookie> {
        Some(PersistentCookie {
            name: self.name.clone(),
            value: self.value.clone(),
            domain: self.domain.clone(),
            host_only: self.host_only,
            path: self.path.clone(),
            expires: self.expires?,
            secure: self.secure,
            http_only: self.http_only,
            created: self.created,
        })
    }
}

/// https, or a loopback host (as browsers treat `http://localhost`).
fn is_secure(url: &Url) -> bool {
    url.scheme() == "https"
        || matches!(url.host(), Some(url::Host::Domain("localhost")))
        || matches!(url.host(), Some(url::Host::Ipv4(ip)) if ip.is_loopback())
        || matches!(url.host(), Some(url::Host::Ipv6(ip)) if ip.is_loopback())
}

/// On the public suffix list (or an unlisted top-level name, by its `*` rule).
fn is_public_suffix(domain: &str) -> bool {
    psl::suffix_str(domain) == Some(domain)
}

fn domain_matches(host: &str, domain: &str) -> bool {
    host == domain
        || (host.ends_with(domain)
            && host.as_bytes()[host.len() - domain.len() - 1] == b'.'
            && host.parse::<std::net::IpAddr>().is_err())
}

/// RFC 6265 §5.1.4.
fn path_matches(request: &str, cookie: &str) -> bool {
    request == cookie
        || (request.starts_with(cookie)
            && (cookie.ends_with('/') || request.as_bytes().get(cookie.len()) == Some(&b'/')))
}

/// The directory of the request path (§5.1.4 default-path).
fn default_path(url: &Url) -> String {
    let path = url.path();
    match path.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => path[..i].into(),
    }
}

/// RFC 6265 §5.2, for `url`.
fn parse(url: &Url, header: &str, source: CookieSource) -> Option<Cookie> {
    let host = url.host_str()?.to_ascii_lowercase();
    let mut parts = header.split(';');
    let pair = parts.next()?;
    let (name, value) = match pair.split_once('=') {
        Some((n, v)) => (n.trim(), v.trim()),
        None => ("", pair.trim()),
    };
    if (name.is_empty() && value.is_empty()) || name.len() + value.len() > MAX_COOKIE_BYTES {
        return None;
    }
    if name.chars().chain(value.chars()).any(|c| c.is_control()) {
        return None;
    }
    let mut cookie = Cookie {
        name: name.into(),
        value: value.into(),
        domain: host.clone(),
        host_only: true,
        path: default_path(url),
        expires: None,
        secure: false,
        http_only: false,
        created: 0,
    };
    let mut max_age = None;
    for attr in parts {
        let (key, val) = match attr.split_once('=') {
            Some((k, v)) => (k.trim(), v.trim()),
            None => (attr.trim(), ""),
        };
        match key.to_ascii_lowercase().as_str() {
            "expires" => {
                if let Ok(when) = httpdate::parse_http_date(val) {
                    cookie.expires = Some(when);
                }
            }
            "max-age" => {
                if let Ok(secs) = val.parse::<i64>() {
                    max_age = Some(secs);
                }
            }
            "domain" if !val.is_empty() => {
                let domain = val.trim_start_matches('.').to_ascii_lowercase();
                if !domain_matches(&host, &domain) {
                    return None;
                }
                // A public suffix is no cookie's domain: refused, unless it
                // is the host itself, which keeps it host-only (§5.3 step 5).
                if is_public_suffix(&domain) {
                    if domain != host {
                        return None;
                    }
                    continue;
                }
                cookie.domain = domain;
                cookie.host_only = false;
            }
            "path" if val.starts_with('/') => cookie.path = val.into(),
            "secure" => cookie.secure = true,
            "httponly" => cookie.http_only = true,
            _ => {}
        }
    }
    // Max-Age wins over Expires (§5.3 step 3).
    if let Some(secs) = max_age {
        cookie.expires = Some(match secs {
            s if s <= 0 => SystemTime::UNIX_EPOCH,
            s => SystemTime::now() + Duration::from_secs(s as u64),
        });
    }
    if cookie.http_only && source == CookieSource::Script {
        return None;
    }
    if cookie.secure && !is_secure(url) {
        return None;
    }
    Some(cookie)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn a_cookie_goes_back_to_its_host_and_path() {
        let jar = CookieJar::new();
        jar.set(&url("https://a.example.com/shop/cart"), "sid=1", CookieSource::Http);
        jar.set(&url("https://a.example.com/"), "lang=en; Path=/", CookieSource::Http);
        assert_eq!(jar.header_for(&url("https://a.example.com/shop/x"), false).as_deref(), Some("sid=1; lang=en"));
        assert_eq!(jar.header_for(&url("https://a.example.com/other"), false).as_deref(), Some("lang=en"));
        assert_eq!(jar.header_for(&url("https://b.example.com/shop/x"), false), None, "host-only");
        assert_eq!(jar.header_for(&url("https://a.example.com/shopping"), false).as_deref(), Some("lang=en"));
    }

    #[test]
    fn a_domain_cookie_reaches_subdomains_and_a_foreign_domain_is_refused() {
        let jar = CookieJar::new();
        jar.set(&url("https://www.example.com/"), "a=1; Domain=.example.com", CookieSource::Http);
        jar.set(&url("https://www.example.com/"), "b=2; Domain=other.com", CookieSource::Http);
        jar.set(&url("https://www.example.com/"), "c=3; Domain=com", CookieSource::Http);
        assert_eq!(jar.header_for(&url("https://api.example.com/"), false).as_deref(), Some("a=1"));
        assert_eq!(jar.header_for(&url("https://other.com/"), false), None);
    }

    #[test]
    fn a_public_suffix_is_no_cookies_domain() {
        let jar = CookieJar::new();
        jar.set(&url("https://a.co.uk/"), "sid=x; Domain=co.uk", CookieSource::Http);
        jar.set(&url("https://x.github.io/"), "sid=y; Domain=.github.io", CookieSource::Script);
        for site in ["https://bank.co.uk/", "https://a.co.uk/", "https://y.github.io/", "https://x.github.io/"] {
            assert_eq!(jar.header_for(&url(site), false), None, "{site}");
        }
        // The suffix's own host keeps it, host-only.
        jar.set(&url("https://github.io/"), "own=1; Domain=github.io", CookieSource::Http);
        assert_eq!(jar.header_for(&url("https://github.io/"), false).as_deref(), Some("own=1"));
        assert_eq!(jar.header_for(&url("https://x.github.io/"), false), None);
        // A registrable domain under a suffix still works.
        jar.set(&url("https://www.shop.co.uk/"), "ok=1; Domain=shop.co.uk", CookieSource::Http);
        assert_eq!(jar.header_for(&url("https://api.shop.co.uk/"), false).as_deref(), Some("ok=1"));
    }

    #[test]
    fn expiry_replacement_secure_and_http_only() {
        let jar = CookieJar::new();
        let u = url("https://example.com/");
        jar.set(&u, "a=1", CookieSource::Http);
        jar.set(&u, "a=2", CookieSource::Http);
        jar.set(&u, "gone=1; Max-Age=0", CookieSource::Http);
        jar.set(&u, "old=1; Expires=Thu, 01 Jan 1970 00:00:01 GMT", CookieSource::Http);
        jar.set(&u, "s=1; Secure", CookieSource::Http);
        jar.set(&u, "h=1; HttpOnly", CookieSource::Http);
        assert_eq!(jar.header_for(&u, false).as_deref(), Some("a=2; s=1; h=1"));
        assert_eq!(jar.header_for(&url("http://example.com/"), false).as_deref(), Some("a=2; h=1"));
        // Script sees and writes around HttpOnly, never over it.
        jar.set(&u, "h=evil", CookieSource::Script);
        jar.set(&u, "x=1; HttpOnly", CookieSource::Script);
        assert_eq!(jar.header_for(&u, true).as_deref(), Some("a=2; s=1"));
        assert_eq!(jar.header_for(&u, false).as_deref(), Some("a=2; s=1; h=1"));
        // Deleting by expiry.
        jar.set(&u, "a=; Max-Age=-1", CookieSource::Script);
        assert_eq!(jar.header_for(&u, true).as_deref(), Some("s=1"));
    }

    #[test]
    fn http_cannot_set_or_replace_a_secure_cookie_except_on_loopback() {
        let jar = CookieJar::new();
        jar.set(&url("http://example.com/"), "s=1; Secure", CookieSource::Http);
        assert_eq!(jar.header_for(&url("https://example.com/"), false), None);
        jar.set(&url("http://127.0.0.1:8000/"), "s=1; Secure", CookieSource::Http);
        assert_eq!(jar.header_for(&url("http://127.0.0.1:8000/"), false).as_deref(), Some("s=1"));
    }

    #[test]
    fn path_without_a_slash_control_chars_and_oversized_names_are_refused() {
        let jar = CookieJar::new();
        let u = url("https://example.com/shop/cart");
        // Path must start with `/` (§5.2.4); otherwise the default path stays.
        jar.set(&u, "a=1; Path=shop", CookieSource::Http);
        assert_eq!(
            jar.header_for(&url("https://example.com/shop/x"), false).as_deref(),
            Some("a=1")
        );
        assert_eq!(
            jar.header_for(&url("https://example.com/other"), false),
            None,
            "default path is /shop, not Path=shop"
        );
        // Control characters inside name or value are refused (§5.2).
        // A leading/trailing newline is trimmed before the check; mid-string is not.
        jar.set(&u, "ba\nd=1", CookieSource::Http);
        jar.set(&u, "ok=has\u{1}x", CookieSource::Http);
        assert_eq!(
            jar.header_for(&url("https://example.com/shop/x"), false).as_deref(),
            Some("a=1")
        );
        // Name+value over the 4096-byte floor is dropped.
        let huge = format!("n={}", "x".repeat(MAX_COOKIE_BYTES));
        jar.set(&u, &huge, CookieSource::Http);
        assert_eq!(
            jar.header_for(&url("https://example.com/shop/x"), false).as_deref(),
            Some("a=1")
        );
    }

    /// CLEAR-DATA-COOKIES. Suite: `cargo test -p rustkit-http --lib`.
    #[test]
    fn clear_forgets_every_cookie() {
        let jar = CookieJar::new();
        let u = url("https://example.com/");
        jar.set(&u, "a=1", CookieSource::Http);
        jar.set(&u, "h=1; HttpOnly", CookieSource::Http);
        jar.clear();
        assert_eq!(jar.header_for(&u, false), None);
        jar.set(&u, "b=2", CookieSource::Http);
        assert_eq!(jar.header_for(&u, false).as_deref(), Some("b=2"), "the jar still takes new ones");
    }

    /// MULTI-VIEW-TABS: every tab's engine shares one jar, so a panic on one
    /// page thread while it holds the lock must not break every later
    /// request in every tab. Suite: `cargo test -p rustkit-http --lib`
    /// (develop-compile).
    #[test]
    fn a_poisoned_jar_keeps_working() {
        let jar = std::sync::Arc::new(CookieJar::new());
        let u = url("https://example.com/");
        jar.set(&u, "before=1", CookieSource::Http);
        let held = std::sync::Arc::clone(&jar);
        let _ = std::thread::spawn(move || {
            let _guard = held.inner.lock().unwrap();
            panic!("a page thread panics while holding the jar");
        })
        .join();
        assert!(jar.inner.is_poisoned());
        jar.set(&u, "after=2", CookieSource::Http);
        assert_eq!(jar.header_for(&u, false).as_deref(), Some("before=1; after=2"));
    }
}
