//! PROFILE-PERSISTENCE phase 1 (design: docs/design/PROFILE_PERSISTENCE.md,
//! #1841): what the jar tells its owner to keep on disk, and the jar it
//! rebuilds from that. A session cookie (no `Expires`, no `Max-Age`) is
//! never reported for writing, and replacing a persistent one with it
//! removes the kept row. Suite: `cargo test -p rustkit-http --lib`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use url::Url;

use crate::cookies::{CookieChange, CookieKey, PersistentCookie};
use crate::{CookieJar, CookieSource};

fn url(s: &str) -> Url {
    Url::parse(s).unwrap()
}

/// A jar whose changes the test reads.
fn observed() -> (CookieJar, Arc<Mutex<Vec<CookieChange>>>) {
    let jar = CookieJar::new();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    jar.set_observer(Box::new(move |change| sink.lock().unwrap().push(change)));
    (jar, seen)
}

fn key(name: &str, domain: &str, path: &str) -> CookieKey {
    CookieKey { name: name.into(), domain: domain.into(), path: path.into() }
}

fn kept(name: &str, value: &str, expires: SystemTime, created: u64) -> PersistentCookie {
    PersistentCookie {
        name: name.into(),
        value: value.into(),
        domain: "example.com".into(),
        host_only: true,
        path: "/".into(),
        expires,
        secure: false,
        http_only: false,
        created,
    }
}

fn hour() -> SystemTime {
    SystemTime::now() + Duration::from_secs(3600)
}

#[test]
fn a_session_cookie_is_never_reported_and_a_persistent_one_is() {
    let (jar, seen) = observed();
    let u = url("https://example.com/");
    jar.set(&u, "session=1", CookieSource::Http);
    jar.set(&u, "kept=2; Max-Age=3600; Secure; HttpOnly", CookieSource::Http);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "{seen:?}");
    let CookieChange::Upsert(c) = &seen[0] else { panic!("{seen:?}") };
    assert_eq!((c.name.as_str(), c.value.as_str(), c.domain.as_str(), c.path.as_str()), ("kept", "2", "example.com", "/"));
    assert!(c.host_only && c.secure && c.http_only);
    assert!(c.expires > SystemTime::now() + Duration::from_secs(3500));
}

/// Privacy: a persistent cookie replaced by a session cookie of the same
/// name, domain and path loses its row; the session value is never
/// reported.
#[test]
fn a_persistent_cookie_replaced_by_a_session_one_is_removed() {
    let (jar, seen) = observed();
    let u = url("https://example.com/");
    jar.set(&u, "id=old; Max-Age=3600", CookieSource::Http);
    jar.set(&u, "id=secret-session", CookieSource::Http);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(seen[1], CookieChange::Remove(key("id", "example.com", "/")));
    assert!(!format!("{seen:?}").contains("secret-session"));
    assert_eq!(jar.header_for(&u, false).as_deref(), Some("id=secret-session"));
}

#[test]
fn max_age_zero_and_a_past_expires_are_removals() {
    let (jar, seen) = observed();
    let u = url("https://example.com/");
    jar.set(&u, "a=1; Max-Age=3600", CookieSource::Http);
    jar.set(&u, "b=1; Max-Age=3600", CookieSource::Http);
    jar.set(&u, "a=; Max-Age=0", CookieSource::Http);
    jar.set(&u, "b=; Expires=Thu, 01 Jan 1970 00:00:00 GMT", CookieSource::Http);
    let seen = seen.lock().unwrap();
    assert_eq!(&seen[2..], [CookieChange::Remove(key("a", "example.com", "/")), CookieChange::Remove(key("b", "example.com", "/"))]);
    assert_eq!(jar.header_for(&u, false), None);
}

/// A removal of a cookie the jar never had, or a session one, is not reported.
#[test]
fn removing_a_session_cookie_reports_nothing() {
    let (jar, seen) = observed();
    let u = url("https://example.com/");
    jar.set(&u, "s=1", CookieSource::Http);
    jar.set(&u, "s=; Max-Age=0", CookieSource::Http);
    jar.set(&u, "never=; Max-Age=0", CookieSource::Http);
    assert!(seen.lock().unwrap().is_empty(), "{:?}", seen.lock().unwrap());
}

