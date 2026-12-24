use super::*;

/// `svg` as an image document (`<img>`, CSS background): with no `viewBox`,
/// one is synthesized from an absolute `width`/`height` with
/// `preserveAspectRatio="none"`, as Blink does for SVG images, so the
/// document stretches to the box it is drawn in like a raster. Without
/// it `render` drew it at its own size: a 100x100 data: square stayed
/// 100x100 in a 48px `<img>`. An inline `<svg>` gets no such viewBox.
pub(crate) fn image_svg(mut svg: rustkit_svg::SvgDocument) -> rustkit_svg::SvgDocument {
    if svg.view_box.is_none() {
        if let (Some(w), Some(h)) = (&svg.width, &svg.height) {
            let absolute = |l: &rustkit_svg::SvgLength| !matches!(l, rustkit_svg::SvgLength::Percent(_));
            let (width, height) = (w.to_px(0.0), h.to_px(0.0));
            if absolute(w) && absolute(h) && width > 0.0 && height > 0.0 {
                svg.view_box = Some(rustkit_svg::ViewBox { min_x: 0.0, min_y: 0.0, width, height });
                svg.stretch = true;
            }
        }
    }
    svg
}

/// A raster image for `url`, fetched like every other subresource: through
/// the resource loader, so the shield sees the request, it carries the
/// Referer the document's policy allows, and the caller's deadline bounds
/// it. The image manager decodes what arrives on its decode pool and caches
/// it, unless `nav` was superseded by then (threads plan D1). A cached
/// image or a `data:` URL needs no request.
///
/// `inspector` records the request, if one is made; a caller that bounds
/// the future with a deadline gets an `over_budget` failure when it drops it.
pub(crate) async fn fetch_raster_image(
    loader: &ResourceLoader,
    image_manager: &ImageManager,
    referrer: &SubresourceReferrer,
    url: Url,
    nav: rustkit_image::DecodeNav,
    inspector: Option<(&Arc<Inspector>, &'static str, tokio::time::Instant)>,
) -> Result<Arc<rustkit_image::LoadedImage>, rustkit_image::ImageError> {
    use rustkit_image::ImageError;

    if url.scheme() == "data" || image_manager.is_cached(&url) {
        return image_manager.load(url).await;
    }
    let guard = inspector
        .and_then(|(inspector, initiator, deadline)| {
            inspector
                .begin_request(&url, "GET", ResourceType::Image, Some(initiator))
                .map(|g| g.over_budget_at(deadline, "subresource budget spent"))
        });
    let response = match loader.fetch(referrer.get_for(url.clone(), RequestDestination::Image)).await {
        Ok(response) => response,
        Err(e) => {
            inspector::fail_net(guard, &e);
            return Err(ImageError::FetchError(format!("{e} for {url}")));
        }
    };
    let received = guard.map(|g| g.received(&response));
    if !response.ok() {
        if let Some(received) = received {
            received.unread();
        }
        return Err(ImageError::FetchError(format!(
            "HTTP {} for {}",
            response.status, url
        )));
    }
    // Where the response came from, for a canvas's origin checks.
    image_manager.record_response_urls(
        &url,
        response.redirect_chain.iter().map(|(u, _)| u.clone()).chain([response.url.clone()]),
    );
    let content_type = response.content_type.as_ref().map(|mime| mime.to_string());
    let body = match response.bytes().await {
        Ok(body) => body,
        Err(e) => {
            if let Some(received) = received {
                received.fail(FailureStage::Connect, "body cut off");
            }
            return Err(ImageError::FetchError(format!("{e} for {url}")));
        }
    };
    // Read before the body moves to the decode pool.
    let body_len = body.len();
    let decoded = image_manager
        .decode_fetched(&url, content_type.as_deref(), body.to_vec(), nav)
        .await;
    if let Some(received) = received {
        match &decoded {
            // An SVG served under an image URL goes on to the SVG lane; a
            // superseded decode still had its response arrive whole.
            Ok(_) | Err(ImageError::Svg(_)) | Err(ImageError::Superseded) => received.read(body_len),
            Err(_) => received.fail(FailureStage::Decode, "image did not decode"),
        }
    }
    decoded
}

/// What one image pass is to fetch, and everything the fetch needs
/// ([`Engine::plan_image_loads`]). It owns its parts, so the fetch can
/// outlive the call that planned it.
pub(crate) struct ImagePlan {
    /// Raster images (and anything not named `.svg`).
    pub(crate) pending: Vec<Url>,
    pub(crate) svg_urls: Vec<Url>,
    /// Images already in a cache that the pass counts as loaded.
    pub(crate) already_loaded: usize,
    /// The URLs only an `<img>` outside the document asks for (E54).
    pub(crate) offscreen: std::collections::HashSet<Url>,
    /// Each image's own budget, counted from when its request starts
    /// (`subresource_budget_ms`; LAT9).
    pub(crate) budget: std::time::Duration,
    /// How long a load waits for the pass: the budget from when the pass
    /// was planned, as before LAT9. What is still out then goes on as live
    /// work and is put in on the live turn it arrives.
    pub(crate) wait_until: tokio::time::Instant,
    /// An image not started by then fails without a request: the cap on
    /// one pass ([`IMAGE_PASS_START_BUDGETS`] budgets from planning).
    pub(crate) start_by: tokio::time::Instant,
    pub(crate) referrer: SubresourceReferrer,
    pub(crate) loader: Arc<ResourceLoader>,
    pub(crate) image_manager: Arc<ImageManager>,
    /// The navigation the decodes belong to.
    pub(crate) nav: rustkit_image::DecodeNav,
    pub(crate) inspector: Arc<Inspector>,
    /// What asked for the images: `parser`, or `script` for a pass over
    /// what scripts added. A CSS background is always `css`.
    pub(crate) initiator: &'static str,
    pub(crate) css_urls: std::collections::HashSet<Url>,
}

impl ImagePlan {
    /// Nothing to fetch.
    pub(crate) fn is_empty(&self) -> bool {
        self.pending.is_empty() && self.svg_urls.is_empty()
    }
}

/// What a load found: its stylesheet links in document order, the sheets
/// that arrived within the budget by URL (`None`: fetched, not a sheet), and
/// the fetches still out at the budget.
pub(crate) type LoadedSheets = (
    Vec<SheetLink>,
    std::collections::HashMap<Url, Option<Stylesheet>>,
    Vec<script_net::LiveFuture<(Url, Option<Stylesheet>)>>,
);

/// One `<link rel=stylesheet href>` of the document (CH2.E20): the element
/// and its resolved URL. Its `media` attribute is read when the cascade
/// places the sheet (`sheet_document_order`), so a change applies at once.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SheetLink {
    pub(crate) owner: NodeId,
    pub(crate) url: Url,
}

/// What an image pass fetched ([`Engine::fetch_planned_images`]). Raster
/// images are already in the image manager's cache; the SVG documents wait
/// here for the engine's.
pub(crate) struct FetchedImages {
    pub(crate) loaded: usize,
    pub(crate) svgs: Vec<(String, rustkit_svg::SvgDocument)>,
    /// The URLs whose load failed (LAT9-r1): an error status, a failed
    /// connection, bytes that do not decode. What Chrome would show as a
    /// broken image. See [`layout_ctx::FailedImages`].
    pub(crate) failed: Vec<String>,
    /// The URLs the engine stopped loading on its own account: the image's
    /// budget ran out, or it got no slot within the pass's cap. Such an
    /// image was slow or queued, not broken; Chrome would still load it.
    /// It is not a failure to the page: nothing of it is kept, the element
    /// goes on painting what it painted and reads as still loading.
    pub(crate) gave_up: Vec<String>,
    /// Loaded images that no box shows (E54): the image of an `<img>` that
    /// is in no document tree. Its element hears `load`; the page is not
    /// laid out again for it.
    pub(crate) offscreen: usize,
}

/// An event the engine owes an `<img>` (raw NodeId) about its image (E54).
pub(crate) enum ImageEvent {
    /// The image is in: its own size, and the URL it came from (empty for
    /// a `data:` URL, which is the element's own `src`).
    Load { node: usize, width: u32, height: u32, url: String },
    /// Its load failed.
    Error { node: usize },
    /// The engine gave up on it: no event, a pending `decode()` resolves.
    GaveUp { node: usize },
}

impl FetchedImages {
    pub(crate) fn loaded(count: usize, svgs: Vec<(String, rustkit_svg::SvgDocument)>) -> Self {
        Self { loaded: count, svgs, failed: Vec::new(), gave_up: Vec::new(), offscreen: 0 }
    }

    /// The image's load failed: the page is told ([`FetchedImages::failed`]).
    pub(crate) fn failed(url: &Url) -> Self {
        Self { failed: vec![url.to_string()], ..Self::loaded(0, Vec::new()) }
    }

    /// The engine gave up on the image; the page is not told
    /// ([`FetchedImages::gave_up`]).
    pub(crate) fn gave_up(url: &Url) -> Self {
        Self { gave_up: vec![url.to_string()], ..Self::loaded(0, Vec::new()) }
    }
}

/// Images one pass fetches at once. SVG and raster images share them, so
/// a slow SVG holds one slot, not the pass (LAT9).
pub(crate) const MAX_CONCURRENT_IMAGE_LOADS: usize = 8;

/// How many budgets after a pass is planned its last image may start: with
/// 8 slots and an 8 s budget, a pass ends within 40 s however many images
/// the page names, and an image still queued at 32 s fails unrequested.
pub(crate) const IMAGE_PASS_START_BUDGETS: u32 = 4;

/// One image of a pass ([`Engine::start_planned_images`]): what it needs,
/// owned, so it can run on the network runtime.
pub(crate) struct ImageJob {
    pub(crate) url: Url,
    /// Named `.svg`: the SVG lane. Anything else is raster, and an SVG
    /// served under it is handed back by its type.
    pub(crate) svg: bool,
    pub(crate) slots: Arc<tokio::sync::Semaphore>,
    pub(crate) start_by: tokio::time::Instant,
    pub(crate) budget: std::time::Duration,
    pub(crate) referrer: Arc<SubresourceReferrer>,
    pub(crate) loader: Arc<ResourceLoader>,
    pub(crate) image_manager: Arc<ImageManager>,
    pub(crate) nav: rustkit_image::DecodeNav,
    pub(crate) inspector: Arc<Inspector>,
    pub(crate) initiator: &'static str,
}

impl Engine {


    /// Whether a `<style>` or `<link>` found in the tree is one the page
    /// has. With scripting on, the contents of `<noscript>` are text (HTML
    /// 13.2.6.4.4, 13.2.6.4.7) and so hold no sheet; our parser builds the
    /// elements regardless, so the collectors leave them out here. Google's
    /// results page hides everything from such a sheet.
    pub(crate) fn sheet_element_counts(&self, element: &Rc<Node>) -> bool {
        sheet_element_counts(self.config.javascript_enabled, element)
    }

    /// The document's `<style>` sheets for `view` (see the ctx's).
    pub(crate) fn inline_sheets(&self, document: &Document, view: Option<EngineViewId>) -> Vec<Rc<Stylesheet>> {
        let lay = view.and_then(|id| self.views.get(&id)).map(|v| &*v.lay);
        self.lctx
            .inline_sheets(document, lay, self.config.javascript_enabled)
            .into_iter()
            .map(|(_, sheet)| sheet)
            .collect()
    }

    /// The document's `<style>` sheets, as copies a test may change. The
    /// engine itself goes through `inline_sheets`.
    #[cfg(test)]
    pub(crate) fn extract_stylesheets(&self, document: &Document) -> Vec<Stylesheet> {
        self.inline_sheets(document, self.lctx.building_id())
            .into_iter()
            .map(Rc::unwrap_or_clone)
            .collect()
    }

}

