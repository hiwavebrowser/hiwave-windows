//! # RustKit Net
//!
//! HTTP networking, request interception, and download management for the RustKit browser engine.
//!
//! ## Design Goals
//!
//! 1. **Async HTTP**: Non-blocking network requests
//! 2. **Request interception**: Filter/modify/block requests
//! 3. **Download management**: Progress, pause, resume, cancel
//! 4. **fetch() API**: JavaScript-compatible fetch interface

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use mime::Mime;
use rustkit_http::Client as HttpClient;
use thiserror::Error;
use tokio::sync::{mpsc, RwLock};
use tracing::{debug, info, trace, warn};
use url::Url;

pub mod cache;
pub mod download;
pub mod encoding;
pub mod har;
pub mod intercept;
pub mod policy;
pub mod security;

pub use rustkit_http::CookieJar;
pub use cache::{cache_eligibility, CacheConfig, CacheKey, CacheStats, CachedResponse, Ineligible, MemoryCache, parse_cache_control};
pub use download::{Download, DownloadEvent, DownloadId, DownloadManager, DownloadState};
pub use intercept::{BlockReason, InterceptAction, InterceptHandler, RequestInterceptor};
pub use security::{
    check_mixed_content, ContentSecurityPolicy, CookieAttributes, CorsChecker, CorsResult,
    CspDirective, CspSource, HashAlgorithm, MixedContentResult, MixedContentType, Origin,
    ReferrerPolicy, SameSite, SandboxFlags, SecurityContext, SecurityError,
};

/// `url` for an info or warn line (CH3.A6/A6b): scheme, host and path — no
/// userinfo, query or fragment (signed CDN URLs carry tokens there); a
/// `data:` URL only up to its payload. The whole URL belongs on debug.
pub fn url_for_log(url: &Url) -> String {
    if url.scheme() == "data" {
        let path = url.path();
        return format!("data:{}", &path[..path.find(',').unwrap_or(path.len())]);
    }
    let mut shown = url.clone();
    let _ = shown.set_username("");
    let _ = shown.set_password(None);
    shown.set_query(None);
    shown.set_fragment(None);
    shown.to_string()
}

/// `url` as a SHIELD log line may carry it: scheme and host (and a non-default port) only. No path,
/// query or fragment (signed URLs, ids, tokens) and no userinfo; a `data:` URL is just `data:`. For a
/// line about a request the shield blocks, where the tracker's host is the shape worth keeping and
/// the rest of the URL is not (the standing rule: logs carry shapes, never bodies).
pub fn origin_for_log(url: &Url) -> String {
    match url.host_str() {
        Some(host) => match url.port() {
            Some(port) => format!("{}://{host}:{port}", url.scheme()),
            None => format!("{}://{host}", url.scheme()),
        },
        None => format!("{}:", url.scheme()),
    }
}

/// [`url_for_log`] for text that may not parse as a URL (a relative
/// reference, an `@font-face` `src` list): each `?…`/`#…` run is cut up
/// to the next `)`, quote, comma or white space.
pub fn str_url_for_log(text: &str) -> String {
    if let Ok(url) = Url::parse(text) {
        return url_for_log(&url);
    }
    let mut out = String::with_capacity(text.len());
    let mut cutting = false;
    for c in text.chars() {
        if c == '?' || c == '#' {
            cutting = true;
        } else if cutting && (c == ')' || c == '"' || c == '\'' || c == ',' || c.is_whitespace()) {
            cutting = false;
        }
        if !cutting {
            out.push(c);
        }
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod url_for_log_tests {
    use super::{str_url_for_log, url_for_log};
    use url::Url;

    #[test]
    fn a_url_on_an_info_line_is_scheme_host_and_path() {
        let s = "a6-secret";
        let u = |t: &str| Url::parse(t).unwrap();
        assert_eq!(url_for_log(&u(&format!("https://u:{s}@a.test:8080/p/q?t={s}#{s}"))), "https://a.test:8080/p/q");
        assert_eq!(url_for_log(&u(&format!("data:text/html,<p>{s}</p>"))), "data:text/html");
        assert_eq!(url_for_log(&u("about:blank")), "about:blank");
    }

    #[test]
    fn text_that_is_not_a_url_loses_each_query_and_fragment_run() {
        let s = "a6b-secret";
        assert_eq!(str_url_for_log(&format!("https://u:{s}@a.test/p?t={s}#{s}")), "https://a.test/p");
        assert_eq!(str_url_for_log(&format!("not a url?{s}")), "not a url");
        assert_eq!(str_url_for_log(&format!("rel/p#{s}")), "rel/p");
        assert_eq!(
            str_url_for_log(&format!("url(/f.woff2?t={s}) format(\"woff2\"), url('/g.woff#{s}')")),
            "url(/f.woff2) format(\"woff2\"), url('/g.woff')"
        );
    }
}

/// Errors that can occur in networking.
#[derive(Error, Debug)]
pub enum NetError {
    #[error("Request failed: {0}")]
    RequestFailed(String),

    #[error("Invalid URL: {0}")]
    InvalidUrl(String),

    #[error("Timeout after {0:?}")]
    Timeout(Duration),

    #[error("Request cancelled")]
    Cancelled,

    /// Refused by the interceptor (the shield), with its list and rule
    /// when the handler gave them.
    #[error("Request blocked")]
    Blocked(Option<BlockReason>),

    #[error("IO error: {0}")]
    IoError(#[from] std::io::Error),

    #[error("HTTP error: {0}")]
    HttpError(#[from] rustkit_http::HttpError),
}

/// Unique identifier for a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RequestId(u64);

impl RequestId {
    pub fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        Self(COUNTER.fetch_add(1, Ordering::Relaxed))
    }

    pub fn raw(&self) -> u64 {
        self.0
    }
}

impl Default for RequestId {
    fn default() -> Self {
        Self::new()
    }
}

/// HTTP request.
/// What the fetched bytes are FOR — the fetch-spec "destination", carried on
/// the request so the shield can classify it (adblock filter lists key rules
/// on resource type: a script blocked on example.com may be fine as a
/// document). Privacy pin 2026-09-29: interception happens BEFORE bytes and
/// the census reports per destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RequestDestination {
    /// Top-level navigation HTML.
    Document,
    /// External stylesheet.
    Style,
    /// External script.
    Script,
    /// Raster or SVG image.
    Image,
    /// Web font.
    Font,
    /// Anything else (unknown).
    Other,
    /// A script's `fetch()` call (governed by [`policy::FetchPolicy`]).
    Fetch,
    /// A script's `XMLHttpRequest` (governed by [`policy::FetchPolicy`]).
    Xhr,
}

#[derive(Debug, Clone)]
pub struct Request {
    pub id: RequestId,
    pub url: Url,
    pub method: Method,
    pub headers: HeaderMap,
    pub body: Option<Bytes>,
    pub timeout: Option<Duration>,
    pub credentials: CredentialsMode,
    /// Fetch destination for shield classification; `Other` when the caller
    /// has not said. Conservative default: unknown types still hit the
    /// shield, just without type-specific rules.
    pub destination: RequestDestination,
    /// The URL of the document that made the request. The `Referer` header
    /// is derived from it through `referrer_policy`; this URL itself is
    /// never sent as-is.
    pub referrer: Option<Url>,
    pub referrer_policy: ReferrerPolicy,
    /// Whether this request has already been rewritten to a replay proxy.
    pub is_replay_proxied: bool,
}

impl Request {
    /// Create a GET request.
    pub fn get(url: Url) -> Self {
        Self {
            id: RequestId::new(),
            url,
            method: Method::GET,
            headers: HeaderMap::new(),
            body: None,
            timeout: Some(Duration::from_secs(30)),
            credentials: CredentialsMode::SameOrigin,
            referrer: None,
            referrer_policy: ReferrerPolicy::default(),
            destination: RequestDestination::Other,
            is_replay_proxied: false,
        }
    }

    /// Create a POST request.
    pub fn post(url: Url, body: Bytes) -> Self {
        Self {
            id: RequestId::new(),
            url,
            method: Method::POST,
            headers: HeaderMap::new(),
            body: Some(body),
            timeout: Some(Duration::from_secs(30)),
            credentials: CredentialsMode::SameOrigin,
            referrer: None,
            referrer_policy: ReferrerPolicy::default(),
            destination: RequestDestination::Other,
            is_replay_proxied: false,
        }
    }

    /// Add a header.
    pub fn header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.headers.insert(name, value);
        self
    }

    /// Set timeout.
    pub fn timeout(mut self, duration: Duration) -> Self {
        self.timeout = Some(duration);
        self
    }

    /// Set referrer.
    pub fn referrer(mut self, referrer: Url) -> Self {
        self.referrer = Some(referrer);
        self
    }

    /// Set the referrer policy (default strict-origin-when-cross-origin).
    /// Tag what the fetched bytes are for (shield classification).
    pub fn destination(mut self, destination: RequestDestination) -> Self {
        self.destination = destination;
        self
    }

    pub fn referrer_policy(mut self, policy: ReferrerPolicy) -> Self {
        self.referrer_policy = policy;
        self
    }
}

/// Whether `request` sends and keeps cookies: a navigation always; any
/// other request as its credentials mode says, `SameOrigin` judged against
/// the document that made it (one with no document is its own origin).
fn sends_cookies(request: &Request) -> bool {
    match request.credentials {
        CredentialsMode::Omit => false,
        CredentialsMode::Include => true,
        CredentialsMode::SameOrigin => {
            request.destination == RequestDestination::Document
                || request
                    .referrer
                    .as_ref()
                    .is_none_or(|page| page.origin() == request.url.origin())
        }
    }
}

/// Credentials mode for requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CredentialsMode {
    /// Never send cookies.
    Omit,
    /// Send cookies only for same-origin requests.
    #[default]
    SameOrigin,
    /// Always send cookies.
    Include,
}

