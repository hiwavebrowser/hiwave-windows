//! `Sec-Fetch-Site` (Fetch Metadata): how a request's target relates to the
//! document that made it, and how that changes along a redirect chain
//! (REQUEST-DEST-HEADERS).
//!
//! Chrome 148, measured with a loopback probe (docs/diagnostics/2026-12-16/
//! request-dest-headers): `same-origin` for the page's own origin,
//! `cross-site` for another site, `none` for a navigation the user started.
//! Sites are schemeful: same scheme and the same registrable domain (public
//! suffix list); an IP address or a host with no registrable domain is its
//! own site.

use url::Url;

/// The four values of `Sec-Fetch-Site`, most trusted first.
pub const SAME_ORIGIN: &str = "same-origin";
pub const SAME_SITE: &str = "same-site";
pub const CROSS_SITE: &str = "cross-site";
pub const NONE: &str = "none";

/// The registrable domain of `url`'s host, or the whole host when it has none
/// (an IP address, `localhost`, a bare public suffix).
fn site_host(url: &Url) -> Option<String> {
    match url.host()? {
        url::Host::Domain(d) => {
            let d = d.trim_end_matches('.').to_ascii_lowercase();
            Some(psl::domain_str(&d).map(str::to_string).unwrap_or(d))
        }
        other => Some(other.to_string()),
    }
}

/// Whether two URLs are the same (schemeful) site.
pub fn same_site(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme() && site_host(a).is_some() && site_host(a) == site_host(b)
}

/// `Sec-Fetch-Site` for a request from a document at `initiator` to `target`.
pub fn relation(initiator: &Url, target: &Url) -> &'static str {
    if initiator.origin() == target.origin() && initiator.origin().is_tuple() {
        SAME_ORIGIN
    } else if same_site(initiator, target) {
        SAME_SITE
    } else {
        CROSS_SITE
    }
}

/// `Sec-Fetch-Site` after a redirect from `from` to `to`, given the value the
/// hop to `from` carried. The value is the least trusted relation between the
/// initiator and any URL of the chain; the initiator stood in `current`'s
/// relation to `from`, so its relation to `to` follows from `from`'s.
/// `none` (a navigation the user started) stays `none`.
pub fn after_redirect(current: &str, from: &Url, to: &Url) -> &'static str {
    match current {
        NONE => NONE,
        SAME_ORIGIN => relation(from, to),
        SAME_SITE if same_site(from, to) => SAME_SITE,
        _ => CROSS_SITE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn relation_by_origin_then_registrable_domain() {
        assert_eq!(
            relation(
                &u("https://www.example.com/a"),
                &u("https://www.example.com/b")
            ),
            SAME_ORIGIN
        );
        assert_eq!(
            relation(
                &u("https://www.example.com/"),
                &u("https://cdn.example.com/x.js")
            ),
            SAME_SITE
        );
        assert_eq!(
            relation(
                &u("https://www.example.com/"),
                &u("https://example.org/x.js")
            ),
            CROSS_SITE
        );
        // Schemeful: http and https of one domain are different sites.
        assert_eq!(
            relation(&u("http://example.com/"), &u("https://example.com/")),
            CROSS_SITE
        );
        // A public suffix is not a site: two github.io pages are cross-site.
        assert_eq!(
            relation(&u("https://a.github.io/"), &u("https://b.github.io/")),
            CROSS_SITE
        );
        // The probe's pair: 127.0.0.1 and localhost on one port are different sites (Chrome 148: cross-site).
        assert_eq!(
            relation(&u("http://127.0.0.1:9/"), &u("http://localhost:9/x")),
            CROSS_SITE
        );
        assert_eq!(
            relation(&u("http://127.0.0.1:9/"), &u("http://127.0.0.1:9/x")),
            SAME_ORIGIN
        );
    }

    #[test]
    fn redirects_only_lower_trust() {
        let page = u("https://www.example.com/");
        let cdn = u("https://cdn.example.com/a");
        let other = u("https://tracker.test/b");
        assert_eq!(
            after_redirect(SAME_ORIGIN, &page, &u("https://www.example.com/c")),
            SAME_ORIGIN
        );
        assert_eq!(after_redirect(SAME_ORIGIN, &page, &cdn), SAME_SITE);
        assert_eq!(after_redirect(SAME_SITE, &cdn, &page), SAME_SITE);
        assert_eq!(after_redirect(SAME_SITE, &cdn, &other), CROSS_SITE);
        assert_eq!(after_redirect(CROSS_SITE, &other, &page), CROSS_SITE);
        assert_eq!(after_redirect(NONE, &page, &other), NONE);
    }
}