impl layout_ctx::LayoutCtx {
    /// The parsed sheet of each `<style>` element the document has, with
    /// the element, in tree order, less those script disabled. Parsing is a
    /// function of the text alone (no base URL; a `media` attribute is
    /// folded into the text by `style_sheet_text`), so a sheet whose
    /// text `view`'s cache has seen is taken from it instead of parsed
    /// again (`RUSTKIT_SHEET_CACHE`). A cached sheet is shared with the
    /// cache: callers that change it take a copy (`Rc::unwrap_or_clone`).
    pub(crate) fn inline_sheets(
        &self,
        document: &Document,
        lay: Option<&layout_ctx::ViewLayout>,
        javascript_enabled: bool,
    ) -> Vec<(NodeId, Rc<Stylesheet>)> {
        let mut texts = Vec::new();
        for style_el in document.get_elements_by_tag_name("style") {
            if !sheet_element_counts(javascript_enabled, &style_el) || !style_el.has_css_type() {
                continue;
            }
            // `sheet.disabled = true` from script (CH2.E17).
            if document.sheet_waits_for_parser(style_el.id) || document.style_sheet_disabled(&style_el) {
                continue;
            }
            let css_text = rustkit_dom::style_element_text(&style_el);
            if !css_text.is_empty() {
                texts.push((style_el.id, style_sheet_text(&style_el, css_text)));
            }
        }

        if !sheet_cache_enabled() {
            return texts
                .iter()
                .filter_map(|(owner, text)| parse_style_sheet(text).map(|sheet| (*owner, Rc::new(sheet))))
                .collect();
        }
        let lookup = |cache: &mut SheetCache| {
            let sheets = texts
                .into_iter()
                .filter_map(|(owner, text)| cache.get_or_parse(text).map(|sheet| (owner, sheet)))
                .collect();
            cache.end_lookup();
            sheets
        };
        match lay {
            Some(lay) => lookup(&mut lay.sheet_cache.borrow_mut()),
            None => ADHOC_SHEET_CACHE.with(|cache| lookup(&mut cache.borrow_mut())),
        }
    }

    /// The `<style>` sheets the building view's sheet cache (or the ad-hoc
    /// one) parsed since the last build asked.
    pub(crate) fn take_sheets_parsed(&self) -> usize {
        self.with_building_lay(|lay| lay.sheet_cache.borrow_mut().take_parsed())
            .unwrap_or_else(|| ADHOC_SHEET_CACHE.with(|cache| cache.borrow_mut().take_parsed()))
    }
}

/// The CSS text a `<style>` element contributes: `css_text`, inside
/// `@media <list> { ... }` when the element has a `media` attribute
/// (HTML 4.2.6: the sheet applies only where the list matches). The list is
/// serialized first, so a query Chrome rejects (`foo bar`) becomes
/// `not all` and matches nothing; an empty list applies everywhere. The
/// engine has no `@import`, so wrapping the text changes nothing else, and
/// the wrapped rules carry the list as their outermost `@media` condition,
/// which the cascade re-evaluates on every resize.
pub(crate) fn style_sheet_text(element: &Node, css_text: String) -> String {
    let media = match &element.node_type {
        NodeType::Element { attributes, .. } => attributes.get("media"),
        _ => None,
    };
    let list = media.map(|m| rustkit_css::media_query_list_serialize(m)).unwrap_or_default();
    if list.is_empty() {
        css_text
    } else {
        let css_text = drop_brace_broken_statements(&css_text);
        format!("@media {list} {{\n{css_text}\n}}")
    }
}

/// `css_text` less each top-level statement whose prelude holds a stray
/// `}`. At the top level of a sheet that `}` is part of the statement's
/// prelude, which then fails, so dropping the statement changes nothing
/// there (CSS Syntax 3 "consume a qualified rule" / "consume an at-rule";
/// Chromium drops it). Inside `@media <list> { ... }` the same `}` would
/// close the wrapper and every rule after it would apply wherever the list
/// does not match, so [`style_sheet_text`] drops the statement before
/// wrapping. A qualified rule runs to the end of its `{}` block, an at-rule
/// to its `;` or block; comments, strings, escapes and `()`/`[]` blocks are
/// skipped, as the tokenizer does. Only ASCII bytes are compared, so every
/// cut is on a char boundary.
pub(crate) fn drop_brace_broken_statements(css_text: &str) -> std::borrow::Cow<'_, str> {
    let b = css_text.as_bytes();
    let mut cuts: Vec<(usize, usize)> = Vec::new();
    let mut closers: Vec<u8> = Vec::new();
    // The current top-level statement: where it starts, whether it is an
    // at-rule, and whether its prelude met a stray `}`.
    let mut start: Option<usize> = None;
    let mut at_rule = false;
    let mut broken = false;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'/' && b.get(i + 1) == Some(&b'*') {
            i = css_text[i + 2..].find("*/").map_or(b.len(), |n| i + 2 + n + 2);
            continue;
        }
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if closers.is_empty() && start.is_none() {
            start = Some(i);
            at_rule = c == b'@';
            broken = false;
        }
        let mut end = None;
        match c {
            b'\\' => {
                i += 2;
                continue;
            }
            b'"' | b'\'' => {
                i += 1;
                while i < b.len() && b[i] != c && b[i] != b'\n' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
                continue;
            }
            b'{' => closers.push(b'}'),
            b'(' => closers.push(b')'),
            b'[' => closers.push(b']'),
            _ if closers.last() == Some(&c) => {
                closers.pop();
                if c == b'}' && closers.is_empty() {
                    end = Some(i + 1);
                }
            }
            b'}' if closers.is_empty() => broken = true,
            b';' if closers.is_empty() && at_rule => end = Some(i + 1),
            _ => {}
        }
        if let Some(end) = end {
            if broken {
                cuts.push((start.unwrap_or(end), end));
            }
            start = None;
        }
        i += 1;
    }
    if broken {
        if let Some(start) = start {
            cuts.push((start, b.len()));
        }
    }
    if cuts.is_empty() {
        return std::borrow::Cow::Borrowed(css_text);
    }
    let mut out = String::with_capacity(css_text.len());
    let mut at = 0;
    for (from, to) in cuts {
        out.push_str(&css_text[at..from]);
        at = to;
    }
    out.push_str(&css_text[at..]);
    std::borrow::Cow::Owned(out)
}

/// [`Engine::sheet_element_counts`] for a given scripting setting.
pub(crate) fn sheet_element_counts(javascript_enabled: bool, element: &Rc<Node>) -> bool {
    if !javascript_enabled {
        return true;
    }
    let mut ancestor = element.parent();
    while let Some(node) = ancestor {
        if node.tag_name().is_some_and(|tag| tag.eq_ignore_ascii_case("noscript")) {
            return false;
        }
        ancestor = node.parent();
    }
    true
}

/// Track markup sheets during the existing script traversal. Script
/// positions are the original feed indices, before defer/async scheduling.
pub(crate) fn record_parser_sheet(order: &mut rustkit_dom::ParserSheets, node: &Node, scripts_before: usize) {
    if scripts_before == 0 {
        return;
    }
    let Some(tag) = node.tag_name() else { return };
    // Even a disabled or alternate link can appear in the CSSOM.
    if tag.eq_ignore_ascii_case("style")
        || (tag.eq_ignore_ascii_case("link")
            && node.get_attribute("rel").is_some_and(|rel| {
                rel.split_ascii_whitespace().any(|token| token.eq_ignore_ascii_case("stylesheet"))
            }))
    {
        order.record(node.id, scripts_before);
    }
}

/// Use the same eligibility test at discovery and at a synchronous layout
/// read. The latter can happen before the next live turn updates sheet_links.
/// Alternate style sets are not selected by default.
pub(crate) fn stylesheet_href(link: &Node) -> Option<&str> {
    let mut stylesheet = false;
    for token in link.get_attribute("rel")?.split_ascii_whitespace() {
        if token.eq_ignore_ascii_case("alternate") {
            return None;
        }
        stylesheet |= token.eq_ignore_ascii_case("stylesheet");
    }
    if !stylesheet || link.get_attribute("disabled").is_some() {
        return None;
    }
    link.get_attribute("href").filter(|href| !href.trim().is_empty())
}

/// The style preloads whose fetches also deliver link events.
pub(crate) fn style_preload_href(link: &Node) -> Option<&str> {
    let preload = link.get_attribute("rel")?.split_ascii_whitespace().any(|t| t.eq_ignore_ascii_case("preload"));
    if !preload || !link.get_attribute("as")?.trim().eq_ignore_ascii_case("style") {
        return None;
    }
    link.get_attribute("href")
}

impl Engine {

    /// The URLs of the document's stylesheet links, in document order.
    pub(crate) fn discover_external_stylesheets(
        &self,
        document: &Document,
        base_url: Option<&Url>,
    ) -> Vec<Url> {
        self.discover_stylesheet_links(document, base_url)
            .into_iter()
            .map(|link| link.url)
            .collect()
    }

    /// YAHOO-Y1: the document's `<link rel=preload as=style href>` elements
    /// (React 19 and Next.js preload a route's CSS and wait for its `load`).
    /// Other `as` values are not fetched here: their loaders keep their own
    /// caches, and a fetch only for the event would download twice.
    pub(crate) fn discover_style_preloads(&self, document: &Document, base_url: Option<&Url>) -> Vec<SheetLink> {
        let mut links = Vec::new();
        for link_el in document.get_elements_by_tag_name("link") {
            if !self.sheet_element_counts(&link_el) {
                continue;
            }
            let Some(href) = style_preload_href(&link_el) else { continue };
            let resolved = match base_url {
                Some(base) => base.join(href).ok(),
                None => Url::parse(href).ok(),
            };
            if let Some(url) = resolved {
                links.push(SheetLink { owner: link_el.id, url });
            }
        }
        links
    }

    /// The document's `<link rel=stylesheet href>` elements in document
    /// order, each with its resolved URL and serialized `media` list. A
    /// link with a `disabled` attribute is left out: HTML does not obtain
    /// its resource, and Chromium neither fetches nor applies it.
    pub(crate) fn discover_stylesheet_links(&self, document: &Document, base_url: Option<&Url>) -> Vec<SheetLink> {
        let mut links = Vec::new();

        for link_el in document.get_elements_by_tag_name("link") {
            if !self.sheet_element_counts(&link_el) {
                continue;
            }
            let Some(href) = stylesheet_href(&link_el) else { continue };
            let resolved = match base_url {
                Some(base) => base.join(href).ok(),
                None => Url::parse(href).ok(),
            };
            if let Some(url) = resolved {
                debug!(url = %url_for_log(&url), "Discovered external stylesheet");
                links.push(SheetLink { owner: link_el.id, url });
            }
        }

        links
    }

    /// Discover images from <img> elements.
    /// The image an `<img>` loads and its density (E54b): its `<picture>` sources, `srcset`,
    /// `sizes`, then `src`, as `image_source::select_source` decides for this viewport and DPR.
    pub(crate) fn pick_image_source(
        node: &Node,
        attributes: &rustkit_dom::AttrMap,
        env: &image_source::Env,
    ) -> Option<image_source::Pick> {
        // The `<source>` elements before the `<img>` in its `<picture>`.
        let mut owned: Vec<(Option<String>, Option<String>, Option<String>, Option<String>)> = Vec::new();
        if let Some(parent) = node.parent() {
            if parent.tag_name().is_some_and(|t| t.eq_ignore_ascii_case("picture")) {
                for child in parent.children() {
                    if child.id.raw() == node.id.raw() {
                        break;
                    }
                    if child.tag_name().is_some_and(|t| t.eq_ignore_ascii_case("source")) {
                        owned.push((
                            child.get_attribute("srcset").map(str::to_string),
                            child.get_attribute("sizes").map(str::to_string),
                            child.get_attribute("media").map(str::to_string),
                            child.get_attribute("type").map(str::to_string),
                        ));
                    }
                }
            }
        }
        let sources: Vec<image_source::SourceAttrs<'_>> = owned
            .iter()
            .map(|(srcset, sizes, media, mime)| image_source::SourceAttrs {
                srcset: srcset.as_deref(),
                sizes: sizes.as_deref(),
                media: media.as_deref(),
                mime: mime.as_deref(),
                src: None,
            })
            .collect();
        let img = image_source::SourceAttrs {
            srcset: attributes.get("srcset").map(String::as_str),
            sizes: attributes.get("sizes").map(String::as_str),
            media: None,
            mime: None,
            src: attributes.get("src").map(String::as_str),
        };
        image_source::select_source(&img, &sources, env)
    }