/// Redirect handling mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RedirectMode {
    /// Follow redirects automatically (default).
    #[default]
    Follow,
    /// Don't follow redirects, return redirect response.
    Manual,
    /// Error on redirect.
    Error,
}

/// HTTP redirect status codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectType {
    /// 301 Moved Permanently - permanent redirect, may change method to GET.
    MovedPermanently,
    /// 302 Found - temporary redirect, may change method to GET.
    Found,
    /// 303 See Other - redirect to GET.
    SeeOther,
    /// 307 Temporary Redirect - preserve method.
    TemporaryRedirect,
    /// 308 Permanent Redirect - preserve method.
    PermanentRedirect,
}

impl RedirectType {
    /// Parse from HTTP status code.
    pub fn from_status(status: StatusCode) -> Option<Self> {
        match status.as_u16() {
            301 => Some(RedirectType::MovedPermanently),
            302 => Some(RedirectType::Found),
            303 => Some(RedirectType::SeeOther),
            307 => Some(RedirectType::TemporaryRedirect),
            308 => Some(RedirectType::PermanentRedirect),
            _ => None,
        }
    }

    /// Check if this redirect preserves the HTTP method.
    pub fn preserves_method(self) -> bool {
        matches!(
            self,
            RedirectType::TemporaryRedirect | RedirectType::PermanentRedirect
        )
    }

    /// Check if this is a permanent redirect.
    pub fn is_permanent(self) -> bool {
        matches!(
            self,
            RedirectType::MovedPermanently | RedirectType::PermanentRedirect
        )
    }

    /// Get the HTTP status code.
    pub fn status_code(self) -> u16 {
        match self {
            RedirectType::MovedPermanently => 301,
            RedirectType::Found => 302,
            RedirectType::SeeOther => 303,
            RedirectType::TemporaryRedirect => 307,
            RedirectType::PermanentRedirect => 308,
        }
    }
}

/// Information about a redirect.
#[derive(Debug, Clone)]
pub struct RedirectInfo {
    /// The original request URL.
    pub from_url: Url,
    /// The redirect target URL.
    pub to_url: Url,
    /// The redirect type.
    pub redirect_type: RedirectType,
    /// Whether the method was changed (e.g., POST -> GET).
    pub method_changed: bool,
}

/// Redirect chain for tracking multiple redirects.
#[derive(Debug, Clone, Default)]
pub struct RedirectChain {
    /// List of redirects in order.
    pub redirects: Vec<RedirectInfo>,
    /// Maximum allowed redirects.
    pub max_redirects: usize,
}

impl RedirectChain {
    /// Create a new redirect chain with default max (20).
    pub fn new() -> Self {
        Self {
            redirects: Vec::new(),
            max_redirects: 20,
        }
    }

    /// Create with custom max redirects.
    pub fn with_max(max: usize) -> Self {
        Self {
            redirects: Vec::new(),
            max_redirects: max,
        }
    }

    /// Add a redirect to the chain.
    pub fn add(&mut self, info: RedirectInfo) -> Result<(), NetError> {
        if self.redirects.len() >= self.max_redirects {
            return Err(NetError::RequestFailed(format!(
                "Too many redirects (max {})",
                self.max_redirects
            )));
        }

        // Check for redirect loop
        if self.redirects.iter().any(|r| r.to_url == info.to_url) {
            return Err(NetError::RequestFailed("Redirect loop detected".into()));
        }

        self.redirects.push(info);
        Ok(())
    }

    /// Get the number of redirects.
    pub fn count(&self) -> usize {
        self.redirects.len()
    }

    /// Check if there were any redirects.
    pub fn was_redirected(&self) -> bool {
        !self.redirects.is_empty()
    }

    /// Get the original URL (before any redirects).
    pub fn original_url(&self) -> Option<&Url> {
        self.redirects.first().map(|r| &r.from_url)
    }

    /// Get the final URL (after all redirects).
    pub fn final_url(&self) -> Option<&Url> {
        self.redirects.last().map(|r| &r.to_url)
    }
}

/// HTTP response.
#[derive(Debug)]
pub struct Response {
    pub request_id: RequestId,
    pub url: Url,
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub content_type: Option<Mime>,
    pub content_length: Option<u64>,
    /// Answered from the loader's memory cache, without a request.
    pub from_cache: bool,
    /// Body bytes as transferred, before `Content-Encoding` was undone;
    /// `None` when nothing was transferred (cache, `data:`).
    pub encoded_body_size: Option<u64>,
    /// Redirects followed to get here: each URL that redirected, and its
    /// status.
    pub redirect_chain: Vec<(Url, StatusCode)>,
    body: ResponseBody,
}

/// Response body variants.
#[derive(Debug)]
#[allow(dead_code)]
enum ResponseBody {
    /// Full body already loaded.
    Full(Bytes),
    /// Streaming body.
    Stream(mpsc::Receiver<Result<Bytes, NetError>>),
    /// Empty.
    Empty,
}

