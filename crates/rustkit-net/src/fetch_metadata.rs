//! The Fetch Metadata (`Sec-Fetch-Dest`, `-Mode`, `-Site`, `-User`),
//! `Upgrade-Insecure-Requests` and `Accept` a request carries, by what it is
//! for (REQUEST-DEST-HEADERS).
//!
//! Before this the transport put a top-level navigation's headers on every
//! request: a script, a stylesheet and an XHR all said `document` /
//! `navigate` / `none` / `?1` with the HTML `Accept`. Values here are Chrome
//! for Testing 148.0.7778.216's, measured on a loopback probe
//! (docs/diagnostics/2026-12-16/request-dest-headers/chrome-148.json):
//!
//! | destination | Dest | Mode (default) | Accept |
//! |---|---|---|---|
//! | Document | document | navigate | the transport's navigation Accept |
//! | Iframe | iframe | navigate | the transport's navigation Accept |
//! | Style | style | no-cors | `text/css,*/*;q=0.1` |
//! | Script | script | no-cors (module: cors) | `*/*` |
//! | Image | image | no-cors | [`IMAGE_ACCEPT`] |
//! | Font | font | cors | `*/*` |
//! | Video / Audio | video / audio | no-cors | `*/*`, with `Accept-Encoding: identity;q=1, *;q=0` |
//! | Fetch / Xhr / Other | empty | cors (Other: no-cors) | `*/*` |
//!
//! `Sec-Fetch-Site` is the request's relation to the document that made it
//! (its `referrer` field); a navigation with no document behind it is one the
//! user started: `none`. A top-level navigation carries `Sec-Fetch-User: ?1`
//! when the user started it (no document behind it) or the document that did
//! had a user gesture (`user_activation`); an iframe never does. A CORS-mode request
//! sends the page's `Origin` ([`origin`]). `Upgrade-Insecure-Requests`
//! goes on navigations only. A header the caller set (a page's `Accept` on
//! fetch or XHR) is never replaced.
//!
//! The transport sends the `Sec-Fetch-*` set only to potentially trustworthy URLs (https, loopback), as
//! Chrome does, and recomputes `Sec-Fetch-Site` on every redirect hop (rustkit-http).
//!
//! Known gaps, left for later rows: a classic `<script crossorigin>` reads `no-cors` (so it sends no `Origin` yet).

use http::{HeaderMap, HeaderName, HeaderValue};
use rustkit_http::fetch_site;

use crate::policy::RequestMode;
use crate::{Request, RequestDestination};

/// The `Accept` of an image request: Chrome 148's without `image/avif`, which
/// rustkit-codecs cannot decode (image CDNs answer AVIF to a header that
/// lists it). Add `image/avif` back when a decoder lands.
pub const IMAGE_ACCEPT: &str = "image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8";
/// A stylesheet's `Accept` (Chrome 148).
pub const STYLE_ACCEPT: &str = "text/css,*/*;q=0.1";

/// `Sec-Fetch-Dest` for a destination.
pub fn dest(destination: RequestDestination) -> &'static str {
    match destination {
        RequestDestination::Document => "document",
        RequestDestination::Iframe => "iframe",
        RequestDestination::Style => "style",
        RequestDestination::Script => "script",
        RequestDestination::Image => "image",
        RequestDestination::Font => "font",
        RequestDestination::Video => "video",
        RequestDestination::Audio => "audio",
        RequestDestination::Fetch | RequestDestination::Xhr | RequestDestination::Other => "empty",
    }
}

/// `Sec-Fetch-Mode`: the request's own mode when it has one (fetch(), XHR,
/// module scripts), else the destination's.
pub fn mode(request: &Request) -> &'static str {
    match (request.destination, request.mode) {
        (RequestDestination::Document | RequestDestination::Iframe, _) => "navigate",
        (_, Some(RequestMode::Cors)) => "cors",
        (_, Some(RequestMode::NoCors)) => "no-cors",
        (_, Some(RequestMode::SameOrigin)) => "same-origin",
        (RequestDestination::Font | RequestDestination::Fetch | RequestDestination::Xhr, None) => {
            "cors"
        }
        (_, None) => "no-cors",
    }
}

/// The `Origin` a request sends here (CORS-ORIGIN-HEADER): the page's origin on a CORS-mode request an
/// element made (module script, font, `<script crossorigin>`), same-origin included, and on a cross-origin
/// fetch() or XHR; never on a same-origin fetch() or XHR GET, a no-cors request or a navigation (Chrome
/// 148, chrome-148.json `origin`). An opaque page origin is `null`. A caller's own `Origin` (fetch, XHR, a
/// form POST) is kept by [`apply`].
pub fn origin(request: &Request) -> Option<String> {
    let page = request.referrer.as_ref()?;
    if mode(request) != "cors" {
        return None;
    }
    let api = matches!(request.destination, RequestDestination::Fetch | RequestDestination::Xhr);
    if api && page.origin() == request.url.origin() {
        return None;
    }
    Some(page.origin().ascii_serialization())
}

