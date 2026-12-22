//! SCRIPT-CROSSORIGIN-MODE: a classic `<script crossorigin>` is a CORS request.
//!
//! Before, it went out as the destination's default, `no-cors`, and its errors were always muted when it
//! came from another origin. Chrome for Testing 148.0.7778.216
//! (docs/diagnostics/2026-12-16/request-dest-headers/chrome-148.json `/r/cors.js`, and
//! `chrome-148-crossorigin.json` from `crossorigin_probe.mjs`): the request reads `Sec-Fetch-Mode: cors`;
//! a cross-origin response the CORS check refuses is a network error (the script does not run, the element
//! fires `error`); one it allows runs with its errors reported in full. `anonymous`, an empty value and any
//! value but `use-credentials` send cookies to the same origin only; `use-credentials` sends them always.
//! The check is the policy's ([`rustkit_net::CorsChecker`]). The request carries the document's `Origin`
//! (chrome-148.json `/r/cors.js`, `chrome-148-crossorigin.json`): servers that answer CORS only when a
//! request has one would otherwise refuse it.

use rustkit_net::{CorsChecker, CorsResult, CredentialsMode, Request, Response};
use url::Url;

/// The credentials mode of a script whose `crossorigin` attribute is `attr` (None: no attribute, no CORS).
pub(crate) fn credentials(attr: Option<&str>) -> Option<CredentialsMode> {
    let attr = attr?;
    Some(if attr.trim().eq_ignore_ascii_case("use-credentials") {
        CredentialsMode::Include
    } else {
        CredentialsMode::SameOrigin
    })
}

/// `request` as a CORS request with `credentials`, carrying its document's `Origin` (the request's
/// `referrer` is the document; its referrer policy applies only to the `Referer` header). An `Origin`
/// already set stays.
pub(crate) fn cors_request(mut request: Request, credentials: CredentialsMode) -> Request {
    request.mode = Some(rustkit_net::policy::RequestMode::Cors);
    request.credentials = credentials;
    if !request.headers.contains_key(http::header::ORIGIN) {
        let origin = request.referrer.as_ref().map(|d| d.origin().ascii_serialization());
        if let Some(value) = origin.and_then(|o| http::HeaderValue::from_str(&o).ok()) {
            request.headers.insert(http::header::ORIGIN, value);
        }
    }
    request
}

/// The CORS check on a crossorigin script's response, for the document at `document`: `Ok` when it may run.
///
/// Every response of the chain is checked once the request has left the document's origin, each redirect
/// included (Fetch §4.4, #1967 R2), against the request's `Origin` as that hop sent it: the document's
/// origin, or `null` after a hop that crossed origins away from another
/// ([`rustkit_http::origin_after_redirect`]). A response that stayed in the document's origin all the way
/// needs no check.
pub(crate) fn check(document: Option<&Url>, response: &Response, credentials: CredentialsMode) -> Result<(), String> {
    let Some(document) = document else {
        return Err("no document origin".into());
    };
    let page = document.origin();
    let mut origin = page.ascii_serialization();
    let mut cors = false;
    let hops = response
        .redirect_chain
        .iter()
        .map(|(url, _)| url)
        .zip(response.redirect_headers.iter().map(Some).chain(std::iter::repeat(None)))
        .chain(std::iter::once((&response.url, Some(&response.headers))))
        .collect::<Vec<_>>();
    for (i, (url, headers)) in hops.iter().enumerate() {
        cors |= url.origin() != page;
        if cors {
            // A redirect whose headers were not kept (a cache entry, say) cannot pass.
            let Some(headers) = headers else {
                return Err(format!("no headers for the redirect at {url}"));
            };
            let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
            match CorsChecker::new().check_response(
                &origin,
                header("access-control-allow-origin"),
                header("access-control-allow-credentials"),
                credentials == CredentialsMode::Include,
            ) {
                CorsResult::Allowed => {}
                CorsResult::Denied(why) => return Err(why),
                other => return Err(format!("{other:?}")),
            }
        }
        if let Some((next, _)) = hops.get(i + 1) {
            origin = rustkit_http::origin_after_redirect(&origin, url, next);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{cors_request, credentials};
    use rustkit_net::{CredentialsMode, Request};
    use url::Url;

    #[test]
    fn a_cors_request_carries_its_documents_origin_and_keeps_one_already_set() {
        let mut request = Request::get(Url::parse("https://b.test/s.js").unwrap());
        request.referrer = Some(Url::parse("https://a.test/page?q=1").unwrap());
        let sent = cors_request(request.clone(), CredentialsMode::SameOrigin);
        assert_eq!(sent.headers.get("origin").unwrap(), "https://a.test");
        let set = cors_request(
            request.header(http::header::ORIGIN, http::HeaderValue::from_static("https://c.test")),
            CredentialsMode::SameOrigin,
        );
        assert_eq!(set.headers.get("origin").unwrap(), "https://c.test");
    }

    #[test]
    fn the_attribute_picks_the_credentials_mode() {
        assert_eq!(credentials(None), None);
        assert_eq!(credentials(Some("")), Some(CredentialsMode::SameOrigin));
        assert_eq!(credentials(Some("anonymous")), Some(CredentialsMode::SameOrigin));
        assert_eq!(credentials(Some("bogus")), Some(CredentialsMode::SameOrigin));
        assert_eq!(credentials(Some(" Use-Credentials ")), Some(CredentialsMode::Include));
    }
}