impl Response {
    /// The body when it is already loaded (QB-ARCHIVE-INPUT: the HAR recording reads it without
    /// taking it).
    pub(crate) fn full_body(&self) -> Option<&Bytes> {
        match &self.body {
            ResponseBody::Full(b) => Some(b),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(
        url: Url,
        status: StatusCode,
        headers: HeaderMap,
        content_type: Option<Mime>,
        body: Bytes,
        redirect_chain: Vec<(Url, StatusCode)>,
    ) -> Self {
        Response {
            request_id: RequestId::new(),
            url,
            status,
            headers,
            content_type,
            content_length: Some(body.len() as u64),
            from_cache: false,
            encoded_body_size: None,
            redirect_chain,
            body: ResponseBody::Full(body),
        }
    }

    /// Check if request was successful (2xx).
    pub fn ok(&self) -> bool {
        self.status.is_success()
    }

    /// Get the body as bytes.
    pub async fn bytes(self) -> Result<Bytes, NetError> {
        match self.body {
            ResponseBody::Full(b) => Ok(b),
            ResponseBody::Stream(mut rx) => {
                let mut chunks = Vec::new();
                while let Some(chunk) = rx.recv().await {
                    chunks.push(chunk?);
                }
                Ok(chunks.into_iter().flatten().collect())
            }
            ResponseBody::Empty => Ok(Bytes::new()),
        }
    }

    /// Get the body as text.
    pub async fn text(self) -> Result<String, NetError> {
        let bytes = self.bytes().await?;
        String::from_utf8(bytes.to_vec()).map_err(|e| NetError::RequestFailed(e.to_string()))
    }

    /// The body of an HTML document as text, decoded by the HTML encoding
    /// sniffing algorithm ([`encoding::decode_html`]): BOM, the Content-Type
    /// charset, a `<meta>` in the first 1024 bytes, then a default. Never
    /// fails on bytes that are not UTF-8; malformed sequences become U+FFFD,
    /// as in every browser. Returns the text and the encoding's name.
    pub async fn html_text(self) -> Result<(String, &'static str), NetError> {
        let content_type = self
            .headers
            .get(http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let bytes = self.bytes().await?;
        let (text, enc) = encoding::decode_html(&bytes, content_type.as_deref());
        Ok((text, enc.name()))
    }

    /// Get the body as JSON.
    pub async fn json<T: serde::de::DeserializeOwned>(self) -> Result<T, NetError> {
        let bytes = self.bytes().await?;
        serde_json::from_slice(&bytes).map_err(|e| NetError::RequestFailed(e.to_string()))
    }

    /// Get a suggested filename from Content-Disposition or URL.
    pub fn suggested_filename(&self) -> Option<String> {
        // Try Content-Disposition header
        if let Some(cd) = self.headers.get("content-disposition") {
            if let Ok(cd_str) = cd.to_str() {
                if let Some(start) = cd_str.find("filename=") {
                    let start = start + 9;
                    let filename = &cd_str[start..];
                    let filename = filename.trim_matches('"').trim_matches('\'');
                    if let Some(end) = filename.find(';') {
                        return Some(filename[..end].to_string());
                    }
                    return Some(filename.to_string());
                }
            }
        }

        // Fall back to URL path
        self.url
            .path_segments()
            .and_then(|mut segments| segments.next_back())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
    }
}

/// Resource loader configuration.
#[derive(Debug, Clone)]
pub struct LoaderConfig {
    /// User agent string.
    pub user_agent: String,
    /// Accept-Language header.
    pub accept_language: String,
    /// Default timeout.
    pub default_timeout: Duration,
    /// Maximum redirects.
    pub max_redirects: usize,
    /// Enable cookies.
    pub cookies_enabled: bool,
    /// Optional replay proxy URL (test-only, for deterministic HAR replay).
    pub replay_proxy: Option<Url>,
    /// A cookie jar shared with other loaders (MULTI-VIEW-TABS: every tab's
    /// engine uses the app's one jar). `None`: the loader keeps a jar of its
    /// own. Ignored with cookies disabled.
    pub cookie_jar: Option<Arc<CookieJar>>,
}

impl Default for LoaderConfig {
    fn default() -> Self {
        Self {
            user_agent: rustkit_http::default_user_agent(),
            accept_language: "en-US,en;q=0.9".to_string(),
            default_timeout: Duration::from_secs(30),
            max_redirects: 10,
            cookies_enabled: true,
            replay_proxy: None,
            cookie_jar: None,
        }
    }
}

/// Resource loader for fetching URLs.
pub struct ResourceLoader {
    client: HttpClient,
    config: LoaderConfig,
    interceptor: Option<Arc<RwLock<RequestInterceptor>>>,
    download_manager: Arc<DownloadManager>,
    cache: Arc<MemoryCache>,
}

impl ResourceLoader {
    /// Create a new resource loader.
    pub fn new(config: LoaderConfig) -> Result<Self, NetError> {
        Self::with_interceptor(config, None)
    }

    /// Create a new resource loader with an optional request interceptor.
    pub fn with_interceptor(
        config: LoaderConfig,
        interceptor: Option<RequestInterceptor>,
    ) -> Result<Self, NetError> {
        let mut client = HttpClient::builder()
            .user_agent(&config.user_agent)
            .timeout(config.default_timeout)
            .redirect(true, config.max_redirects)
            .cookie_store(config.cookies_enabled)
            .build()
            .map_err(|e| NetError::RequestFailed(e.to_string()))?;
        if let (true, Some(jar)) = (config.cookies_enabled, config.cookie_jar.as_ref()) {
            client = client.with_cookies(Some(Arc::clone(jar)));
        }

        if interceptor.is_some() {
            info!("ResourceLoader initialized with request interceptor and cache");
        } else {
            info!("ResourceLoader initialized with cache");
        }

        Ok(Self {
            client,
            config,
            interceptor: interceptor.map(|i| Arc::new(RwLock::new(i))),
            download_manager: Arc::new(DownloadManager::new()),
            cache: Arc::new(MemoryCache::new()),
        })
    }
    
    /// Get a reference to the memory cache.
    pub fn cache(&self) -> &Arc<MemoryCache> {
        &self.cache
    }
    
    /// Get cache statistics.
    pub fn cache_stats(&self) -> CacheStats {
        self.cache.stats()
    }

    /// Set the request interceptor.
    pub fn set_interceptor(&mut self, interceptor: RequestInterceptor) {
        self.interceptor = Some(Arc::new(RwLock::new(interceptor)));
    }

    /// Test seam: resolve names through `resolver` instead of the system.
    #[cfg(test)]
    pub(crate) fn with_resolver(mut self, resolver: Arc<dyn rustkit_http::Resolve>) -> Self {
        self.client = self.client.with_resolver(resolver);
        self
    }

    /// Get the download manager.
    pub fn download_manager(&self) -> Arc<DownloadManager> {
        Arc::clone(&self.download_manager)
    }

    /// Get a reference to the HTTP client.
    pub fn client(&self) -> &HttpClient {
        &self.client
    }

    /// Returns the restricted loopback address policy when a replay proxy is configured.
    pub fn replay_proxy_address_policy(&self) -> Option<rustkit_http::AddressPolicy> {
        self.config.replay_proxy.as_ref().map(|proxy| {
            let port = proxy.port_or_known_default().unwrap_or(80);
            rustkit_http::AddressPolicy::Custom(Arc::new(move |a| {
                a.ip().is_loopback() && a.port() == port
            }))
        })
    }

    /// Fetch a URL.
    pub async fn fetch(&self, request: Request) -> Result<Response, NetError> {
        self.fetch_limited(request, None).await
    }

    /// [`fetch`](Self::fetch), refusing a response body larger than `max_body` bytes
    /// (after decoding) with [`rustkit_http::HttpError::BodyTooLarge`]: for a caller
    /// that must not hold an unbounded body (media, whose server may ignore `Range`).
    pub async fn fetch_capped(&self, request: Request, max_body: usize) -> Result<Response, NetError> {
        self.fetch_limited(request, Some(max_body)).await
    }

    async fn fetch_limited(&self, request: Request, max_body: Option<usize>) -> Result<Response, NetError> {
        // A subresource (anything with a document referrer that is not itself
        // the navigation) may not reach private addresses on behalf of a
        // public page, on any redirect hop. Navigations and referrer-less
        // loads are unchanged.
        let policy = match self.replay_proxy_address_policy() {
            Some(proxy_policy) => proxy_policy,
            None => match (&request.referrer, request.destination) {
                (Some(page), dest) if dest != RequestDestination::Document => {
                    policy::page_address_policy(page, &request.url)
                }
                _ => rustkit_http::AddressPolicy::Any,
            },
        };
        let cookies = sends_cookies(&request);
        if matches!(policy, rustkit_http::AddressPolicy::Any) && cookies && max_body.is_none() {
            return self.fetch_with(request, &self.client, true).await;
        }
        // The shared cache is keyed by URL alone and would answer a private
        // URL without connecting.
        let use_cache = !policy::url_host_is_private(&request.url);
        let mut client = self.client.clone().with_address_policy(policy);
        if !cookies {
            client = client.with_cookies(None);
        }
        if let Some(max) = max_body {
            client = client.with_max_body(max);
        }
        self.fetch_with(request, &client, use_cache).await
    }

    /// The jar every request with credentials sends and keeps cookies
    /// with (`None` with cookies disabled). `document.cookie` reads and
    /// writes it too.
    pub fn cookie_jar(&self) -> Option<Arc<rustkit_http::CookieJar>> {
        self.client.cookie_jar().cloned()
    }

    /// One hop of a governed (script-initiated) request: the same pipeline as
    /// [`fetch`](Self::fetch) (interceptor/shield, `data:`, cache, headers),
    /// over a client that refuses addresses outside `address_policy`, does
    /// not follow redirects (the policy vets and follows each hop itself) and
    /// refuses bodies over `max_body`. `use_cache` is false for requests whose
    /// response depends on the `Origin` header.
    pub(crate) async fn fetch_governed_hop(
        &self,
        request: Request,
        address_policy: rustkit_http::AddressPolicy,
        max_body: usize,
        use_cache: bool,
    ) -> Result<Response, NetError> {
        let policy = self.replay_proxy_address_policy().unwrap_or(address_policy);
        let mut client = self
            .client
            .clone()
            .with_address_policy(policy)
            .with_follow_redirects(false)
            .with_max_body(max_body);
        // The policy says which hops carry cookies (`credentials`).
        if !sends_cookies(&request) {
            client = client.with_cookies(None);
        }
        self.fetch_with(request, &client, use_cache).await
    }

    async fn fetch_with(
        &self,
        request: Request,
        client: &HttpClient,
        use_cache: bool,
    ) -> Result<Response, NetError> {
        let mut trace = FetchTrace::begin(&request);
        let began = std::time::Instant::now();
        let recorded = har::recording().then(|| request.clone());
        let result = self.fetch_with_inner(request, client, use_cache).await;
        trace.finish(&result);
        if let Some(request) = recorded {
            har::record(&request, &result, began);
        }
        result
    }

    async fn fetch_with_inner(
        &self,
        request: Request,
        client: &HttpClient,
        use_cache: bool,
    ) -> Result<Response, NetError> {
        debug!(url = %request.url, method = %request.method, "Fetching resource");

        // data: URLs (RFC 2397) carry their own body — answer them here instead
        // of sending them to the HTTP client, which rejects them for having no
        // host. Sites inline small stylesheets, fonts, images and scripts this
        // way (facebook ships a base64 `data:text/css` sheet). First, before
        // the replay proxy and the interceptor: a `data:` URL is not a
        // request, so the shield never sees one (it logged "Failed to create
        // request" for each of reddit's `data:` scripts) and cannot block it.
        if request.url.scheme() == "data" {
            let (content_type, body) = decode_data_url(request.url.as_str())?;
            let mut headers = HeaderMap::new();
            if let Ok(v) = HeaderValue::try_from(content_type.as_str()) {
                headers.insert(HeaderName::from_static("content-type"), v);
            }
            return Ok(Response {
                request_id: request.id,
                url: request.url.clone(),
                status: StatusCode::OK,
                headers,
                content_type: content_type.parse::<Mime>().ok(),
                content_length: Some(body.len() as u64),
                from_cache: false,
                encoded_body_size: None,
                redirect_chain: Vec::new(),
                body: ResponseBody::Full(Bytes::from(body)),
            });
        }

        if let Some(interceptor) = &self.interceptor {
            if !interceptor.read().await.permits_origin(&request.url) {
                return Err(NetError::Blocked(None));
            }
        }

        // Apply interception
        if let Some(interceptor) = self.interceptor.as_ref().filter(|_| !request.is_replay_proxied) {
            let action = interceptor.read().await.intercept(&request).await;
            match action {
                InterceptAction::Allow => {}
                InterceptAction::Block => {
                    warn!(url = %origin_for_log(&request.url), "Request blocked by interceptor");
                    return Err(NetError::Blocked(None));
                }
                InterceptAction::BlockedBy(reason) => {
                    warn!(url = %origin_for_log(&request.url), list = %reason.list, "Request blocked by interceptor");
                    return Err(NetError::Blocked(Some(reason)));
                }
                InterceptAction::Redirect(new_url) => {
                    debug!(url = %request.url, new_url = %new_url, "Request redirected");
                    let mut new_request = request.clone();
                    new_request.url = new_url;
                    return Box::pin(self.fetch_with(new_request, client, use_cache)).await;
                }
                InterceptAction::Modify(modified) => {
                    return Box::pin(self.fetch_with(*modified, client, use_cache)).await;
                }
            }
        }
        
        // If replay_proxy is configured, send the request to the proxy on first entry. Redirects are
        // followed here, hop by hop, each through the proxy with its own original URL: the HTTP client
        // would follow a replayed 301's absolute `Location` straight to the real host, which the
        // loopback-only address policy refuses (REPLAY-REDIRECT-ABSOLUTE).
        if let Some(ref proxy) = self.config.replay_proxy {
            if !request.is_replay_proxied {
                let follow = client.follows_redirects();
                let hop_client = client.clone().with_follow_redirects(false);
                let mut current = request.clone();
                let mut chain: Vec<(Url, StatusCode)> = Vec::new();
                loop {
                    let mut req = current.clone();
                    req.is_replay_proxied = true;
                    let orig_url_str = req.url.to_string();
                    if let Ok(val) = HeaderValue::try_from(orig_url_str.as_str()) {
                        req.headers.insert(HeaderName::from_static("x-original-url"), val);
                    }
                    if let Some(host) = req.url.host_str() {
                        if let Ok(val) = HeaderValue::try_from(host) {
                            req.headers.insert(HeaderName::from_static("host"), val);
                        }
                    }
                    let mut proxy_target = proxy.clone();
                    proxy_target.set_path(req.url.path());
                    proxy_target.set_query(req.url.query());
                    req.url = proxy_target;
                    let mut response = Box::pin(self.fetch_with(req, if follow { &hop_client } else { client }, false)).await?;
                    let next = if follow && response.status.is_redirection() && chain.len() < self.config.max_redirects {
                        response
                            .headers
                            .get("location")
                            .and_then(|v| v.to_str().ok())
                            .and_then(|loc| current.url.join(loc).ok())
                    } else {
                        None
                    };
                    match next {
                        Some(next_url) => {
                            // Each hop keeps the origin restriction (the WPT harness): before hops were
                            // followed here, the address policy refused a foreign one (R1 on #1683).
                            if let Some(interceptor) = &self.interceptor {
                                if !interceptor.read().await.permits_origin(&next_url) {
                                    return Err(NetError::Blocked(None));
                                }
                            }
                            chain.push((current.url.clone(), response.status));
                            // As the HTTP client does: a followed hop is a GET with fresh headers.
                            current = Request::get(next_url);
                            current.credentials = request.credentials;
                            current.id = request.id;
                        }
                        None => {
                            // The response answers the original URL, not the loopback one it travelled to: the
                            // policy checks that follow (mixed content on module scripts, redirect chains) read it.
                            response.url = current.url.clone();
                            if !chain.is_empty() {
                                response.redirect_chain = chain;
                            }
                            return Ok(response);
                        }
                    }
                }
            }
        }

        // An unsafe method (a form POST) to a URL makes the cached GET of that URL stale
        // (RFC 9111 4.4): the page after a submit must not be the one from before it.
        if !matches!(request.method, Method::GET | Method::HEAD | Method::OPTIONS | Method::TRACE) {
            self.cache.remove(&CacheKey::new(&request.url));
        }

        // Check cache for GET requests
        let cache_key = if use_cache && request.method == Method::GET && self.cache.enabled() {
            let key = CacheKey::new(&request.url);
            if let Some(cached) = self.cache.get(&key) {
                debug!(url = %request.url, "Serving from cache");
                
                // Parse content type
                let content_type = cached.headers
                    .get("content-type")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.parse::<Mime>().ok());
                
                return Ok(Response {
                    request_id: request.id,
                    url: request.url.clone(),
                    status: cached.status,
                    headers: cached.headers,
                    content_type,
                    content_length: Some(cached.body.len() as u64),
                    from_cache: true,
                    encoded_body_size: None,
                    redirect_chain: Vec::new(),
                    body: ResponseBody::Full(cached.body),
                });
            }
            Some(key)
        } else {
            None
        };

        // Build headers for rustkit-http request
        let mut headers = request.headers.clone();

        // Add Accept-Language
        if let Ok(val) = HeaderValue::try_from(&self.config.accept_language) {
            headers.insert(HeaderName::from_static("accept-language"), val);
        }

        // Referer, as the request's policy allows (never the raw referrer
        // URL, and never a caller-set header that could say more). A GET's redirect
        // is followed with fresh headers; a request with a body (a form POST) carries
        // this value along, shortened to the origin across origins (rustkit-http's
        // `redirect_request`).
        headers.remove(HeaderName::from_static("referer"));
        if let Some(value) = request
            .referrer
            .as_ref()
            .and_then(|referrer| request.referrer_policy.compute_referrer(referrer, &request.url))
        {
            if let Ok(val) = HeaderValue::try_from(value) {
                headers.insert(HeaderName::from_static("referer"), val);
            }
        }

        // Execute request using rustkit-http
        let http_response = client
            .request(
                request.method.clone(),
                request.url.as_str(),
                headers,
                request.body.clone(),
            )
            .await?;

        let url = http_response.url.clone();

        // Parse content type
        let content_type = http_response
            .content_type()
            .and_then(|s| s.parse::<Mime>().ok());

        // Get content length
        let content_length = http_response.content_length();

        trace!(
            url = %url,
            status = %http_response.status,
            content_type = ?content_type,
            content_length = ?content_length,
            body_len = http_response.body.len(),
            "Response received"
        );
        
        // Cache successful GET responses. Never a 206: a partial body under the plain
        // URL would answer a request for the whole resource (`Ineligible::Ranged`
        // keeps every ranged request out; this also covers a server that sends 206
        // unasked).
        if let Some(key) = cache_key {
            if http_response.status.is_success() && http_response.status != StatusCode::PARTIAL_CONTENT {
                use std::time::Instant;
                
                // Determine TTL from Cache-Control, falling back to the
                // CACHE's default TTL.
                //
                // This used to fall back to `self.config.default_timeout` —
                // the loader's NETWORK REQUEST TIMEOUT (30s). Two separate
                // bugs in one expression: header-less responses were cached
                // for the wrong duration, and `CacheConfig::default_ttl`
                // (300s) became dead config that the cache still announces in
                // its startup log. A number printed at boot and applied
                // nowhere is worse than no number.
                // Eligibility BEFORE freshness. A response can carry a
                // perfectly good max-age and still be ineligible — credentialed
                // requests, Cache-Control: private, and anything carrying Vary
                // (which this cache does not key on, so serving it would return
                // the wrong body for a differing request).
                // Eligibility BEFORE freshness: a response can carry a
                // perfectly good max-age and still be ineligible.
                //
                // Deliberately NOT an early return. The first version of this
                // returned a second Response here, which duplicated the exit at
                // the bottom of the function and got one field wrong: it sent
                // `request.url` (pre-redirect) where the real exit sends `url`
                // (post-redirect, from http_response). Every relative CSS,
                // image and script path then resolved against the wrong base on
                // any site that redirects — which is nearly all of them — and
                // because Vary makes most real responses ineligible, that rare
                // path became the common one. One exit means the mismatch cannot
                // recur.
                match cache_eligibility(
                    self.cache.enabled(),
                    &request.headers,
                    &http_response.headers,
                ) {
                    Some(reason) => {
                        debug!(url = %url, ?reason, "Response not cacheable");
                    }
                    None => {
                        let ttl = if self.cache.respects_cache_control() {
                            parse_cache_control(&http_response.headers)
                                .unwrap_or_else(|| self.cache.default_ttl())
                        } else {
                            self.cache.default_ttl()
                        };

                        if ttl > Duration::ZERO {
                            let cached = CachedResponse {
                                status: http_response.status,
                                headers: http_response.headers.clone(),
                                body: http_response.body.clone(),
                                cached_at: Instant::now(),
                                expires_at: Instant::now() + ttl,
                                size: http_response.body.len(),
                            };
                            self.cache.put(key, cached);
                        }
                    }
                }
            }
        }

        Ok(Response {
            request_id: request.id,
            url,
            status: http_response.status,
            headers: http_response.headers,
            content_type,
            content_length,
            from_cache: false,
            encoded_body_size: Some(http_response.encoded_body_size),
            redirect_chain: http_response.redirect_chain,
            body: ResponseBody::Full(http_response.body),
        })
    }

    /// Start a download.
    pub async fn start_download(
        &self,
        url: Url,
        destination: PathBuf,
    ) -> Result<DownloadId, NetError> {
        let request = Request::get(url);
        self.download_manager
            .start(request, destination, &self.client)
            .await
    }
}

/// Fetch API for JavaScript compatibility.
pub struct FetchApi {
    loader: Arc<ResourceLoader>,
}

impl FetchApi {
    /// Create a new fetch API.
    pub fn new(loader: Arc<ResourceLoader>) -> Self {
        Self { loader }
    }

    /// Fetch with options similar to JavaScript fetch().
    pub async fn fetch(&self, url: &str, options: FetchOptions) -> Result<Response, NetError> {
        let url = Url::parse(url).map_err(|e| NetError::InvalidUrl(e.to_string()))?;

        let mut request = match options.method.as_deref() {
            Some("POST") => Request::post(url, options.body.unwrap_or_default()),
            Some("PUT") => {
                let mut req = Request::get(url);
                req.method = Method::PUT;
                req.body = options.body;
                req
            }
            Some("DELETE") => {
                let mut req = Request::get(url);
                req.method = Method::DELETE;
                req
            }
            _ => Request::get(url),
        };

        // Add headers
        for (name, value) in options.headers {
            if let (Ok(n), Ok(v)) = (
                HeaderName::try_from(name.as_str()),
                HeaderValue::try_from(value.as_str()),
            ) {
                request.headers.insert(n, v);
            }
        }

        // Set credentials
        request.credentials = match options.credentials.as_deref() {
            Some("omit") => CredentialsMode::Omit,
            Some("include") => CredentialsMode::Include,
            _ => CredentialsMode::SameOrigin,
        };

        self.loader.fetch(request).await
    }
}

/// Options for fetch API.
#[derive(Debug, Default)]
pub struct FetchOptions {
    pub method: Option<String>,
    pub headers: HashMap<String, String>,
    pub body: Option<Bytes>,
    pub credentials: Option<String>,
    pub mode: Option<String>,
    pub cache: Option<String>,
    pub redirect: Option<String>,
}

/// `method`, `url`, `status` (`-` when unknown), `disposition`
/// (`issued`, `response`, `blocked`, `timeout`, `error`, `cancelled`).
pub type FetchDiag = fn(&str, &str, &str, &str);

static FETCH_HOOK: AtomicPtr<()> = AtomicPtr::new(std::ptr::null_mut());
static FETCH_ARMED: AtomicBool = AtomicBool::new(false);

/// The engine installs this once. A null hook, or [`set_fetch_diag_armed`]
/// left false, means [`ResourceLoader::fetch`] does no extra work.
pub fn set_fetch_diag(hook: Option<FetchDiag>) {
    let ptr = match hook {
        Some(hook) => hook as *mut (),
        None => std::ptr::null_mut(),
    };
    FETCH_HOOK.store(ptr, Ordering::Relaxed);
}

/// Arm the fetch log. Off by default, so a fetch allocates nothing for it.
pub fn set_fetch_diag_armed(on: bool) {
    FETCH_ARMED.store(on, Ordering::Relaxed);
}

fn note_fetch(method: &str, url: &str, status: &str, disposition: &str) {
    let ptr = FETCH_HOOK.load(Ordering::Relaxed);
    if ptr.is_null() {
        return;
    }
    // SAFETY: stored from a `FetchDiag` function pointer, or null (returned
    // above). The engine installs one static function for the process.
    let hook: FetchDiag = unsafe { std::mem::transmute(ptr) };
    hook(method, url, status, disposition);
}

struct FetchTrace {
    method: String,
    url: String,
    finished: bool,
}

impl FetchTrace {
    fn begin(request: &Request) -> Self {
        if !FETCH_ARMED.load(Ordering::Relaxed) || FETCH_HOOK.load(Ordering::Relaxed).is_null() {
            return Self {
                method: String::new(),
                url: String::new(),
                finished: true,
            };
        }
        let method = request.method.as_str().to_string();
        let url = request.url.to_string();
        note_fetch(&method, &url, "-", "issued");
        Self {
            method,
            url,
            finished: false,
        }
    }

    fn finish(&mut self, result: &Result<Response, NetError>) {
        if self.finished {
            return;
        }
        self.finished = true;
        let (status, disposition) = match result {
            Ok(response) => (response.status.as_u16().to_string(), "response"),
            Err(NetError::Blocked(_)) => ("-".to_string(), "blocked"),
            Err(NetError::Timeout(_)) => ("-".to_string(), "timeout"),
            Err(NetError::Cancelled) => ("-".to_string(), "cancelled"),
            Err(_) => ("-".to_string(), "error"),
        };
        note_fetch(&self.method, &self.url, &status, disposition);
    }
}

impl Drop for FetchTrace {
    fn drop(&mut self) {
        if self.finished || self.method.is_empty() {
            return;
        }
        note_fetch(&self.method, &self.url, "-", "cancelled");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_request_builder() {
        let url = Url::parse("https://example.com").unwrap();
        let request = Request::get(url.clone())
            .header(
                HeaderName::from_static("accept"),
                HeaderValue::from_static("application/json"),
            )
            .timeout(Duration::from_secs(10));

        assert_eq!(request.url, url);
        assert_eq!(request.method, Method::GET);
        assert!(request.headers.contains_key("accept"));
        assert_eq!(request.timeout, Some(Duration::from_secs(10)));
        assert_eq!(
            request.destination,
            RequestDestination::Other,
            "untagged fetches still hit the shield without a type-specific option"
        );
    }

    #[test]
    fn request_destination_tags_carry_through_the_builder() {
        // Privacy pin #364: every engine call site tags destination so
        // EasyList `$script`/`$image`/… options classify correctly.
        let url = Url::parse("https://cdn.example/a.js").unwrap();
        let referrer = Url::parse("https://news.example/").unwrap();
        let request = Request::get(url)
            .destination(RequestDestination::Script)
            .referrer(referrer.clone());
        assert_eq!(request.destination, RequestDestination::Script);
        assert_eq!(request.referrer, Some(referrer));
    }

    #[test]
    fn test_request_id_uniqueness() {
        let id1 = RequestId::new();
        let id2 = RequestId::new();
        assert_ne!(id1, id2);
    }

    #[test]
    fn test_credentials_mode_default() {
        assert_eq!(CredentialsMode::default(), CredentialsMode::SameOrigin);
    }

    #[test]
    fn test_loader_config_default() {
        let config = LoaderConfig::default();
        // The default is HiWave's one network identity (docs/NETWORK_IDENTITY.md).
        assert_eq!(config.user_agent, rustkit_http::default_user_agent());
        assert!(config.user_agent.contains(" HiWave/"));
        assert!(!config.user_agent.contains("605.1.15"), "no Safari claim");
        assert!(config.cookies_enabled);
    }

    /// #707: wrong gate either leaks cookies cross-origin or drops them on
    /// navigations / same-origin challenge hops.
    #[test]
    fn sends_cookies_follows_credentials_mode_and_origin() {
        let page = Url::parse("https://news.example/story").unwrap();
        let same = Url::parse("https://news.example/api").unwrap();
        let cross = Url::parse("https://tracker.example/pixel").unwrap();

        let mut omit = Request::get(same.clone());
        omit.credentials = CredentialsMode::Omit;
        omit.destination = RequestDestination::Document;
        omit.referrer = Some(page.clone());
        assert!(!sends_cookies(&omit), "Omit never sends, even for a navigation");

        let mut include = Request::get(cross.clone());
        include.credentials = CredentialsMode::Include;
        include.destination = RequestDestination::Image;
        include.referrer = Some(page.clone());
        assert!(sends_cookies(&include), "Include always sends");

        let mut nav = Request::get(cross.clone());
        nav.credentials = CredentialsMode::SameOrigin;
        nav.destination = RequestDestination::Document;
        nav.referrer = Some(page.clone());
        assert!(
            sends_cookies(&nav),
            "a Document navigation sends cookies even when the next hop is cross-origin"
        );

        let mut same_origin = Request::get(same.clone());
        same_origin.credentials = CredentialsMode::SameOrigin;
        same_origin.destination = RequestDestination::Script;
        same_origin.referrer = Some(page.clone());
        assert!(sends_cookies(&same_origin), "SameOrigin + matching referrer");

        let mut cross_sub = Request::get(cross);
        cross_sub.credentials = CredentialsMode::SameOrigin;
        cross_sub.destination = RequestDestination::Script;
        cross_sub.referrer = Some(page);
        assert!(
            !sends_cookies(&cross_sub),
            "SameOrigin must not leak cookies to a foreign origin"
        );

        let mut no_referrer = Request::get(same);
        no_referrer.credentials = CredentialsMode::SameOrigin;
        no_referrer.destination = RequestDestination::Other;
        no_referrer.referrer = None;
        assert!(
            sends_cookies(&no_referrer),
            "no document referrer is treated as the request's own origin"
        );
    }
}

/// Largest `data:` payload the loader will decode (bytes, after decoding).
pub const MAX_DATA_URL_BYTES: usize = 32 * 1024 * 1024;

/// Decode an RFC 2397 `data:[<mediatype>][;base64],<data>` URL into its media
/// type (default `text/plain;charset=US-ASCII`) and body bytes.
pub fn decode_data_url(url: &str) -> Result<(String, Vec<u8>), NetError> {
    let rest = url
        .get(..5)
        .filter(|s| s.eq_ignore_ascii_case("data:"))
        .map(|_| &url[5..])
        .ok_or_else(|| NetError::InvalidUrl("not a data: URL".into()))?;
    // Fetch's data: URL processor serializes the URL without its fragment:
    // `data:text/javascript,f()#x` is the script `f()`.
    let rest = rest.split_once('#').map_or(rest, |(before, _)| before);
    let (meta, payload) = rest
        .split_once(',')
        .ok_or_else(|| NetError::InvalidUrl("data: URL has no ','".into()))?;
    // Base64 encodes 3 bytes in 4 chars, and percent-encoding never grows the
    // payload, so bounding the input bounds the output.
    if payload.len() / 4 * 3 > MAX_DATA_URL_BYTES && payload.len() > MAX_DATA_URL_BYTES {
        return Err(NetError::RequestFailed("data: URL payload too large".into()));
    }
    let mut params: Vec<&str> = meta.split(';').map(str::trim).collect();
    let is_base64 = params.last().is_some_and(|p| p.eq_ignore_ascii_case("base64"));
    if is_base64 {
        params.pop();
    }
    let media = if params.first().is_none_or(|m| m.is_empty()) {
        let mut p = vec!["text/plain"];
        p.extend(params.iter().skip(1).copied());
        if p.len() == 1 {
            p.push("charset=US-ASCII");
        }
        p.join(";")
    } else {
        params.join(";")
    };
    let raw = percent_decode_bytes(payload);
    let body = if is_base64 {
        use base64::Engine as _;
        let compact: Vec<u8> = raw.into_iter().filter(|b| !b.is_ascii_whitespace()).collect();
        base64::engine::general_purpose::STANDARD
            .decode(&compact)
            .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(&compact))
            .map_err(|e| NetError::RequestFailed(format!("bad base64 in data: URL: {e}")))?
    } else {
        raw
    };
    if body.len() > MAX_DATA_URL_BYTES {
        return Err(NetError::RequestFailed("data: URL payload too large".into()));
    }
    Ok((media, body))
}

fn percent_decode_bytes(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod data_url_tests {
    use super::*;

    #[test]
    fn decodes_base64_and_percent_encoded_payloads_with_their_media_type() {
        let (ct, body) = decode_data_url("data:text/css; charset=utf-8;base64,Lm93N1g1NzQub3c3WDU3NHtkaXNwbGF5Om5vbmV9Cg==").unwrap();
        assert_eq!(ct, "text/css;charset=utf-8");
        assert_eq!(body, b".ow7X574.ow7X574{display:none}\n");
        let (ct, body) = decode_data_url("data:,a%20b%2Cc").unwrap();
        assert_eq!(ct, "text/plain;charset=US-ASCII");
        assert_eq!(body, b"a b,c");
        let (ct, body) = decode_data_url("data:image/svg+xml,%3Csvg%3E%3C/svg%3E").unwrap();
        assert_eq!(ct, "image/svg+xml");
        assert_eq!(body, b"<svg></svg>");
        // Unpadded base64 and whitespace inside the payload are accepted.
        assert_eq!(decode_data_url("data:;base64,aGk").unwrap().1, b"hi");
        assert_eq!(decode_data_url("data:;base64,aG k=").unwrap().1, b"hi");
        // The fragment is not the payload (Fetch: serialize, exclude fragment).
        let url = Url::parse("data:text/javascript,log.push('frag')#ignored").unwrap();
        assert_eq!(decode_data_url(url.as_str()).unwrap().1, b"log.push('frag')");
        assert_eq!(decode_data_url("data:;base64,aGk=#x").unwrap().1, b"hi");
        assert_eq!(decode_data_url("data:text/plain,a%23b#c").unwrap().1, b"a#b");
    }

    #[test]
    fn rejects_malformed_and_oversized_data_urls() {
        assert!(decode_data_url("data:text/plain").is_err(), "no comma");
        assert!(decode_data_url("data:;base64,@@@@").is_err(), "bad base64");
        let huge = format!("data:,{}", "a".repeat(MAX_DATA_URL_BYTES + 1));
        assert!(decode_data_url(&huge).is_err(), "over the cap");
    }

    /// MULTI-VIEW-TABS: loaders given one jar keep and send cookies in it; a
    /// loader given none keeps a jar of its own; with cookies off, no jar.
    #[test]
    fn loaders_given_one_jar_share_it() {
        let jar = Arc::new(CookieJar::new());
        let config = LoaderConfig { cookie_jar: Some(Arc::clone(&jar)), ..LoaderConfig::default() };
        let a = ResourceLoader::new(config.clone()).unwrap();
        let b = ResourceLoader::new(config).unwrap();
        assert!(Arc::ptr_eq(&a.cookie_jar().unwrap(), &jar));
        assert!(Arc::ptr_eq(&b.cookie_jar().unwrap(), &jar));
        let url = Url::parse("https://example.test/").unwrap();
        a.cookie_jar().unwrap().set(&url, "sid=1; Path=/", rustkit_http::CookieSource::Http);
        assert!(b.cookie_jar().unwrap().header_for(&url, false).is_some_and(|h| h.contains("sid=1")));

        let own = ResourceLoader::new(LoaderConfig::default()).unwrap();
        assert!(!Arc::ptr_eq(&own.cookie_jar().unwrap(), &jar), "no jar given: a jar of its own");
        let off = LoaderConfig { cookies_enabled: false, cookie_jar: Some(jar), ..LoaderConfig::default() };
        assert!(ResourceLoader::new(off).unwrap().cookie_jar().is_none(), "cookies off: no jar");
    }

    #[test]
    fn the_loader_answers_a_data_url_without_the_network() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let loader = ResourceLoader::new(LoaderConfig::default()).unwrap();
        let url = Url::parse("data:text/css;base64,Ym9keXtjb2xvcjpyZWR9").unwrap();
        let resp = rt.block_on(loader.fetch(Request::get(url))).expect("data: fetch");
        assert!(resp.ok());
        assert_eq!(resp.content_type.as_ref().map(|m| m.essence_str().to_string()), Some("text/css".into()));
        assert_eq!(rt.block_on(resp.text()).unwrap(), "body{color:red}");
    }

    /// NET-LAZY-TLS (batch 119 FLK-TLS-ROOTS): the loader answers a `data:` URL without loading
    /// the platform roots. Building its HTTP client loaded them, and the macOS keychain read
    /// behind them fails now and then ("no usable platform root certificates (... failed to load
    /// user trust settings: I/O error)"), so a `data:` load failed with a TLS error.
    #[test]
    fn a_data_url_loads_when_the_platform_roots_cannot_be_read() {
        let probe = rustkit_http::fail_platform_roots_on_this_thread("failed to load user trust settings: I/O error");
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let loader = ResourceLoader::new(LoaderConfig::default()).expect("a loader without the roots");
        let url = Url::parse("data:text/plain,hello").unwrap();
        let resp = rt.block_on(loader.fetch(Request::get(url))).expect("data: fetch");
        assert_eq!(rt.block_on(resp.text()).unwrap(), "hello");
        assert_eq!(probe.loads(), 0, "a data: load never touches the platform roots");
    }

    /// A `data:` URL is not a request: it never reaches the interceptor (the
    /// shield), so a rule cannot block it and the shield has nothing to log.
    #[test]
    fn a_data_url_never_reaches_the_interceptor() {
        struct Refuse(Arc<std::sync::atomic::AtomicUsize>);
        impl InterceptHandler for Refuse {
            fn intercept(&self, _: &Request) -> InterceptAction {
                self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                InterceptAction::Block
            }
        }
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut interceptor = RequestInterceptor::new();
        interceptor.add_handler(Arc::new(Refuse(asked.clone())));
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let loader = ResourceLoader::with_interceptor(LoaderConfig::default(), Some(interceptor)).unwrap();
        for (url, want) in [
            ("data:text/javascript,window.STICKY_CANARY=%22on%22", "window.STICKY_CANARY=\"on\""),
            ("data:text/javascript;base64,bGV0IGE9MTs=", "let a=1;"),
        ] {
            let mut request = Request::get(Url::parse(url).unwrap());
            request.destination = RequestDestination::Script;
            let resp = rt.block_on(loader.fetch(request)).expect("data: is answered, not blocked");
            assert_eq!(rt.block_on(resp.text()).unwrap(), want);
        }
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
}

#[cfg(test)]
mod replay_proxy_tests {
    use super::*;
    use std::net::SocketAddr;

    #[test]
    fn test_shipped_default_replay_proxy_is_none_and_leaves_address_policy_untouched() {
        let config = LoaderConfig::default();
        assert!(config.replay_proxy.is_none(), "shipped LoaderConfig default must have replay_proxy == None");

        let loader = ResourceLoader::new(config).unwrap();
        assert!(loader.replay_proxy_address_policy().is_none(), "default loader must yield None for replay_proxy_address_policy");

        // When replay_proxy is configured, it must restrict to loopback on the proxy port
        let mut custom_config = LoaderConfig::default();
        custom_config.replay_proxy = Some(Url::parse("http://127.0.0.1:8765").unwrap());
        let proxy_loader = ResourceLoader::new(custom_config).unwrap();
        let policy = proxy_loader.replay_proxy_address_policy().expect("proxy policy must be present");

        let loopback_match: SocketAddr = "127.0.0.1:8765".parse().unwrap();
        let loopback_wrong_port: SocketAddr = "127.0.0.1:8080".parse().unwrap();
        let non_loopback: SocketAddr = "93.184.216.34:8765".parse().unwrap();

        assert!(policy.permits(&loopback_match), "loopback with proxy port must be allowed");
        assert!(!policy.permits(&loopback_wrong_port), "loopback with different port must be denied");
        assert!(!policy.permits(&non_loopback), "non-loopback address must be denied");
    }

    /// A stand-in replay server on loopback: answers by the `x-original-url` header, as `tools/replay/server.py` does.
    async fn stub_replay_proxy() -> (Url, Arc<std::sync::Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen: Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let log = seen.clone();
        tokio::spawn(async move {
            loop {
                let (mut sock, _) = listener.accept().await.unwrap();
                let log = log.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let text = String::from_utf8_lossy(&buf[..n]).to_lowercase();
                    let original = text
                        .lines()
                        .find_map(|l| l.strip_prefix("x-original-url: "))
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    log.lock().unwrap().push(original.clone());
                    let reply = if original == "http://a.test/" || original.ends_with("/redir") {
                        "HTTP/1.1 301 Moved Permanently\r\nlocation: http://www.a.test/home\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_string()
                    } else {
                        "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok".to_string()
                    };
                    let _ = sock.write_all(reply.as_bytes()).await;
                });
            }
        });
        (Url::parse(&format!("http://127.0.0.1:{port}")).unwrap(), seen)
    }

    /// REPLAY-REDIRECT-ABSOLUTE: a replayed 301 to an absolute host is followed back through the proxy.
    #[tokio::test]
    async fn a_replayed_redirect_to_an_absolute_host_goes_back_through_the_proxy() {
        let (proxy, seen) = stub_replay_proxy().await;
        let mut config = LoaderConfig::default();
        config.replay_proxy = Some(proxy);
        let loader = ResourceLoader::new(config).unwrap();
        let response = loader.fetch(Request::get(Url::parse("http://a.test/").unwrap())).await.expect("the hop is replayed");
        assert_eq!(response.status, StatusCode::OK);
        assert_eq!(response.url.as_str(), "http://www.a.test/home");
        assert_eq!(response.redirect_chain.len(), 1);
        assert_eq!(*seen.lock().unwrap(), vec!["http://a.test/".to_string(), "http://www.a.test/home".to_string()]);
    }

    /// R1 on #1683: under an origin restriction (the WPT harness), a replayed redirect to another
    /// origin is refused at the hop, as the address policy refused it before hops were followed here.
    #[tokio::test]
    async fn a_replayed_redirect_out_of_a_restricted_origin_is_blocked_at_the_hop() {
        let (proxy, seen) = stub_replay_proxy().await;
        let mut config = LoaderConfig::default();
        config.replay_proxy = Some(proxy.clone());
        let mut interceptor = RequestInterceptor::new();
        // As --wpt: the page is the replay server's own origin, and a redirect leaves it.
        let page = proxy.join("/redir").unwrap();
        interceptor.restrict_origin(page.origin());
        let loader = ResourceLoader::with_interceptor(config, Some(interceptor)).unwrap();
        let hop = loader.fetch(Request::get(page.clone())).await;
        assert!(matches!(hop, Err(NetError::Blocked(_))), "{hop:?}");
        assert_eq!(*seen.lock().unwrap(), vec![page.to_string()], "the foreign hop never reaches the proxy");
    }

    /// REPLAY-SHIELD: the interceptor judges the original URL, not the loopback one it was rewritten to.
    #[tokio::test]
    async fn the_interceptor_still_blocks_by_original_url_under_replay() {
        let (proxy, seen) = stub_replay_proxy().await;
        let mut config = LoaderConfig::default();
        config.replay_proxy = Some(proxy);
        let mut interceptor = RequestInterceptor::new();
        interceptor.block(crate::intercept::UrlPattern::prefix("http://tracker.test/"));
        let loader = ResourceLoader::with_interceptor(config, Some(interceptor)).unwrap();
        let blocked = loader.fetch(Request::get(Url::parse("http://tracker.test/t.js").unwrap())).await;
        assert!(matches!(blocked, Err(NetError::Blocked(_))), "{blocked:?}");
        assert!(seen.lock().unwrap().is_empty(), "a blocked request never reaches the proxy");
        let allowed = loader.fetch(Request::get(Url::parse("http://fine.test/x").unwrap())).await.expect("allowed");
        assert_eq!(allowed.status, StatusCode::OK);
        assert_eq!(allowed.url.as_str(), "http://fine.test/x", "the response names the original URL, not the proxy");
    }
}

#[cfg(test)]
mod blocked_request_log_tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Clone, Default)]
    struct Buf(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Buf {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Buf {
        type Writer = Buf;
        fn make_writer(&'a self) -> Buf {
            self.clone()
        }
    }

    /// Everything logged, at any level, while `f` runs on this thread.
    fn logged(f: impl FnOnce()) -> String {
        let buf = Buf::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(buf.clone())
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, f);
        let bytes = buf.0.lock().unwrap().clone();
        String::from_utf8(bytes).unwrap()
    }

    /// Logs carry shapes, never bodies (the standing rule): a request the shield blocks is logged by
    /// its scheme and host. Its path, query and fragment (signed URLs, ids, tokens) are not.
    #[test]
    fn a_blocked_request_is_logged_by_host_only() {
        struct Refuse;
        impl InterceptHandler for Refuse {
            fn intercept(&self, _: &Request) -> InterceptAction {
                InterceptAction::Block
            }
        }
        let mut interceptor = RequestInterceptor::new();
        interceptor.add_handler(Arc::new(Refuse));
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let loader = ResourceLoader::with_interceptor(LoaderConfig::default(), Some(interceptor)).unwrap();
        let request = Request::get(Url::parse("https://tracker.example/pixel/u123abc?session=s3cr3t#frag9").unwrap());
        let text = logged(|| {
            let err = rt.block_on(loader.fetch(request)).err().expect("blocked");
            assert!(matches!(err, NetError::Blocked(_)));
        });
        // Every captured line for this request, except the loader's general "Fetching resource" debug
        // line, which keeps the whole URL by the existing convention (CH3.A6).
        let text: String = text.lines().filter(|l| !l.contains("Fetching resource")).collect::<Vec<_>>().join("
");
        assert!(text.contains("Request blocked by interceptor"), "the block is still logged: {text}");
        assert!(text.contains("tracker.example"), "by its host: {text}");
        assert!(text.contains("Handler intercepted"), "the handler line is in the capture: {text}");
        for secret in ["pixel", "u123abc", "session", "s3cr3t", "frag9"] {
            assert!(!text.contains(secret), "{secret} reached the blocked-request line: {text}");
        }
    }
}

/// A ranged request's answer is part of a resource: the memory cache, keyed by URL
/// alone, must never hand it to a later request for the whole resource (or for another
/// range). Found for MEDIA-AVF's ranged media fetches; it holds for every `Range`
/// request.
#[cfg(test)]
mod partial_content_cache_tests {
    use super::*;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const WHOLE: &str = "0123456789abcdefghij";

    async fn server() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/media"))
            .and(header("range", "bytes=0-3"))
            .respond_with(
                ResponseTemplate::new(206)
                    .insert_header("content-range", "bytes 0-3/20")
                    .insert_header("cache-control", "max-age=600")
                    .set_body_string(&WHOLE[0..4]),
            )
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/media"))
            .respond_with(ResponseTemplate::new(200).insert_header("cache-control", "max-age=600").set_body_string(WHOLE))
            .with_priority(2)
            .mount(&server)
            .await;
        server
    }

    fn ranged(url: &Url) -> Request {
        Request::get(url.clone()).header(http::header::RANGE, HeaderValue::from_static("bytes=0-3"))
    }

    #[test]
    fn a_206_is_never_served_to_a_request_for_the_whole_resource() {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let server = server().await;
            let loader = ResourceLoader::new(LoaderConfig::default()).unwrap();
            let url = Url::parse(&format!("{}/media", server.uri())).unwrap();
            let part = loader.fetch(ranged(&url)).await.expect("ranged fetch");
            assert_eq!(part.status, http::StatusCode::PARTIAL_CONTENT);
            assert_eq!(part.text().await.unwrap(), &WHOLE[0..4]);
            let whole = loader.fetch(Request::get(url.clone())).await.expect("whole fetch");
            assert!(!whole.from_cache, "the 206 answered a request for the whole resource from the cache");
            assert_eq!(whole.status, http::StatusCode::OK);
            assert_eq!(whole.text().await.unwrap(), WHOLE);
        });
    }

    #[test]
    fn a_ranged_request_is_not_stored() {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let server = server().await;
            let loader = ResourceLoader::new(LoaderConfig::default()).unwrap();
            let url = Url::parse(&format!("{}/media", server.uri())).unwrap();
            loader.fetch(ranged(&url)).await.expect("ranged fetch").text().await.unwrap();
            let again = loader.fetch(ranged(&url)).await.expect("ranged again");
            assert!(!again.from_cache, "a ranged answer was kept");
            assert_eq!(again.status, http::StatusCode::PARTIAL_CONTENT);
        });
    }
}