    /// The viewport and DPR an image source is selected for in `view`.
    #[cfg(test)]
    pub(crate) fn image_env(&self, viewport: Option<(f32, f32)>) -> image_source::Env {
        image_env_of(&self.config, viewport)
    }

}

impl Engine {

    #[cfg(test)]
    pub(crate) fn discover_images(&self, document: &Document, base_url: Option<&Url>) -> Vec<(String, Url)> {
        Self::img_elements(document, base_url, &self.image_env(None))
            .into_iter()
            .map(|(_, src, url)| (src, url))
            .collect()
    }

    /// The `poster` of every `<video>` that names one: a video with no media is sized by it.
    pub(crate) fn video_posters(document: &Document, base_url: Option<&Url>) -> Vec<(String, Url)> {
        let mut posters = Vec::new();
        for video in document.get_elements_by_tag_name_shadow_including("video") {
            let NodeType::Element { attributes, .. } = &video.node_type else { continue };
            posters.extend(Self::video_poster_target(attributes, base_url));
        }
        posters
    }

    /// The poster a `<video>` names, as written and resolved against `base`: the one resolver the fetch
    /// ([`Self::video_posters`]) and the layout of the box share, so they cannot look up different URLs.
    pub(crate) fn video_poster_target(attributes: &rustkit_dom::AttrMap, base: Option<&Url>) -> Option<(String, Url)> {
        let src = attributes.get("poster").map(|p| p.trim()).filter(|p| !p.is_empty())?;
        let resolved = match base {
            Some(base) => base.join(src).ok(),
            None => Url::parse(src).ok(),
        };
        resolved.map(|url| (src.to_string(), url))
    }

    /// Every `<img>` that names an image: its raw NodeId, the source as
    /// written, and that resolved.
    pub(crate) fn img_elements(document: &Document, base_url: Option<&Url>, env: &image_source::Env) -> Vec<(usize, String, Url)> {
        let mut images = Vec::new();

        // Find all <img> elements, shadow trees included
        let img_elements = document.get_elements_by_tag_name_shadow_including("img");

        for img_el in img_elements {
            if let NodeType::Element { attributes, .. } = &img_el.node_type {
                // srcset wins when present (that is the point of it); src is
                // the fallback and is often a placeholder on srcset pages.
                let chosen = Self::pick_image_source(&img_el, attributes, env).map(|p| p.url);

                if let Some(src) = chosen {
                    // Resolve relative URL
                    let resolved = if let Some(base) = base_url {
                        base.join(&src).ok()
                    } else {
                        Url::parse(&src).ok()
                    };

                    if let Some(url) = resolved {
                        images.push((img_el.id.raw(), src.clone(), url));
                    }
                }
            }
        }

        images
    }

    /// Load external stylesheets asynchronously.
    pub async fn load_external_stylesheets(
        &mut self,
        id: EngineViewId,
    ) -> Result<Vec<Stylesheet>, EngineError> {
        let (links, fetched, _late) = self.load_external_stylesheets_slotted(id).await?;
        Ok(link_sheets(&links, &fetched).1)
    }

    /// The document's stylesheet links, the sheets that arrived within the
    /// subresource budget (by URL: a URL two links name is fetched once),
    /// and the fetches still out at the budget, which keep going (Z row S6:
    /// they used to be dropped, and a page whose sheets came late stayed
    /// unstyled).
    pub(crate) async fn load_external_stylesheets_slotted(
        &mut self,
        id: EngineViewId,
    ) -> Result<LoadedSheets, EngineError> {
        let view = self.views.get(&id).ok_or(EngineError::ViewNotFound(id))?;

        let Some(document) = &view.document else {
            return Ok((Vec::new(), std::collections::HashMap::new(), Vec::new()));
        };

        let base_url = view.base_url();
        let base_url = base_url.as_ref();
        let links = self.discover_stylesheet_links(document.as_ref(), base_url);
        let mut seen: std::collections::HashSet<Url> = std::collections::HashSet::new();
        let urls: Vec<Url> = links
            .iter()
            .filter(|link| seen.insert(link.url.clone()))
            .map(|link| link.url.clone())
            .collect();

        // link_sheets reconstructs the cascade from the links in document order.
        // Refill a network slot as soon as any sheet completes.
        use futures::stream::StreamExt;
        const MAX_CONCURRENT_CSS_LOADS: usize = 6;

        let deadline = self.subresource_deadline();
        let referrer = self.subresource_referrer(id);
        let fetches = urls
            .into_iter()
            .map(|url| {
                let mut fetch: script_net::LiveFuture<Option<Stylesheet>> = Box::pin(Self::fetch_stylesheet(
                    self.loader.clone(),
                    view.inspector.clone(),
                    referrer.get_for(url.clone(), RequestDestination::Style),
                    url.clone(),
                    deadline,
                    base_url.cloned(),
                ));
                async move {
                    match tokio::time::timeout_at(deadline, &mut fetch).await {
                        Ok(sheet) => (url, Ok(sheet)),
                        Err(_) => {
                            warn!(url = %url_for_log(&url), "Stylesheet over the subresource budget; it is applied when it arrives");
                            (url, Err(fetch))
                        }
                    }
                }
            });
        let fetched: Vec<_> = futures::stream::iter(fetches)
            .buffer_unordered(MAX_CONCURRENT_CSS_LOADS)
            .collect()
            .await;
        let mut sheets = std::collections::HashMap::new();
        let mut late = Vec::new();
        for (url, outcome) in fetched {
            match outcome {
                Ok(sheet) => {
                    sheets.insert(url, sheet);
                }
                Err(fetch) => late.push(Box::pin(async move { (url, fetch.await) })
                    as script_net::LiveFuture<(Url, Option<Stylesheet>)>),
            }
        }
        // What the live loop must not request again (CH2.E20).
        if let Some(view) = self.views.get_mut(&id) {
            view.sheet_urls_seen = seen;
        }
        Ok((links, sheets, late))
    }