/// `Sec-Fetch-Site`: `none` for a navigation with no document behind it,
/// else the target's relation to that document. A subresource with no
/// document is `cross-site`, the least trusted value.
pub fn site(request: &Request) -> &'static str {
    match &request.referrer {
        Some(initiator) => fetch_site::relation(initiator, &request.url),
        None if request.destination == RequestDestination::Document => fetch_site::NONE,
        None => fetch_site::CROSS_SITE,
    }
}

/// The `Sec-Fetch-Site` a header map carries, as one of the four values (None if absent or not one).
pub fn site_of(headers: &HeaderMap) -> Option<&'static str> {
    match headers.get("sec-fetch-site")?.to_str().ok()? {
        "same-origin" => Some(fetch_site::SAME_ORIGIN),
        "same-site" => Some(fetch_site::SAME_SITE),
        "cross-site" => Some(fetch_site::CROSS_SITE),
        "none" => Some(fetch_site::NONE),
        _ => None,
    }
}

/// A media fetch's `Accept-Encoding` (Chrome 148, `chrome-148-media.json`): the resource as it is,
/// so a byte range is a range of the resource.
pub const MEDIA_ACCEPT_ENCODING: &str = "identity;q=1, *;q=0";

/// The `Accept` the destination defaults to (`None`: the transport's
/// navigation default).
pub fn accept(destination: RequestDestination) -> Option<&'static str> {
    match destination {
        RequestDestination::Document | RequestDestination::Iframe => None,
        RequestDestination::Style => Some(STYLE_ACCEPT),
        RequestDestination::Image => Some(IMAGE_ACCEPT),
        _ => Some("*/*"),
    }
}