#[test]
fn restore_brings_back_live_cookies_in_their_order_and_skips_expired_ones() {
    let (jar, seen) = observed();
    let u = url("https://example.com/");
    jar.restore(vec![
        kept("second", "2", hour(), 20),
        kept("gone", "x", SystemTime::now() - Duration::from_secs(1), 5),
        kept("first", "1", hour(), 10),
    ]);
    assert_eq!(jar.header_for(&u, false).as_deref(), Some("first=1; second=2"));
    assert!(seen.lock().unwrap().is_empty(), "a restore is not a change to write back");
    // A cookie set after the restore comes after the restored ones.
    jar.set(&u, "third=3", CookieSource::Http);
    assert_eq!(jar.header_for(&u, false).as_deref(), Some("first=1; second=2; third=3"));
}

/// A restored cookie that expires later is swept as a removal.
#[test]
fn an_expired_cookie_swept_out_is_a_removal() {
    let (jar, seen) = observed();
    let u = url("https://example.com/");
    jar.restore(vec![kept("brief", "1", SystemTime::now() + Duration::from_millis(300), 1)]);
    std::thread::sleep(Duration::from_millis(400));
    jar.set(&u, "other=1", CookieSource::Http);
    assert_eq!(*seen.lock().unwrap(), [CookieChange::Remove(key("brief", "example.com", "/"))]);
}

/// The 3,000 cap evicts the oldest; an evicted persistent cookie is a removal.
#[test]
fn eviction_past_the_cap_removes_the_evicted_rows() {
    let (jar, seen) = observed();
    let u = url("https://example.com/");
    for i in 0..3001 {
        jar.set(&u, &format!("c{i}=1; Max-Age=3600"), CookieSource::Http);
    }
    let seen = seen.lock().unwrap();
    let removed: Vec<_> = seen.iter().filter(|c| matches!(c, CookieChange::Remove(_))).collect();
    assert_eq!(removed, [&CookieChange::Remove(key("c0", "example.com", "/"))]);
}

/// A jar with no observer (every engine the tools build) reports to no one.
#[test]
fn a_jar_without_an_observer_still_works() {
    let jar = CookieJar::new();
    let u = url("https://example.com/");
    jar.set(&u, "a=1; Max-Age=3600", CookieSource::Http);
    assert_eq!(jar.header_for(&u, false).as_deref(), Some("a=1"));
}

/// #1844 R2: what the cap leaves out at restore is named, so the owner
/// deletes it rather than keep a row that never comes back.
#[test]
fn restore_names_what_the_cap_left_out() {
    let jar = CookieJar::new();
    let cookies = (0..3001u64).map(|i| kept(&format!("c{i}"), "1", hour(), i + 1)).collect();
    assert_eq!(jar.restore(cookies), [key("c0", "example.com", "/")]);
    assert_eq!(jar.restore(vec![kept("one", "1", hour(), 9000)]), [key("c1", "example.com", "/")]);
}

/// CLEAR-DATA-COOKIES (R1 6302569261 on #1843): clearing the jar tells its
/// owner to drop every kept cookie, so none comes back on the next launch.
/// A session cookie was never kept, so it is not reported.
#[test]
fn clear_removes_every_persistent_cookie_from_the_owner() {
    let (jar, seen) = observed();
    let u = url("https://example.com/");
    jar.set(&u, "p=1; Max-Age=3600", CookieSource::Http);
    jar.set(&u, "s=1", CookieSource::Http);
    jar.set(&url("https://example.com/a/"), "q=1; Max-Age=3600; Path=/a", CookieSource::Http);
    seen.lock().unwrap().clear();
    jar.clear();
    let mut removed = seen.lock().unwrap().clone();
    removed.sort_by(|a, b| format!("{a:?}").cmp(&format!("{b:?}")));
    assert_eq!(
        removed,
        [CookieChange::Remove(key("p", "example.com", "/")), CookieChange::Remove(key("q", "example.com", "/a"))]
    );
    assert_eq!(jar.header_for(&u, false), None);
}