/// POST-NAVIGATION R2 (5): a successful unsafe request (POST) to a URL invalidates the cached GET
/// of it (RFC 9111 4.4), so the page after a submit is not the one from before.
#[cfg(test)]
mod unsafe_method_invalidates_cache_tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn a_post_drops_the_cached_get_of_its_url() {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/page"))
                .respond_with(ResponseTemplate::new(200).insert_header("cache-control", "max-age=600").set_body_string("before"))
                .mount(&server)
                .await;
            Mock::given(method("POST")).and(path("/page")).respond_with(ResponseTemplate::new(200).set_body_string("done")).mount(&server).await;
            let loader = ResourceLoader::new(LoaderConfig::default()).unwrap();
            let url = Url::parse(&format!("{}/page", server.uri())).unwrap();
            let client = loader.client.clone();
            loader.fetch_with(Request::get(url.clone()), &client, true).await.expect("first").text().await.unwrap();
            assert!(loader.fetch_with(Request::get(url.clone()), &client, true).await.expect("second").from_cache, "the premise: a repeat GET is served from the cache");
            let post = Request::post(url.clone(), bytes::Bytes::from_static(b"a=1"));
            loader.fetch_with(post, &client, true).await.expect("post");
            assert!(!loader.fetch_with(Request::get(url.clone()), &client, true).await.expect("after the post").from_cache, "the GET after a POST came from the cache");
        });
    }
}