    /// YAHOO-Y1: fire `load` or `error` at every stylesheet link of view
    /// `id` whose URL has an outcome in `fetched_sheets` and that has not
    /// fired for that URL: a sheet that arrived, one the document already
    /// had (another link's, or the load's), or a fetch that failed. The
    /// listeners are the turn's script, as image listeners are. Returns
    /// whether what they wrote was laid out.
    ///
    /// Declared divergence: a link the markup had fires on the first live
    /// turn, after the window's `load`; Chrome fires it before.
    pub(crate) fn fire_sheet_link_events(&mut self, id: EngineViewId) -> bool {
        let Some(view) = self.views.get_mut(&id) else { return false };
        let due: Vec<(NodeId, Url, bool)> = view
            .sheet_links
            .iter()
            .chain(view.style_preloads.iter())
            .filter(|link| view.sheet_link_events.get(&link.owner) != Some(&link.url))
            .filter_map(|link| {
                let outcome = view.fetched_sheets.get(&link.url)?;
                Some((link.owner, link.url.clone(), outcome.is_some()))
            })
            .collect();
        if due.is_empty() {
            return false;
        }
        let (Some(bindings), Some(document)) = (view.doc.bindings.as_ref().filter(|_| !view.doc.script_retired), view.doc.document.as_ref()) else {
            return false;
        };
        // A link counts as fired once its event went out, so one is never
        // marked without an event: a listener turn that panics ends this
        // turn's events (as for images), and the links after it fire on the
        // next turn. Marking them all first left those links silent for
        // good, the hang this exists to end (#1661 R1 hazard 1).
        let mut fired = 0;
        for (owner, url, loaded) in &due {
            // A preceding listener can detach or repoint this link, or change
            // the document's base URL. Only dispatch the resource it still
            // names. A link that is also a preload occurs twice in `due`.
            if view.doc.sheet_link_events.get(owner) == Some(url) || !Self::node_connected(document, owner.raw()) {
                continue;
            }
            let Some(link) = document.get_node(*owner) else { continue };
            if !sheet_element_counts(self.config.javascript_enabled, &link) {
                continue;
            }
            let Some(href) = stylesheet_href(&link).or_else(|| style_preload_href(&link)) else { continue };
            let current = match view.base_url() {
                Some(base) => base.join(href).ok(),
                None => Url::parse(href).ok(),
            };
            if current.as_ref() != Some(url) {
                continue;
            }
            let event = if *loaded { "load" } else { "error" };
            let (caught, _) = with_script_js(bindings, || {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let sent = bindings.fire_script_event(owner.raw(), event);
                    #[cfg(test)]
                    link_event_tests_hook::after_dispatch();
                    sent
                }))
            });
            view.doc.sheet_link_events.insert(*owner, url.clone());
            fired += 1;
            if caught.is_err() {
                warn!(?id, "A stylesheet link listener's turn panicked; the view's script is retired");
                view.doc.script_retired = true;
                break;
            }
        }
        debug!(?id, count = fired, skipped = due.len() - fired, "Fired load/error at stylesheet links");
        match self.flush_script_dom_writes(id, Some(RelayoutCause::Other("link_event"))) {
            Ok(wrote) => wrote,
            Err(e) => {
                debug!(?id, error = %e, "relayout after stylesheet link listeners failed");
                false
            }
        }
    }

    /// Bring `sheet_links` up to date with the document's stylesheet links
    /// (CH2.E20): the links its scripts inserted, moved, re-pointed or
    /// removed since the load looked (until this row a lazily added `<link
    /// rel=stylesheet>` was never requested and its rules never applied).
    /// A URL this document has not requested is fetched and lands through
    /// `live_sheets`, like a late load sheet (S6); a URL it has is reused,
    /// so a second link to a sheet costs no fetch. Returns whether the
    /// sheets the cascade sees changed (a link with a fetched sheet moved,
    /// went, or came back), in which case `external_stylesheets` is rebuilt
    /// in document order and the caller restyles.
    pub(crate) fn sync_stylesheet_links(&mut self, id: EngineViewId) -> bool {
        let deadline = self.subresource_deadline();
        let referrer = self.subresource_referrer(id);
        let loader = self.loader.clone();
        let Some(view) = self.views.get(&id) else {
            return false;
        };
        let generation = view.frame_generation;
        let links = match &view.document {
            Some(document) => self.discover_stylesheet_links(document.as_ref(), view.base_url().as_ref()),
            None => Vec::new(),
        };
        let preloads = match &view.document {
            Some(document) => self.discover_style_preloads(document.as_ref(), view.base_url().as_ref()),
            None => Vec::new(),
        };
        let inspector = view.inspector.clone();
        let page = view.url.clone();
        let Some(view) = self.views.get_mut(&id) else {
            return false;
        };
        view.sheets_checked_for = Some(generation);
        for link in links.iter().chain(preloads.iter()) {
            let url = &link.url;
            if !view.sheet_urls_seen.insert(url.clone()) {
                continue;
            }
            info!(url = %url_for_log(url), "Fetching a stylesheet a script inserted");
            let fetch = Self::fetch_stylesheet(
                loader.clone(),
                inspector.clone(),
                referrer.get_for(url.clone(), RequestDestination::Style),
                url.clone(),
                deadline,
                page.clone(),
            );
            let url = url.clone();
            view.live_sheets.push(Box::pin(async move { (url, fetch.await) }));
        }
        view.style_preloads = preloads;
        // A move past an inline sheet (or a remove and reinsert) can
        // keep the same link list but still needs a fresh association.
        let reconnect = view.document.as_ref().is_some_and(|doc| {
            links.iter().any(|link| doc.get_node(link.owner).is_some_and(|node| doc.link_sheet_needs_refresh(&node)))
        });
        if !reconnect && links == view.sheet_links {
            return false;
        }
        // New links restyle when their sheets land. Media changes already
        // took effect in the build triggered by the DOM change itself.
        let effective = |links: &[SheetLink], fetched: &std::collections::HashMap<Url, Option<Stylesheet>>| {
            links
                .iter()
                .filter(|link| fetched.get(&link.url).is_some_and(Option::is_some))
                .cloned()
                .collect::<Vec<SheetLink>>()
        };
        let before = effective(&view.sheet_links, &view.fetched_sheets);
        view.sheet_links = links;
        if !reconnect && effective(&view.sheet_links, &view.fetched_sheets) == before {
            return false;
        }
        view.rebuild_link_sheets();
        true
    }

    /// Fetch and parse one external stylesheet. Owns what it uses, so a
    /// fetch still out at the load's budget can finish on a live turn.
    /// `page`: the document's URL. A sheet that came from its origin, every
    /// redirect hop included, or from a `data:` URL, keeps its text for the CSSOM
    /// (`Stylesheet::cssom_text`); another origin's does not, as no CORS
    /// request is made for it (CSSOM §6.1 origin-clean flag).
    pub(crate) async fn fetch_stylesheet(
        loader: Arc<ResourceLoader>,
        inspector: Arc<Inspector>,
        request: Request,
        url: Url,
        deadline: tokio::time::Instant,
        page: Option<Url>,
    ) -> Option<Stylesheet> {
        info!(url = %url_for_log(&url), "Loading external stylesheet");
        // A sheet still loading at the deadline is recorded over budget.
        let guard = inspector
            .begin_request(&url, "GET", ResourceType::Stylesheet, Some("parser"))
            .map(|g| g.over_budget_at(deadline, "subresource budget spent"));
        match loader.fetch(request).await {
            Ok(response) => {
                let received = guard.map(|g| g.received(&response));
                let same_origin = |u: &Url| page.as_ref().is_some_and(|p| p.origin() == u.origin());
                // A `data:` fetch with no redirect is a basic response, so
                // origin-clean though its origin is opaque (#1687 R1 nit 1).
                let data = response.url.scheme() == "data" && response.redirect_chain.is_empty();
                let origin_clean = data
                    || (same_origin(&response.url) && response.redirect_chain.iter().all(|(hop, _)| same_origin(hop)));
                if response.ok() {
                    let text = response.text().await;
                    if let Some(received) = received {
                        match &text {
                            Ok(css_text) => received.read(css_text.len()),
                            Err(_) => received.fail(FailureStage::Decode, "body is not UTF-8"),
                        }
                    }
                    match text {
                        Ok(css_text) => match {
                            let _style = wgate::bucket(wgate::HoldBucket::Style);
                            Stylesheet::parse(&absolutize_css_urls(&css_text, &url))
                        } {
                            Ok(mut stylesheet) => {
                                debug!(rules = stylesheet.rules.len(), url = %url_for_log(&url), "Parsed external stylesheet");
                                if origin_clean {
                                    stylesheet.cssom_text = Some(Arc::from(css_text.as_str()));
                                }
                                Some(stylesheet)
                            }
                            Err(e) => {
                                warn!(?e, url = %url_for_log(&url), "Failed to parse external stylesheet");
                                None
                            }
                        },
                        Err(e) => {
                            warn!(?e, url = %url_for_log(&url), "Failed to read stylesheet body");
                            None
                        }
                    }
                } else {
                    if let Some(received) = received {
                        received.unread();
                    }
                    warn!(status = %response.status, url = %url_for_log(&url), "Failed to fetch stylesheet");
                    None
                }
            }
            Err(e) => {
                inspector::fail_net(guard, &e);
                warn!(?e, url = %url_for_log(&url), "Failed to fetch stylesheet");
                None
            }
        }
    }

    /// The http(s) `url()` background images the view's display list paints.
    ///
    /// Only `<img>` was ever fetched: a CSS background image reached the
    /// display list and waited for a cache entry that nothing made (a
    /// `data:` url is decoded at upload, so those did paint). The display
    /// list is the right place to look: its urls are already absolute, and
    /// a box that is not rendered (`display: none`) has no command, as
    /// Chrome fetches no background for it. An SVG one is fetched into the
    /// SVG cache like an `<img>` and painted by [`svg_background_commands`].
    pub(crate) fn discover_background_images(display_list: Option<&DisplayList>) -> Vec<(String, Url)> {
        let mut seen = std::collections::HashSet::new();
        let mut images = Vec::new();
        for cmd in display_list.into_iter().flat_map(|dl| dl.commands.walk()) {
            // A mask image (`MaskedColor`) is fetched like a background.
            let (rustkit_layout::DisplayCommand::BackgroundImage { url, .. }
            | rustkit_layout::DisplayCommand::MaskedColor { url, .. }) = cmd
            else {
                continue;
            };
            if !seen.insert(url.as_str()) {
                continue;
            }
            let Ok(parsed) = Url::parse(url) else {
                continue;
            };
            if !matches!(parsed.scheme(), "http" | "https") {
                continue;
            }
            debug!(url = %parsed, "Discovered background image");
            images.push((url.clone(), parsed));
        }
        images
    }

    /// Load images asynchronously and store in cache.
    pub async fn load_images(&mut self, id: EngineViewId) -> Result<usize, EngineError> {
        self.load_images_pass(id, false).await
    }

    /// The image pass after page scripts: fetch what the scripts added (an
    /// appended `<img>`, a background a class change turned on) and nothing
    /// else. A full `load_images` here would count every cached image as
    /// loaded, so every scripted page would lay out once more, and would
    /// give each image that already failed or timed out a second budget.
    /// Returns how many new images arrived.
    pub(crate) async fn load_images_added_by_scripts(&mut self, id: EngineViewId) -> Result<usize, EngineError> {
        self.load_images_pass(id, true).await
    }

    /// The load's image pass with safe point (b) (LAT15): while the images
    /// arrive the engine is lent to `serve` once a frame. The fetch is one
    /// future, pinned for the whole wait, raced with each frame's tick; a
    /// tick never starts it again. `None`: the navigation was cancelled.
    pub(crate) async fn load_images_serving(
        &mut self,
        id: EngineViewId,
        watch: &NavWatch,
        serve: &mut Option<&mut ServeFn<'_>>,
    ) -> Option<Result<usize, EngineError>> {
        let plan = match self.plan_image_loads(id, false) {
            Ok(Some(plan)) => plan,
            Ok(None) => return Some(Ok(0)),
            Err(e) => return Some(Err(e)),
        };
        let until = plan.wait_until;
        let mut fetch = std::pin::pin!(Self::collect_images_until(Self::start_planned_images(plan), until));
        loop {
            let tick = std::pin::pin!(tokio::time::sleep(std::time::Duration::from_millis(LIVE_FRAME_MS)));
            let raced = futures::future::select(fetch.as_mut(), tick);
            match nav_cancel::unless_cancelled(Some(watch), raced).await? {
                futures::future::Either::Left(((fetched, late), _)) => {
                    self.keep_late_images(id, late);
                    return Some(Ok(self.keep_fetched_images(id, fetched)));
                }
                futures::future::Either::Right(((), _)) => self.safe_point(id, watch, serve).await,
            }
        }
    }

    pub(crate) async fn load_images_pass(&mut self, id: EngineViewId, only_new: bool) -> Result<usize, EngineError> {
        let Some(plan) = self.plan_image_loads(id, only_new)? else {
            return Ok(0);
        };
        let until = plan.wait_until;
        let (fetched, late) = Self::collect_images_until(Self::start_planned_images(plan), until).await;
        self.keep_late_images(id, late);
        Ok(self.keep_fetched_images(id, fetched))
    }

    /// The first part of an image pass, which waits for nothing: find the
    /// images the document shows, record them as attempted, and sort out
    /// what there is to fetch. `None`: the view has no document.
    pub(crate) fn plan_image_loads(&mut self, id: EngineViewId, only_new: bool) -> Result<Option<ImagePlan>, EngineError> {
        let view = self.views.get(&id).ok_or(EngineError::ViewNotFound(id))?;

        let Some(document) = &view.document else {
            return Ok(None);
        };

        let base_url = view.base_url();
        let base_url = base_url.as_ref();
        let env = image_env_of(&self.config, self.view_viewport(id));
        let mut elements = Self::img_elements(document.as_ref(), base_url, &env);
        // The URLs the document itself shows, when an `<img>` outside it
        // asks for one too (E54): what only such an element asks for is
        // fetched, and no layout follows its arrival.
        let detached = Self::detached_img_elements(document.as_ref(), base_url, &view.lay.loaded_images.borrow().detached, &elements, &env);
        let shown: std::collections::HashSet<Url> = match detached.is_empty() {
            true => Default::default(),
            false => elements.iter().map(|(_, _, url)| url.clone()).collect(),
        };
        let mut offscreen: std::collections::HashSet<Url> =
            detached.iter().map(|(_, _, url)| url.clone()).filter(|url| !shown.contains(url)).collect();
        elements.extend(detached);
        if !view.stopped_images.is_empty() {
            elements.retain(|(node, _, _)| !view.stopped_images.contains(node));
        }
        // An `<img>` showing a loaded image it has not heard `load` for
        // (E54): events are due. One that has heard costs a map lookup.
        {
            let mut loaded = view.lay.loaded_images.borrow_mut();
            if !loaded.due {
                let failed = view.lay.failed_images.borrow();
                loaded.due = elements.iter().any(|(node, _, url)| {
                    loaded.heard.get(node) != Some(&layout_ctx::LoadedImages::key(url.as_str()))
                        && !failed.urls.contains(url.as_str())
                        && (self.lctx.image_manager.is_cached(url) || self.lctx.svg_cache.borrow().contains_key(url.as_str()))
                });
            }
        }
        // IMG-EMPTY-SRC: an `<img>` whose `src` names nothing and has not
        // heard `error` for it: events are due.
        {
            let nothing = Self::img_naming_nothing(document.as_ref(), base_url, &view.lay.loaded_images.borrow().detached, &env);
            let mut failed = view.lay.failed_images.borrow_mut();
            if nothing.iter().any(|node| !failed.nothing_heard.contains(node)) {
                failed.due = true;
            }
        }
        // The `<img>` elements asking for a URL that has failed: who is
        // owed an `error` (LAT9-r1). Nothing is collected on a page with
        // no failed image.
        let wants_failed: Vec<(usize, String)> = {
            let failed = view.lay.failed_images.borrow();
            match failed.urls.is_empty() {
                true => Vec::new(),
                false => elements
                    .iter()
                    .filter(|(_, _, url)| failed.urls.contains(url.as_str()))
                    .map(|(node, _, url)| (*node, url.to_string()))
                    .collect(),
            }
        };
        let mut images: Vec<(String, Url)> = elements
            .into_iter()
            .map(|(_, src, url)| {
                debug!(%url, "Discovered image");
                (src, url)
            })
            .collect();
        let backgrounds = Self::discover_background_images(view.display_list.as_deref());
        let css_urls = match view.inspector.is_active() {
            true => backgrounds.iter().map(|(_, url)| url.clone()).collect(),
            false => std::collections::HashSet::new(),
        };
        let inspector = view.inspector.clone();
        for (_, url) in &backgrounds {
            offscreen.remove(url);
        }
        images.extend(backgrounds);
        images.extend(Self::video_posters(document.as_ref(), base_url));
        if only_new {
            images.retain(|(_, url)| !view.images_attempted.contains(url));
        }
        let discovered: Vec<Url> = images.iter().map(|(_, url)| url.clone()).collect();
        if let Some(view) = self.views.get_mut(&id) {
            // A full pass starts the record over: it is the first thing a
            // navigation's subresource load does with the new document.
            if !only_new {
                view.images_attempted.clear();
            }
            view.images_attempted.extend(discovered);
        }

        let image_manager = self.lctx.image_manager.clone();

        let mut pending = Vec::new();
        let mut svg_urls = Vec::new();
        let mut loaded = 0;
        let mut requested = std::collections::HashSet::new();
        for (_src, url) in images {
            if image_manager.is_cached(&url) || self.lctx.svg_cache.borrow().contains_key(url.as_str()) {
                debug!(%url, "Image already cached");
                // The layout that found a script-added image already drew
                // it from the cache; it is not a reason to lay out again.
                loaded += usize::from(!only_new);
                continue;
            }
            // One request per URL, however many elements show it.
            if !requested.insert(url.clone()) {
                continue;
            }
            // SVG is vector content: ImageManager's raster decode rejects it
            // ("Unknown image format", every Wikipedia logo in the live
            // session). Routed by URL extension here; SVG served from an
            // extensionless URL goes to the raster lane, which hands it
            // back by its `image/svg+xml` type (ImageError::Svg).
            if url.path().to_ascii_lowercase().ends_with(".svg") {
                svg_urls.push(url);
            } else {
                pending.push(url);
            }
        }
        if let Some(view) = self.views.get(&id) {
            // Nor given up on: its elements hear what this request brings.
            let mut loaded = view.lay.loaded_images.borrow_mut();
            if !loaded.gave_up.is_empty() {
                for url in pending.iter().chain(&svg_urls) {
                    loaded.gave_up.remove(url.as_str());
                }
            }
        }
        if let Some(view) = self.views.get(&id) {
            let mut failed = view.lay.failed_images.borrow_mut();
            if !failed.urls.is_empty() {
                // A URL asked for again is in flight again, not failed.
                // If it fails again, its elements hear so again.
                let mut again = false;
                for url in pending.iter().chain(&svg_urls) {
                    again |= failed.urls.remove(url.as_str());
                }
                if again {
                    let layout_ctx::FailedImages { urls, heard, .. } = &mut *failed;
                    heard.retain(|_, url| urls.contains(url));
                }
                // An `<img>` may have been pointed at a URL that already
                // failed, or away from one. Events are due only then: a
                // page that lays out every turn while it holds failed
                // images walks nothing more for them.
                let owed = wants_failed
                    .iter()
                    .filter(|(_, url)| failed.urls.contains(url))
                    .collect::<Vec<_>>();
                if owed.len() != failed.heard.len() || owed.iter().any(|(node, url)| failed.heard.get(node) != Some(url)) {
                    failed.due = true;
                }
            }
        }

        let budget = std::time::Duration::from_millis(self.config.subresource_budget_ms);
        let now = tokio::time::Instant::now();
        Ok(Some(ImagePlan {
            pending,
            svg_urls,
            already_loaded: loaded,
            offscreen,
            budget,
            wait_until: now + budget,
            start_by: now + budget * IMAGE_PASS_START_BUDGETS,
            referrer: self.subresource_referrer(id),
            loader: self.loader.clone(),
            image_manager,
            nav: self.decode_nav(id),
            inspector,
            initiator: if only_new { "script" } else { "parser" },
            css_urls,
        }))
    }

    /// The second part: start every image the plan lists, each its own
    /// future, so a live turn puts in each image as it arrives. It borrows
    /// nothing from the engine.
    ///
    /// LAT9 (a real-window session, 2026-11-09): the pass had one deadline,
    /// set when it was planned, and ran its SVG images before any raster.
    /// One slow SVG spent the clock, and 78 rasters queued behind it failed
    /// on their first poll without a request. Now SVG and raster images
    /// share [`MAX_CONCURRENT_IMAGE_LOADS`] slots, each image's budget
    /// starts when it takes a slot, and the fetch and decode run on the
    /// network runtime, so live turns that hold the page thread for seconds
    /// (the session's ran 1.5 to 4.7 s, with 2 ms of image polling each)
    /// no longer starve them. A `data:` image decodes on the page, as
    /// before; so does every image when the network runtime is off.
    /// MEDIA-AVF M1.2: one live turn of view `id`'s media elements (media.rs): sync
    /// them with the document after a layout or a `load()`, start the fetches that
    /// asks for, take the fetches that landed, poll the AVFoundation probes, and fire
    /// the events that queued, each with the element's state as of it. Step 3: drain
    /// the players' snapshots and pull the videos' frames (`MediaElements::tick_host`).
    /// Returns whether a video's size came in (its box is laid out again) and whether a
    /// video has a new frame (presented with no build).
    /// MSE-M2: each element attached to a MediaSource takes its state (web_mse.js
    /// `__rk.mseStatus`). Returns whether a video's size came.
    pub(crate) fn poll_mse(media: &mut media::MediaElements, bindings: &DomBindings) -> bool {
        let mut resized = false;
        for (node, source, now) in media.mse_attached() {
            // A `load()` script called is ahead of what the MediaSource has still to tell
            // the element (Chrome 148, media_mse_cft148 close: no metadata before `abort`).
            if bindings.media_load_pending(node) {
                continue;
            }
            let status = bindings.mse_status(source, now).ok().flatten();
            resized |= media.mse_status(node, status.as_deref());
        }
        resized
    }

    /// MSE-M2: each attached video shows the frame at its position (decoded, posted for
    /// the next present: [`media::MediaElements::take_mse_posted`]); a MediaSource whose
    /// video failed to decode is told, so it takes no more appends.
    pub(crate) fn show_mse(media: &mut media::MediaElements, bindings: &DomBindings) {
        media.show_mse_frames(|source, t, f| {
            bindings.with_mse_video(source, t, |codec, run, pts| f(codec, run, pts));
        });
        for source in media.take_mse_decode_errors() {
            if let Err(e) = bindings.mse_decode_error(source) {
                debug!(source, error = %e, "MSE decode error not told");
            }
        }
    }

    /// Fire the media events that queued, each with its element's state as of it; a
    /// [`media::MSE_DETACH`] runs its MediaSource's detach in that place instead.
    pub(crate) fn fire_media_events(media: &mut media::MediaElements, bindings: &DomBindings, id: EngineViewId) -> usize {
        let events = media.take_events();
        let mut detaches = media.take_detaches();
        for event in &events {
            if event.kind == media::MSE_DETACH {
                if let Some(source) = detaches.pop_front() {
                    if let Err(e) = bindings.mse_detach(source) {
                        debug!(?id, error = %e, "MediaSource detach failed");
                    }
                }
                continue;
            }
            // MEDIA trace (RUST_LOG=media_trace=debug): every element event with its state.
            debug!(target: "media_trace", node = event.node, kind = event.kind, state = %event.state, "media event");
            if let Err(e) = bindings.fire_media_event(event.node, Some(event.kind), Some(&event.state)) {
                debug!(?id, error = %e, kind = event.kind, "media event failed");
            }
        }
        events.len()
    }

    pub(crate) async fn settle_media(&mut self, id: EngineViewId) -> media::HostTick {
        let none = media::HostTick::default();
        let Some(view) = self.views.get(&id) else { return none };
        let (Some(document), Some(bindings)) = (view.document.clone(), view.live_bindings()) else {
            return none;
        };
        let reload = bindings.take_media_loads();
        // M1.4: script's play / pause / seek / volume / rate calls run first: a play()
        // made before the element's load starts fires `play` before `loadstart`.
        let calls = bindings.take_media_calls();
        let activated = bindings.media_activated();
        let generation = view.frame_generation;
        let clock = self.media_backend.clone();
        let view = self.views.get_mut(&id).expect("checked");
        view.media.set_clock(clock);
        if !calls.is_empty() {
            view.media.apply_calls(calls, activated);
        }
        let Some(view) = self.views.get(&id) else { return none };
        if !reload.is_empty() || view.media.synced_for != Some(generation) {
            // `sync` resolves URLs through the engine: the elements are taken out and put back.
            let mut media = std::mem::take(&mut self.views.get_mut(&id).expect("checked").media);
            // MSE-M2: a blob: URL may name a MediaSource (the bindings keep them).
            let attach = |url: &str| {
                let bindings = self.views.get(&id).and_then(|v| v.live_bindings());
                match bindings.map(|b| b.mse_attach(url)) {
                    Some(Ok(Some(Some(source)))) => media::MseAttach::Attached(source),
                    Some(Ok(Some(None))) => media::MseAttach::Refused,
                    _ => media::MseAttach::NotMse,
                }
            };
            media.sync(
                &document,
                &reload,
                &|raw| self.resolve_resource_url_in(id, raw),
                &media::can_play_type,
                &attach,
            );
            media.synced_for = Some(generation);
            let view = self.views.get_mut(&id).expect("checked");
            view.media = media;
            // A removed element's, or an earlier resource's, requests are dropped (cancelled).
            let mut live = std::mem::take(&mut view.live_media);
            live.retain(|(node, serial, _)| view.media.wants_fetch(*node, *serial));
            view.live_media = live;
            // MEDIA-AVF M1 step 5: a media element with `controls` gets its controls, a
            // user-agent shadow tree (web_media_controls.js), once. The box builder lays
            // it out while the element has the attribute.
            let wanting: Vec<usize> = ["video", "audio"]
                .iter()
                .flat_map(|tag| document.get_elements_by_tag_name(tag))
                .filter(|n| n.get_attribute("controls").is_some() && n.shadow_root().is_none())
                .map(|n| n.id.raw())
                .collect();
            if let Some(bindings) = self.views.get(&id).and_then(|v| v.live_bindings()) {
                for node in wanting {
                    if let Err(e) = bindings.build_media_controls(node) {
                        debug!(?id, error = %e, "media controls build failed");
                    }
                }
            }
        }
        // What the probes wait on, by range.
        let fetches = self.views.get_mut(&id).expect("checked").media.take_fetches();
        if !fetches.is_empty() {
            let referrer = self.subresource_referrer(id);
            let loader = self.loader.clone();
            let cap = media::whole_cap() as usize;
            let started: Vec<(usize, u64, script_net::LiveFuture<media::MediaFetched>)> = fetches
                .into_iter()
                .map(|f| {
                    let range = format!("bytes={}-{}", f.start, f.end - 1);
                    let destination = if f.video {
                        RequestDestination::Video
                    } else {
                        RequestDestination::Audio
                    };
                    let request = referrer.get_for(f.url, destination).header(
                        http::header::RANGE,
                        http::HeaderValue::from_str(&range).expect("ascii"),
                    );
                    let loader = loader.clone();
                    let (node, serial, start) = (f.node, f.serial, f.start);
                    let future = Box::pin(async move {
                        let span = match loader.fetch_capped(request, cap).await {
                            Ok(response) => media::read_span(response, start).await,
                            Err(rustkit_net::NetError::HttpError(rustkit_http::HttpError::BodyTooLarge(_))) => {
                                Err(media::FetchFailed::TooLarge)
                            }
                            Err(_) => Err(media::FetchFailed::NotSupported),
                        };
                        media::MediaFetched { node, serial, span }
                    }) as script_net::LiveFuture<media::MediaFetched>;
                    (node, serial, future)
                })
                .collect();
            if let Some(view) = self.views.get_mut(&id) {
                view.live_media.extend(started);
            }
        }
        let landed = match self.views.get_mut(&id) {
            Some(view) => media::settle_keyed(&mut view.live_media, LIVE_NETWORK_SLICE).await,
            None => return none,
        };
        let backend = self.media_backend.clone();
        let Some(view) = self.views.get_mut(&id) else { return none };
        for fetched in landed {
            view.media.fetched(fetched);
        }
        let mut tick = view.media.tick_host();
        tick.resized |= view.media.poll(backend.as_ref());
        if let Some(bindings) = view.doc.bindings.as_ref().filter(|_| !view.doc.script_retired) {
            tick.resized |= Self::poll_mse(&mut view.doc.media, bindings);
            view.doc.media.play_mse(|| bindings.clock_now_ms() / 1000.0);
            view.doc.media.feed_mse_audio(|id, from, to, f| {
                bindings.with_mse_audio(id, from, to, |codec, frames| f(codec, frames));
            });
            Self::show_mse(&mut view.doc.media, bindings);
        }
        tick.resized |= view.media.take_mse_resized();
        tick.new_frames |= view.media.take_mse_posted();
        if tick.resized {
            *view.lay.media_sizes.borrow_mut() = view.media.video_sizes();
        }
        // A playing element's position moved with no event: pushed so its getters read
        // it (taken before the events, which carry their own state).
        let quiet = view.media.take_quiet_states();
        if let Some(bindings) = view.doc.bindings.as_ref().filter(|_| !view.doc.script_retired) {
            let fired = Self::fire_media_events(&mut view.doc.media, bindings, id);
            for (node, state) in quiet {
                if let Err(e) = bindings.fire_media_event(node, None, Some(&state)) {
                    debug!(?id, error = %e, "media state failed");
                }
            }
            if fired > 0 {
                inspector_glue::drain_errors(bindings, &view.inspector, "media");
            }
        }
        tick
    }

    /// MEDIA-AVF §3.3: present view `id` again for a new video frame. The display list
    /// is the one already built (the frame's key is stable): its generation moves so the
    /// presenter takes it as a new frame, and the presenter uploads the frame under its
    /// key. No build, no layout.
    pub(crate) fn present_video_frame(&mut self, id: EngineViewId) -> Result<(), EngineError> {
        let Some(view) = self.views.get_mut(&id) else { return Ok(()) };
        if view.display_list.is_none() {
            return Ok(());
        }
        // What was done for this frame's boxes holds for the next generation too.
        let generation = view.frame_generation;
        view.frame_generation += 1;
        if view.images_planned_for == generation {
            view.images_planned_for = view.frame_generation;
        }
        if view.sheets_checked_for == Some(generation) {
            view.sheets_checked_for = Some(view.frame_generation);
        }
        if view.media.synced_for == Some(generation) {
            view.media.synced_for = Some(view.frame_generation);
        }
        view.relayout_stats.video_frames_presented = view.relayout_stats.video_frames_presented.saturating_add(1);
        self.render(id)
    }

    /// MEDIA-AVF step 3: the main-thread host whose players media elements use
    /// (`docs/design/MEDIA_AVF.md` §3.2), or `None` for none (metadata only).
    pub fn set_media_backend(&mut self, backend: Option<Arc<dyn rustkit_media::host::MediaBackend>>) {
        self.media_backend = backend;
    }

    pub(crate) fn start_planned_images(plan: ImagePlan) -> Vec<script_net::LiveFuture<FetchedImages>> {
        let ImagePlan {
            pending,
            svg_urls,
            already_loaded,
            offscreen,
            budget,
            wait_until: _,
            start_by,
            referrer,
            loader,
            image_manager,
            nav,
            inspector,
            initiator,
            css_urls,
        } = plan;
        let slots = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_IMAGE_LOADS));
        let referrer = Arc::new(referrer);
        let mut started: Vec<script_net::LiveFuture<FetchedImages>> = Vec::new();
        if already_loaded > 0 {
            started.push(Box::pin(std::future::ready(FetchedImages::loaded(already_loaded, Vec::new()))));
        }
        let svgs = svg_urls.into_iter().map(|url| (url, true));
        let rasters = pending.into_iter().map(|url| (url, false));
        for (url, svg) in svgs.chain(rasters) {
            let job = ImageJob {
                initiator: if css_urls.contains(&url) { "css" } else { initiator },
                url,
                svg,
                slots: slots.clone(),
                start_by,
                budget,
                referrer: referrer.clone(),
                loader: loader.clone(),
                image_manager: image_manager.clone(),
                nav,
                inspector: inspector.clone(),
            };
            let on_page = job.url.scheme() == "data";
            let url = job.url.clone();
            let unshown = offscreen.contains(&url);
            let work = async move {
                let mut fetched = Self::fetch_one_image(job).await;
                if unshown {
                    fetched.offscreen += std::mem::take(&mut fetched.loaded);
                }
                fetched
            };
            let fetch: script_net::LiveFuture<FetchedImages> = if on_page {
                Box::pin(work)
            } else {
                match script_net::spawn_on_net(work) {
                    Ok(on_net) => Box::pin(async move {
                        // No outcome: the task panicked. The image is not coming.
                        on_net.await.unwrap_or_else(|| FetchedImages::failed(&url))
                    }),
                    Err(work) => Box::pin(work),
                }
            };
            started.push(fetch);
        }
        started
    }

    /// One image: wait for a slot (until the pass's `start_by`), then fetch
    /// and decode it within its own budget.
    pub(crate) async fn fetch_one_image(job: ImageJob) -> FetchedImages {
        let failed = FetchedImages::failed(&job.url);
        let ImageJob {
            url,
            svg,
            slots,
            start_by,
            budget,
            referrer,
            loader,
            image_manager,
            nav,
            inspector,
            initiator,
        } = job;
        let Ok(Ok(_slot)) = tokio::time::timeout_at(start_by, slots.acquire_owned()).await else {
            warn!(url = %url_for_log(&url), "Image not started within its image pass's cap; rendering without it");
            return FetchedImages::gave_up(&url);
        };
        let deadline = tokio::time::Instant::now() + budget;
        let inspector = &inspector;
        let referrer = &*referrer;
        if svg {
            info!(url = %url_for_log(&url), "Loading SVG image");
            let guard = inspector.begin_request(&url, "GET", ResourceType::Image, Some(initiator));
            let fetched = match tokio::time::timeout_at(
                deadline,
                loader.fetch(referrer.get_for(url.clone(), RequestDestination::Image)),
            )
            .await
            {
                Ok(fetched) => fetched,
                Err(_) => {
                    if let Some(guard) = guard {
                        guard.fail(FailureStage::OverBudget, "subresource budget spent");
                    }
                    warn!(url = %url_for_log(&url), "Failed to fetch SVG image: over the subresource budget");
                    return FetchedImages::gave_up(&url);
                }
            };
            return match fetched {
                Ok(response) if response.ok() => {
                    // Where the response came from, for a canvas's origin checks.
                    image_manager.record_response_urls(
                        &url,
                        response.redirect_chain.iter().map(|(u, _)| u.clone()).chain([response.url.clone()]),
                    );
                    let received = guard.map(|g| g.received(&response));
                    match response.text().await {
                        Ok(xml) => match rustkit_svg::SvgDocument::parse(&xml) {
                            Ok(doc) => {
                                if let Some(received) = received {
                                    received.read(xml.len());
                                }
                                FetchedImages::loaded(1, vec![(url.to_string(), image_svg(doc))])
                            }
                            Err(e) => {
                                if let Some(received) = received {
                                    received.fail(FailureStage::Decode, "SVG did not parse");
                                }
                                warn!(?e, url = %url_for_log(&url), "Failed to parse SVG image");
                                failed
                            }
                        },
                        Err(e) => {
                            if let Some(received) = received {
                                received.fail(FailureStage::Decode, "body is not UTF-8");
                            }
                            warn!(?e, url = %url_for_log(&url), "Failed to read SVG body");
                            failed
                        }
                    }
                }
                Ok(response) => {
                    if let Some(guard) = guard {
                        guard.received(&response).unread();
                    }
                    warn!(status = %response.status, url = %url_for_log(&url), "Failed to fetch SVG image");
                    failed
                }
                Err(e) => {
                    inspector::fail_net(guard, &e);
                    warn!(?e, url = %url_for_log(&url), "Failed to fetch SVG image");
                    failed
                }
            };
        }

        info!(url = %url_for_log(&url), "Loading image");
        let load = fetch_raster_image(
            &loader,
            &image_manager,
            referrer,
            url.clone(),
            nav,
            Some((inspector, initiator, deadline)),
        );
        let Ok(loaded) = tokio::time::timeout_at(deadline, load).await else {
            warn!(url = %url_for_log(&url), "Image over the subresource budget; rendering without it");
            return FetchedImages::gave_up(&url);
        };
        match loaded {
            Ok(image) => {
                debug!(
                    %url,
                    width = image.natural_width,
                    height = image.natural_height,
                    "Image loaded and cached"
                );
                FetchedImages::loaded(1, Vec::new())
            }
            Err(rustkit_image::ImageError::Svg(xml)) => match rustkit_svg::SvgDocument::parse(&xml) {
                Ok(doc) => {
                    info!(url = %url_for_log(&url), "Image served as image/svg+xml; using the SVG lane");
                    FetchedImages::loaded(1, vec![(url.to_string(), image_svg(doc))])
                }
                Err(e) => {
                    warn!(?e, url = %url_for_log(&url), "Failed to parse SVG image");
                    failed
                }
            },
            Err(rustkit_image::ImageError::Superseded) => {
                debug!(%url, "Image decoded for a superseded navigation; dropped");
                FetchedImages::gave_up(&url)
            }
            Err(e) => {
                warn!(?e, url = %url_for_log(&url), "Failed to load image");
                failed
            }
        }
    }

    /// What a load waits for of a pass: every image that arrives by
    /// `until`, summed. What is still out then is returned, for the live
    /// loop to put in when it arrives (as a late stylesheet is, S6).
    pub(crate) async fn collect_images_until(
        started: Vec<script_net::LiveFuture<FetchedImages>>,
        until: tokio::time::Instant,
    ) -> (FetchedImages, Vec<script_net::LiveFuture<FetchedImages>>) {
        use futures::stream::StreamExt;
        let mut out = FetchedImages::loaded(0, Vec::new());
        let mut pending: futures::stream::FuturesUnordered<_> = started.into_iter().collect();
        let stop = tokio::time::sleep_until(until);
        tokio::pin!(stop);
        loop {
            tokio::select! {
                next = pending.next() => match next {
                    Some(fetched) => {
                        out.loaded += fetched.loaded;
                        out.offscreen += fetched.offscreen;
                        out.svgs.extend(fetched.svgs);
                        out.failed.extend(fetched.failed);
                        out.gave_up.extend(fetched.gave_up);
                    }
                    None => break,
                },
                () = &mut stop => break,
            }
        }
        (out, pending.into_iter().collect())
    }

    /// Hand the fetches a load stopped waiting for to the live loop.
    pub(crate) fn keep_late_images(&mut self, id: EngineViewId, late: Vec<script_net::LiveFuture<FetchedImages>>) {
        if late.is_empty() {
            return;
        }
        info!(count = late.len(), "Images still loading at the budget; they are shown when they arrive");
        if let Some(view) = self.views.get_mut(&id) {
            view.live_images.extend(late);
        }
    }

    /// The last part: keep what a fetch brought. Returns how many images
    /// the pass loaded.
    pub(crate) fn keep_fetched_images(&mut self, id: EngineViewId, fetched: FetchedImages) -> usize {
        if fetched.loaded + fetched.offscreen > 0 || !fetched.svgs.is_empty() {
            // Their elements hear `load` (E54).
            if let Some(view) = self.views.get(&id) {
                view.lay.loaded_images.borrow_mut().due = true;
            }
        }
        if let Ok(mut svgs) = self.lctx.canvas_svgs.lock() {
            svgs.extend(fetched.svgs.iter().map(|(k, v)| (k.clone(), std::sync::Arc::new(v.clone()))));
        }
        if !fetched.svgs.is_empty() {
            self.lctx.svg_images.set(self.lctx.svg_images.get() + 1);
        }
        self.lctx.svg_cache.borrow_mut().extend(fetched.svgs);
        if !fetched.gave_up.is_empty() {
            // Not failures: the elements keep what they paint and hear no
            // event; only a `decode()` waiting on them is settled (E54 R1).
            debug!(count = fetched.gave_up.len(), "Images given up on (budget or pass cap)");
            if let Some(view) = self.views.get(&id) {
                let mut loaded = view.lay.loaded_images.borrow_mut();
                loaded.gave_up.extend(fetched.gave_up);
                loaded.due = true;
            }
        }
        if !fetched.failed.is_empty() {
            if let Some(view) = self.views.get(&id) {
                let mut failed = view.lay.failed_images.borrow_mut();
                failed.urls.extend(fetched.failed);
                failed.due = true;
            }
        }
        fetched.loaded
    }

    /// The `<img>` elements script gave a `src` outside the document
    /// (`detached`, raw NodeIds) that still are outside it and name an
    /// image, as [`Self::img_elements`] lists those inside. One that is in
    /// `listed` (it has been inserted since, or sits in a shadow tree) is
    /// left to that list.
    pub(crate) fn detached_img_elements(
        document: &Document,
        base_url: Option<&Url>,
        detached: &[usize],
        listed: &[(usize, String, Url)],
        env: &image_source::Env,
    ) -> Vec<(usize, String, Url)> {
        if detached.is_empty() {
            return Vec::new();
        }
        let listed: std::collections::HashSet<usize> = listed.iter().map(|(node, _, _)| *node).collect();
        detached
            .iter()
            .filter(|node| !listed.contains(node))
            .filter_map(|&raw| {
                let node = document.get_node(rustkit_dom::NodeId::new(raw))?;
                let NodeType::Element { attributes, .. } = &node.node_type else {
                    return None;
                };
                // The same selection rule as the document's own images (E54b).
                let src = Self::pick_image_source(&node, attributes, env)?.url;
                let url = match base_url {
                    Some(base) => base.join(&src).ok()?,
                    None => Url::parse(&src).ok()?,
                };
                Some((raw, src, url))
            })
            .collect()
    }

    /// Whether `node` is in the document's own tree, a shadow tree's host
    /// standing for it (as `img_elements` lists shadow-including).
    pub(crate) fn in_document_tree(document: &Document, node: &Rc<Node>) -> bool {
        let mut top = node.clone();
        while let Some(up) = top.parent().or_else(|| top.shadow_host()) {
            top = up;
        }
        Rc::ptr_eq(&top, document.root())
    }

    /// IMG-EMPTY-SRC: the `<img>` elements, in the document (shadow trees
    /// included) and outside it (`detached`), whose `src` names nothing and
    /// that nothing else gives a source: `src` is there but empty, only
    /// spaces, or no URL, and no `srcset` or `<picture>` source is picked.
    /// HTML's "update the image data" fires `error` at them (Chrome for
    /// Testing 148.0.7778.216 does, for each of these). An `<img>` with no
    /// `src` at all is not one: it hears nothing.
    pub(crate) fn img_naming_nothing(document: &Document, base_url: Option<&Url>, detached: &[usize], env: &image_source::Env) -> Vec<usize> {
        let names_nothing = |node: &Rc<Node>| {
            let NodeType::Element { attributes, .. } = &node.node_type else {
                return false;
            };
            if !attributes.contains_key("src") {
                return false;
            }
            match Self::pick_image_source(node, attributes, env) {
                None => true,
                Some(pick) => match base_url {
                    Some(base) => base.join(&pick.url).is_err(),
                    None => Url::parse(&pick.url).is_err(),
                },
            }
        };
        let mut nodes: Vec<usize> = document
            .get_elements_by_tag_name_shadow_including("img")
            .iter()
            .filter(|node| names_nothing(node))
            .map(|node| node.id.raw())
            .collect();
        for &raw in detached {
            if nodes.contains(&raw) {
                continue;
            }
            let Some(node) = document.get_node(rustkit_dom::NodeId::new(raw)) else {
                continue;
            };
            let is_img = node.tag_name().is_some_and(|t| t.eq_ignore_ascii_case("img"));
            if is_img && !Self::in_document_tree(document, &node) && names_nothing(&node) {
                nodes.push(raw);
            }
        }
        nodes
    }

    /// E54: script wrote these `<img>` elements' `src` or `srcset`
    /// (`DomBindings::take_image_writes`). Each one's load starts over: it
    /// hears `load` or `error` again for what it names now, also when the
    /// value is the one it had (Chrome fires `load` again). One that is in
    /// no document tree is remembered, so that its image is fetched.
    /// Returns whether there was a write.
    pub(crate) fn note_image_writes_of(&mut self, id: EngineViewId, bindings: &DomBindings) -> bool {
        let released = self.release_stopped_images(id, bindings.take_stopped_image_writes());
        self.note_image_writes_list(id, bindings.take_image_writes()) || released
    }

    /// The `<img>` elements a `window.stop()` let go of (those script had written the `src` of
    /// when it was called): they load nothing and hear no event from here on, unless script
    /// writes them again. Whatever called `stop()` (a parser script, a handler, a timer), this is
    /// the one place that takes them, before the same turn's later writes are noted.
    pub(crate) fn release_stopped_images(&mut self, id: EngineViewId, writes: Vec<usize>) -> bool {
        if writes.is_empty() {
            return false;
        }
        self.note_image_writes_list(id, writes.clone());
        if let Some(view) = self.views.get_mut(&id) {
            view.stopped_images.extend(writes);
        }
        true
    }

    /// [`Self::note_image_writes_of`] with the view's own bindings.
    pub(crate) fn note_image_writes(&mut self, id: EngineViewId) -> bool {
        let (stopped, writes) = self
            .views
            .get(&id)
            .and_then(|view| view.live_bindings())
            .map(|bindings| (bindings.take_stopped_image_writes(), bindings.take_image_writes()))
            .unwrap_or_default();
        let released = self.release_stopped_images(id, stopped);
        self.note_image_writes_list(id, writes) || released
    }

    pub(crate) fn note_image_writes_list(&mut self, id: EngineViewId, writes: Vec<usize>) -> bool {
        if writes.is_empty() {
            return false;
        }
        // An element written again after a `stop()` loads what it names now.
        if let Some(view) = self.views.get_mut(&id) {
            if !view.stopped_images.is_empty() {
                for raw in &writes {
                    view.stopped_images.remove(raw);
                }
            }
        }
        let Some(view) = self.views.get(&id) else {
            return false;
        };
        let Some(document) = view.document.as_ref() else {
            return false;
        };
        let mut loaded = view.lay.loaded_images.borrow_mut();
        let mut failed = view.lay.failed_images.borrow_mut();
        for raw in writes {
            loaded.heard.remove(&raw);
            loaded.gave_up_heard.remove(&raw);
            failed.heard.remove(&raw);
            failed.nothing_heard.remove(&raw);
            let outside = document
                .get_node(rustkit_dom::NodeId::new(raw))
                .is_some_and(|node| !Self::in_document_tree(document.as_ref(), &node));
            if outside && !loaded.detached.contains(&raw) {
                loaded.detached.push(raw);
            }
        }
        loaded.due = true;
        failed.due = true;
        true
    }

    /// An image's own size once it is in: the decoded raster, or an SVG's
    /// width and height. `None` while it is not loaded.
    pub(crate) fn loaded_image_size(&self, url: &Url) -> Option<(u32, u32)> {
        if let Some(image) = self.lctx.image_manager.get_cached(url) {
            return Some((image.natural_width as u32, image.natural_height as u32));
        }
        if let Some(svg) = self.lctx.svg_cache.borrow().get(url.as_str()) {
            let (width, height) = svg.get_size(300.0, 150.0);
            return Some((width.round() as u32, height.round() as u32));
        }
        if url.scheme() == "data" {
            let image = self.lctx.image_manager.load_blocking(url.clone()).ok()?;
            return Some((image.natural_width as u32, image.natural_height as u32));
        }
        None
    }

    /// E54, LAT9-r1: the events the document's images are owed, once a
    /// load has settled. Each `<img>` whose image is in is owed `load`,
    /// once for that image (Chrome for Testing 148.0.7778.216: `load` once
    /// per successful load, at the element; inside it `complete` is true
    /// and `naturalWidth` the image's own). Each whose image failed is owed
    /// `error`, once for that `src` (after a failed swap the old image is
    /// gone, `complete` is true, `naturalWidth` 0); with `relayout`, an
    /// `<img>` still painting its previous image for a `src` that has now
    /// failed is laid out again first, as the broken image a failed first
    /// load gives. An image the engine gave up on is owed nothing. The
    /// list is made before any listener runs: a listener may write the
    /// DOM, and what it wrote is the next round's. Returns whether it laid
    /// out, and the events in document order.
    pub(crate) fn image_events_due(&mut self, id: EngineViewId, relayout: bool) -> (bool, Vec<ImageEvent>) {
        let Some(view) = self.views.get(&id) else {
            return (false, Vec::new());
        };
        {
            let mut failed = view.lay.failed_images.borrow_mut();
            let mut loaded = view.lay.loaded_images.borrow_mut();
            if !failed.due && !loaded.due {
                return (false, Vec::new());
            }
            failed.due = false;
            loaded.due = false;
        }
        let stale = relayout && {
            let failed = view.lay.failed_images.borrow();
            view.lay.shown_images.borrow().values().any(|image| {
                image.shown.as_ref().is_some_and(|shown| *shown != image.wanted) && failed.urls.contains(&image.wanted)
            })
        };
        let mut relaid_out = false;
        if stale {
            match self.relayout_for(id, RelayoutCause::Other("image_failed")) {
                Ok(()) => relaid_out = true,
                Err(e) => debug!(?id, error = %e, "relayout after a failed image failed"),
            }
        }
        let Some(view) = self.views.get(&id) else {
            return (relaid_out, Vec::new());
        };
        let Some(document) = view.document.as_ref() else {
            return (relaid_out, Vec::new());
        };
        let env = image_env_of(&self.config, self.view_viewport(id));
        let mut events = Vec::new();
        let mut failed = view.lay.failed_images.borrow_mut();
        let mut loaded = view.lay.loaded_images.borrow_mut();
        let base_url = view.base_url();
        let mut elements = Self::img_elements(document.as_ref(), base_url.as_ref(), &env);
        let detached = Self::detached_img_elements(document.as_ref(), base_url.as_ref(), &loaded.detached, &elements, &env);
        elements.extend(detached);
        // An image a `stop()` let go of hears nothing, whatever a fetch still in flight brings.
        if !view.stopped_images.is_empty() {
            elements.retain(|(node, _, _)| !view.stopped_images.contains(node));
        }
        // The images with something to load now; a detached one not among them (its `src`
        // cleared, empty or no URL) has no load out.
        let active: std::collections::HashSet<usize> = elements.iter().map(|(node, _, _)| *node).collect();
        let mut still_failed = std::collections::HashSet::new();
        let mut still_loaded = std::collections::HashSet::new();
        let mut still_gave_up = std::collections::HashSet::new();
        for (node, _, url) in elements {
            let name = url.to_string();
            if loaded.gave_up.contains(&name) {
                still_gave_up.insert(node);
                let key = layout_ctx::LoadedImages::key(&name);
                if loaded.gave_up_heard.get(&node) != Some(&key) {
                    loaded.gave_up_heard.insert(node, key);
                    events.push(ImageEvent::GaveUp { node });
                }
                continue;
            }
            if failed.urls.contains(&name) {
                still_failed.insert(node);
                if failed.heard.get(&node) != Some(&name) {
                    failed.heard.insert(node, name);
                    events.push(ImageEvent::Error { node });
                }
            } else if loaded.heard.get(&node) == Some(&layout_ctx::LoadedImages::key(&name)) {
                still_loaded.insert(node);
            } else if let Some((width, height)) = self.loaded_image_size(&url) {
                // IMG1: `naturalWidth`/`naturalHeight` are the density-
                // corrected size (HTML §4.8.4.4): a 400px image picked for
                // a 150px slot is 150 wide, a `2x` one half its pixels.
                let density = view
                    .lay
                    .shown_images
                    .borrow()
                    .get(&node)
                    .filter(|image| image.wanted == name)
                    .map_or(1.0, |image| image.wanted_density)
                    .max(f32::MIN_POSITIVE);
                let (width, height) = (
                    (width as f32 / density).round() as u32,
                    (height as f32 / density).round() as u32,
                );
                still_loaded.insert(node);
                loaded.heard.insert(node, layout_ctx::LoadedImages::key(&name));
                // A `data:` URL is the element's own `src`: script reads
                // it from there, and it is not sent a second time.
                let url = if url.scheme() == "data" { String::new() } else { name };
                events.push(ImageEvent::Load { node, width, height, url });
            }
        }
        // IMG-EMPTY-SRC: an `<img>` whose `src` names nothing hears `error`
        // once for it; it has no load out, so it leaves the detached list.
        let nothing = Self::img_naming_nothing(document.as_ref(), base_url.as_ref(), &loaded.detached, &env);
        failed.nothing_heard.retain(|node| nothing.contains(node));
        for node in nothing {
            still_failed.insert(node);
            if failed.nothing_heard.insert(node) {
                events.push(ImageEvent::Error { node });
            }
        }
        failed.heard.retain(|node, _| still_failed.contains(node));
        loaded.heard.retain(|node, _| still_loaded.contains(node));
        loaded.gave_up_heard.retain(|node, _| still_gave_up.contains(node));
        // An image outside the document that has heard, or that the engine
        // gave up on, is done with; so is one whose node is gone (R1 nit 2).
        loaded.detached.retain(|node| {
            active.contains(node)
                && !still_failed.contains(node)
                && !still_loaded.contains(node)
                && !still_gave_up.contains(node)
                && document.get_node(rustkit_dom::NodeId::new(*node)).is_some()
        });
        (relaid_out, events)
    }

    /// Tell the elements. A listener's exception is queued in the bindings
    /// like any other listener's.
    pub(crate) fn fire_image_events(bindings: &DomBindings, events: &[ImageEvent]) {
        #[cfg(test)]
        timer_turn_tests_hook::at("image");
        for event in events {
            let _ = match event {
                ImageEvent::Load { node, width, height, url } => bindings.fire_image_load(*node, *width, *height, url),
                ImageEvent::Error { node } => bindings.fire_image_error(*node),
                ImageEvent::GaveUp { node } => bindings.fire_image_gave_up(*node),
            };
        }
    }

    /// [`Self::image_events_due`], fired at the view's own bindings on a
    /// live turn, and what the listeners wrote laid out. Returns whether it
    /// laid out, and whether events are left for the next turn.
    ///
    /// The handlers are the turn's script like its timers: each is charged
    /// to the turn's budget of JavaScript time (`live_turn_budget_ms`) and
    /// can be stopped by it. Once the budget is spent the rest keep their
    /// turn and go out on the next one, after this one's frame. They are
    /// not spread thinner than that: on a recorded search page the image
    /// handlers wrote a style and read a rect, a forced layout each (0.7 s
    /// there), and a turn per handler paid for a second layout between
    /// every two.
    pub(crate) fn settle_image_events(&mut self, id: EngineViewId) -> (bool, bool) {
        let (mut relaid_out, events) = self.image_events_due(id, true);
        if events.is_empty() {
            return (relaid_out, false);
        }
        let Some(bindings) = self.views.get(&id).and_then(|view| view.live_bindings()) else {
            return (relaid_out, false);
        };
        let mut fired = 0;
        let mut panicked = false;
        for event in &events {
            if fired > 0 && script_js_exhausted() {
                break;
            }
            // As the yielded tail does: a panic in the engine while a
            // listener runs is caught here and ends this turn's events; the
            // rest are owed to the next turn (R1 nit 7).
            let (caught, _) = with_script_js(bindings, || {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    Self::fire_image_events(bindings, std::slice::from_ref(event))
                }))
            });
            fired += 1;
            if caught.is_err() {
                warn!(?id, "An image listener's turn panicked; the view's script is retired");
                panicked = true;
                break;
            }
        }
        if panicked {
            // The context may be left mid-call: no more script in it, so nothing is owed to a later turn.
            self.retire_script(id);
            return (relaid_out, false);
        }
        info!(count = fired, left = events.len() - fired, "Images settled: firing load/error");
        let more = fired < events.len();
        if more {
            self.owe_image_events(id, &events[fired..]);
        }
        match self.flush_script_dom_writes(id, Some(RelayoutCause::Other("image_event"))) {
            Ok(wrote) => relaid_out |= wrote,
            Err(e) => debug!(?id, error = %e, "relayout after image listeners failed"),
        }
        (relaid_out, more)
    }

    /// Events [`Self::image_events_due`] listed that were not fired: their
    /// elements have not heard, and are due again.
    pub(crate) fn owe_image_events(&mut self, id: EngineViewId, unfired: &[ImageEvent]) {
        let Some(view) = self.views.get(&id) else {
            return;
        };
        let Some(document) = view.document.as_ref() else {
            return;
        };
        let mut failed = view.lay.failed_images.borrow_mut();
        let mut loaded = view.lay.loaded_images.borrow_mut();
        for event in unfired {
            let node = match event {
                ImageEvent::Load { node, .. } => {
                    loaded.heard.remove(node);
                    *node
                }
                ImageEvent::Error { node } => {
                    failed.heard.remove(node);
                    failed.nothing_heard.remove(node);
                    *node
                }
                ImageEvent::GaveUp { node } => {
                    loaded.gave_up_heard.remove(node);
                    *node
                }
            };
            // One outside the document was dropped from the list as heard.
            let outside = document
                .get_node(rustkit_dom::NodeId::new(node))
                .is_some_and(|n| !Self::in_document_tree(document.as_ref(), &n));
            if outside && !loaded.detached.contains(&node) {
                loaded.detached.push(node);
            }
        }
        failed.due = true;
        loaded.due = true;
    }

    /// Who a subresource request comes from: the document URL and the
    /// referrer policy in force. The policy is the last valid
    /// `<meta name="referrer">` in the document, else the response's
    /// `Referrer-Policy` header, else Chrome's default
    /// (strict-origin-when-cross-origin). The loader turns this into the
    /// `Referer` header; the URL itself is never sent as-is.
    pub(crate) fn subresource_referrer(&self, id: EngineViewId) -> SubresourceReferrer {
        let Some(view) = self.views.get(&id) else {
            return SubresourceReferrer::default();
        };
        // META-REFERRER-STICKY: the policy the document's metas set (when a valid one was
        // connected or changed; never reverted when it goes), not a scan of the metas there now.
        let meta_policy = view
            .document
            .as_ref()
            .and_then(|document| document.meta_referrer_policy())
            .and_then(|token| token.parse().ok());
        SubresourceReferrer {
            url: view.url.clone(),
            policy: meta_policy.or(view.header_referrer_policy).unwrap_or_default(),
        }
    }

    /// When a subresource phase starting now must be done by
    /// (`subresource_budget_ms`).
    pub(crate) fn subresource_deadline(&self) -> tokio::time::Instant {
        tokio::time::Instant::now() + std::time::Duration::from_millis(self.config.subresource_budget_ms)
    }

    /// Load all subresources (stylesheets, images) for a view.
    pub async fn load_subresources(&mut self, id: EngineViewId) -> Result<(), EngineError> {
        self.load_subresources_for(id, None).await
    }

    /// [`Engine::load_subresources`] for a load that may be cancelled: each
    /// phase (sheets, fonts, images) races its fetches against the cancel
    /// and is checked before what it fetched is applied.
    pub(crate) async fn load_subresources_for(
        &mut self,
        id: EngineViewId,
        watch: Option<&NavWatch>,
    ) -> Result<(), EngineError> {
        self.load_subresources_serving(id, watch, None).await
    }

    /// [`Engine::load_subresources_for`], lending the engine to `serve`
    /// while the images arrive (LAT15 safe point (b)).
    pub(crate) async fn load_subresources_serving(
        &mut self,
        id: EngineViewId,
        watch: Option<&NavWatch>,
        mut serve: Option<&mut ServeFn<'_>>,
    ) -> Result<(), EngineError> {
        // Load external stylesheets.
        //
        // The assignment below is UNCONDITIONAL on purpose. It used to sit
        // inside `if !external_stylesheets.is_empty()`, which meant a
        // document with no <link> never cleared the field — so navigating
        // from a styled page to an unstyled one left the PREVIOUS document's
        // rules applying to the new one. That is a cross-document style leak:
        // the new page renders wrong and nothing logs anything.
        //
        // Found by Athena on hiwave-windows (her #54 -> #59) and reported
        // across the fleet; this tree is the one she ported the shape FROM,
        // so it had the defect first.
        let sheets = wgate::bucket(wgate::HoldBucket::Sheets);
        let Some(external_stylesheets) =
            nav_cancel::unless_cancelled(watch, self.load_external_stylesheets_slotted(id)).await
        else {
            return Ok(());
        };
        drop(sheets);
        let (sheet_links, fetched_sheets, late_sheets) = external_stylesheets?;
        let (external_sheet_owners, external_stylesheets) = link_sheets(&sheet_links, &fetched_sheets);
        let count = external_stylesheets.len();

        // Relayout is needed when we HAVE new sheets, and equally when we
        // just cleared sheets a previous document left behind — dropping
        // rules changes rendering exactly as much as adding them does.
        let had_previous = self
            .views
            .get(&id)
            .map(|v| !v.external_stylesheets.is_empty())
            .unwrap_or(false);

        let mut deferred = false;
        if let Some(view) = self.views.get_mut(&id) {
            view.external_stylesheets = Rc::new(external_stylesheets);
            view.external_sheet_owners = Rc::new(external_sheet_owners);
            view.sheet_links = sheet_links;
            view.fetched_sheets = fetched_sheets;
            view.live_sheets = late_sheets;
            view.publish_link_sheets();
            // Read, not taken: a cancel before the relayout below (which
            // may drop this future at any await) finds it still set and
            // lays the document out (`load_cancelled`).
            deferred = view.initial_layout_deferred;
        }

        if count > 0 {
            info!(count, "Loaded external stylesheets");
        } else if had_previous {
            info!("No external stylesheets on this document — cleared the previous document's");
        }

        // Web fonts: faces declared in the external sheets that just arrived
        // (plus any inline data: faces not yet loaded), then the network ones.
        let fonts = wgate::bucket(wgate::HoldBucket::Fonts);
        let rules = self.view_font_face_rules(id);
        let base = self.views.get(&id).and_then(|v| v.url.as_ref());
        let local_fonts = self.load_local_web_fonts_from(base, &rules);
        let Some(remote_fonts) =
            nav_cancel::unless_cancelled(watch, self.load_remote_web_fonts(id, rules)).await
        else {
            return Ok(());
        };
        drop(fonts);
        let fonts_loaded = local_fonts + remote_fonts;
        if fonts_loaded > 0 {
            info!(count = fonts_loaded, "Loaded web fonts");
        }

        // Unless RUSTKIT_INCREMENTAL_RESTYLE=0: the sheets relayout records
        // each element's cascade and the images relayout below replays it.
        // Images change box sizes, not styles, and no script runs between
        // the two builds. A navigation that laid out undeferred has already
        // armed the memo with that layout's recording; this joins it.
        let _style_memo = StyleMemoScope::arm();

        // A deferred first layout happens here even if every sheet failed.
        if count > 0 || had_previous || fonts_loaded > 0 || deferred {
            if deferred {
                if let Some(view) = self.views.get_mut(&id) {
                    view.initial_layout_deferred = false;
                }
                self.note_relayout_cause(id, RelayoutCause::InitialLoad);
            }
            if count > 0 || had_previous {
                self.note_relayout_cause(id, RelayoutCause::StylesheetLoaded);
            }
            if fonts_loaded > 0 {
                self.note_relayout_cause(id, RelayoutCause::FontLoaded);
            }
            self.relayout(id)?;
        }

        // Load images
        if nav_cancel::cancelled(watch) {
            return Ok(());
        }
        let images = wgate::bucket(wgate::HoldBucket::Images);
        let image_count = match (serve.is_some(), watch) {
            (true, Some(watch)) => self.load_images_serving(id, watch, &mut serve).await,
            _ => nav_cancel::unless_cancelled(watch, self.load_images(id)).await,
        };
        let Some(image_count) = image_count else {
            return Ok(());
        };
        drop(images);
        let image_count = image_count?;
        if image_count > 0 && !nav_cancel::cancelled(watch) {
            info!(count = image_count, "Loaded images");
            // Trigger repaint for images
            self.relayout_for(id, RelayoutCause::ImageLoaded { count: image_count })?;
        }

        Ok(())
    }
}