/// Add the request's metadata to `headers`, keeping any the caller set. The
/// transport sees `sec-fetch-dest` and adds no navigation defaults of its own.
pub fn apply(request: &Request, headers: &mut HeaderMap) {
    let navigation = matches!(
        request.destination,
        RequestDestination::Document | RequestDestination::Iframe
    );
    // A top-level navigation is user-activated when no document started it (the user typed it) or when the
    // one that did had a user gesture (NAV-INITIATOR-METADATA; chrome-148.json `/r/*-nav.html`).
    let user = request.destination == RequestDestination::Document
        && (request.referrer.is_none() || request.user_activation);
    let mut set = |name: &'static str, value: &'static str| {
        let name = HeaderName::from_static(name);
        if !headers.contains_key(&name) {
            headers.insert(name, HeaderValue::from_static(value));
        }
    };
    if let Some(value) = accept(request.destination) {
        set("accept", value);
    }
    if matches!(
        request.destination,
        RequestDestination::Video | RequestDestination::Audio
    ) {
        set("accept-encoding", MEDIA_ACCEPT_ENCODING);
    }
    if navigation {
        set("upgrade-insecure-requests", "1");
    }
    set("sec-fetch-dest", dest(request.destination));
    set("sec-fetch-mode", mode(request));
    set("sec-fetch-site", site(request));
    if user {
        set("sec-fetch-user", "?1");
    }
    // After `set`'s last use: it borrows `headers`.
    if let Some(value) = origin(request) {
        if !headers.contains_key("origin") {
            if let Ok(value) = HeaderValue::from_str(&value) {
                headers.insert(HeaderName::from_static("origin"), value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use url::Url;

    fn req(url: &str, from: Option<&str>, destination: RequestDestination) -> Request {
        let mut r = Request::get(Url::parse(url).unwrap()).destination(destination);
        r.referrer = from.map(|f| Url::parse(f).unwrap());
        r
    }

    /// A video's and an audio's fetch, as Chrome 148 sends them (`chrome-148-media.json`).
    #[test]
    fn media_fetches_read_video_and_audio_with_an_identity_encoding() {
        for (destination, name) in [
            (RequestDestination::Video, "video"),
            (RequestDestination::Audio, "audio"),
        ] {
            let r = req("https://a.example/v.mp4", Some("https://a.example/"), destination);
            let mut h = HeaderMap::new();
            apply(&r, &mut h);
            assert_eq!(h.get("sec-fetch-dest").unwrap(), name);
            assert_eq!(h.get("sec-fetch-mode").unwrap(), "no-cors");
            assert_eq!(h.get("sec-fetch-site").unwrap(), "same-origin");
            assert_eq!(h.get("accept").unwrap(), "*/*");
            assert_eq!(h.get("accept-encoding").unwrap(), MEDIA_ACCEPT_ENCODING);
            assert!(h.get("sec-fetch-user").is_none());
        }
    }

    fn sent(r: &Request) -> Vec<(String, String)> {
        let mut h = HeaderMap::new();
        apply(r, &mut h);
        let mut out: Vec<_> = h
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap().to_string()))
            .collect();
        out.sort();
        out
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        let mut out: Vec<_> = list
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        out.sort();
        out
    }

    const PAGE: &str = "https://www.example.com/";

    #[test]
    fn cross_site_subresources_match_chrome_148() {
        // chrome-148.json: x-classic.js, x-style.css, x-img.png, x-fetch (cross-site, from the probe page).
        assert_eq!(
            sent(&req(
                "https://cdn.other.test/a.js",
                Some(PAGE),
                RequestDestination::Script
            )),
            pairs(&[
                ("accept", "*/*"),
                ("sec-fetch-dest", "script"),
                ("sec-fetch-mode", "no-cors"),
                ("sec-fetch-site", "cross-site")
            ])
        );
        assert_eq!(
            sent(&req(
                "https://cdn.other.test/a.css",
                Some(PAGE),
                RequestDestination::Style
            )),
            pairs(&[
                ("accept", STYLE_ACCEPT),
                ("sec-fetch-dest", "style"),
                ("sec-fetch-mode", "no-cors"),
                ("sec-fetch-site", "cross-site")
            ])
        );
        assert_eq!(
            sent(&req(
                "https://cdn.other.test/a.png",
                Some(PAGE),
                RequestDestination::Image
            )),
            pairs(&[
                ("accept", IMAGE_ACCEPT),
                ("sec-fetch-dest", "image"),
                ("sec-fetch-mode", "no-cors"),
                ("sec-fetch-site", "cross-site")
            ])
        );
        assert_eq!(
            sent(&req(
                "https://api.other.test/x",
                Some(PAGE),
                RequestDestination::Fetch
            )),
            // A cross-origin fetch() sends the page's Origin (chrome-148.json `x:/r/x-fetch`).
            pairs(&[
                ("accept", "*/*"),
                ("origin", "https://www.example.com"),
                ("sec-fetch-dest", "empty"),
                ("sec-fetch-mode", "cors"),
                ("sec-fetch-site", "cross-site")
            ])
        );
    }

    #[test]
    fn same_site_and_modes() {
        let mut r = req(
            "https://static.example.com/m.js",
            Some(PAGE),
            RequestDestination::Script,
        );
        r.mode = Some(RequestMode::Cors);
        assert_eq!(mode(&r), "cors");
        assert_eq!(site(&r), "same-site");
        let mut f = req(
            "https://www.example.com/api",
            Some(PAGE),
            RequestDestination::Fetch,
        );
        f.mode = Some(RequestMode::SameOrigin);
        assert_eq!((mode(&f), site(&f)), ("same-origin", "same-origin"));
        assert_eq!(
            mode(&req(
                "https://www.example.com/f.woff2",
                Some(PAGE),
                RequestDestination::Font
            )),
            "cors"
        );
        assert_eq!(
            mode(&req(
                "https://www.example.com/v.mp4",
                Some(PAGE),
                RequestDestination::Other
            )),
            "no-cors"
        );
    }

    #[test]
    fn navigations() {
        // A navigation the user started (no document behind it).
        assert_eq!(
            sent(&req(
                "https://www.example.com/",
                None,
                RequestDestination::Document
            )),
            pairs(&[
                ("upgrade-insecure-requests", "1"),
                ("sec-fetch-dest", "document"),
                ("sec-fetch-mode", "navigate"),
                ("sec-fetch-site", "none"),
                ("sec-fetch-user", "?1")
            ])
        );
        // An iframe: navigate, no user activation, Upgrade-Insecure-Requests; Accept is the transport's.
        assert_eq!(
            sent(&req(
                "https://www.example.com/frame",
                Some(PAGE),
                RequestDestination::Iframe
            )),
            pairs(&[
                ("upgrade-insecure-requests", "1"),
                ("sec-fetch-dest", "iframe"),
                ("sec-fetch-mode", "navigate"),
                ("sec-fetch-site", "same-origin")
            ])
        );
    }

    /// NAV-INITIATOR-METADATA: a navigation a document started reads its relation to that document, and
    /// `Sec-Fetch-User` only with a user gesture (chrome-148.json: `/r/script-nav.html` same-origin and no
    /// User; `/r/link-nav.html`, `/r/click-nav.html`, `/r/form-nav.html` same-origin and `?1`).
    #[test]
    fn a_navigation_a_document_started_reads_its_relation_and_no_user_without_a_gesture() {
        assert_eq!(
            sent(&req("https://www.example.com/next", Some(PAGE), RequestDestination::Document)),
            pairs(&[
                ("upgrade-insecure-requests", "1"),
                ("sec-fetch-dest", "document"),
                ("sec-fetch-mode", "navigate"),
                ("sec-fetch-site", "same-origin")
            ])
        );
        assert_eq!(
            sent(&req("https://other.test/next", Some(PAGE), RequestDestination::Document))
                .iter()
                .find(|(k, _)| k == "sec-fetch-site")
                .map(|(_, v)| v.as_str()),
            Some("cross-site")
        );
    }

    #[test]
    fn a_navigation_a_document_started_with_a_user_gesture_reads_user() {
        let mut r = req("https://www.example.com/next", Some(PAGE), RequestDestination::Document);
        r.user_activation = true;
        assert!(sent(&r).contains(&("sec-fetch-user".to_string(), "?1".to_string())));
        // An iframe never does.
        let mut f = req("https://www.example.com/f", Some(PAGE), RequestDestination::Iframe);
        f.user_activation = true;
        assert!(!sent(&f).iter().any(|(k, _)| k == "sec-fetch-user"));
    }

    fn origin_of(r: &Request) -> Option<String> {
        sent(r).into_iter().find(|(k, _)| k == "origin").map(|(_, v)| v)
    }

    /// CORS-ORIGIN-HEADER (chrome-148.json `origin`): an element's CORS request (module script, font,
    /// `<script crossorigin>`) sends the page's origin, same-origin included; a same-origin fetch() or XHR
    /// GET does not, a cross-origin one does; no-cors requests and navigations never do.
    #[test]
    fn cors_requests_send_origin_as_chrome_148_does() {
        let page = "https://www.example.com/page";
        let mut module = req("https://www.example.com/m.js", Some(page), RequestDestination::Script);
        module.mode = Some(RequestMode::Cors);
        assert_eq!(origin_of(&module).as_deref(), Some("https://www.example.com"), "module script");
        let font = req("https://www.example.com/f.woff2", Some(page), RequestDestination::Font);
        assert_eq!(origin_of(&font).as_deref(), Some("https://www.example.com"), "font");
        let cross_font = req("https://cdn.other.test/f.woff2", Some(page), RequestDestination::Font);
        assert_eq!(origin_of(&cross_font).as_deref(), Some("https://www.example.com"), "cross-origin font");

        let fetch = req("https://www.example.com/api", Some(page), RequestDestination::Fetch);
        assert_eq!(origin_of(&fetch), None, "same-origin fetch() GET");
        let xhr = req("https://www.example.com/api", Some(page), RequestDestination::Xhr);
        assert_eq!(origin_of(&xhr), None, "same-origin XHR GET");
        let cross_fetch = req("https://api.other.test/x", Some(page), RequestDestination::Fetch);
        assert_eq!(origin_of(&cross_fetch).as_deref(), Some("https://www.example.com"), "cross-origin fetch()");

        let classic = req("https://www.example.com/c.js", Some(page), RequestDestination::Script);
        assert_eq!(origin_of(&classic), None, "no-cors classic script");
        let nav = req("https://www.example.com/next", Some(page), RequestDestination::Document);
        assert_eq!(origin_of(&nav), None, "navigation");
        let orphan = req("https://www.example.com/f.woff2", None, RequestDestination::Font);
        assert_eq!(origin_of(&orphan), None, "no document: no origin to send");
    }

    #[test]
    fn an_origin_the_caller_set_stays() {
        let mut r = req("https://api.other.test/x", Some("https://www.example.com/"), RequestDestination::Fetch);
        r.headers.insert("origin", HeaderValue::from_static("https://set.by.caller"));
        let mut h = r.headers.clone();
        apply(&r, &mut h);
        assert_eq!(h.get("origin").unwrap(), "https://set.by.caller");
    }

    #[test]
    fn a_header_the_caller_set_stays() {
        let r = req(
            "https://www.example.com/api",
            Some(PAGE),
            RequestDestination::Xhr,
        )
        .header(
            http::header::ACCEPT,
            HeaderValue::from_static("application/json"),
        );
        let mut h = r.headers.clone();
        apply(&r, &mut h);
        assert_eq!(h.get("accept").unwrap(), "application/json");
        assert_eq!(h.get("sec-fetch-dest").unwrap(), "empty");
    }
}
