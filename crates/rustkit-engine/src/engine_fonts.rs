use super::*;

/// The pieces of a `font` shorthand value, as longhand-ready strings.
#[derive(Debug, PartialEq)]
pub(crate) struct FontShorthand {
    /// Tokens before the size: style / variant / weight / stretch keywords.
    pub(crate) prefix: Vec<String>,
    /// The size, as a length string (`20px`, `1.5em`; keywords mapped to px).
    pub(crate) size: String,
    /// The `/line-height` part, if given.
    pub(crate) line_height: Option<String>,
    /// Everything after the size, verbatim: the family list.
    pub(crate) family: String,
}

/// Split a `font` shorthand into its longhands. `None` for the system-font
/// keywords (caption, menu, ...) and for values with no size or no family —
/// an invalid shorthand must not partially apply.
pub(crate) fn split_font_shorthand(value: &str) -> Option<FontShorthand> {
    let value = value.trim();
    if matches!(
        value.to_ascii_lowercase().as_str(),
        "caption" | "icon" | "menu" | "message-box" | "small-caption" | "status-bar"
    ) {
        return None;
    }
    let tokens: Vec<&str> = value.split_whitespace().collect();
    // The size is the first token that is a length, a size keyword, or a
    // `size/line-height` pair. Everything before is prefix, after is family.
    let size_keyword = |t: &str| -> Option<&'static str> {
        Some(match t {
            "xx-small" => "9px",
            "x-small" => "10px",
            "small" => "13px",
            "medium" => "16px",
            "large" => "18px",
            "x-large" => "24px",
            "xx-large" => "32px",
            "xxx-large" => "48px",
            _ => return None,
        })
    };
    // A bare number is a weight (`font: 300 30px serif`), never a size:
    // font-size takes no unitless value but `0`.
    let is_length = |t: &str| {
        t.starts_with(|c: char| c.is_ascii_digit() || c == '.')
            && (t == "0" || t.parse::<f32>().is_err())
            && parse_length(t).is_some()
    };
    let idx = tokens.iter().position(|t| {
        let (size, _) = t.split_once('/').unwrap_or((t, ""));
        let lower = size.to_ascii_lowercase();
        size_keyword(&lower).is_some() || is_length(size)
    })?;
    let (size_part, lh_part) = match tokens[idx].split_once('/') {
        Some((s, lh)) => (s, Some(lh)),
        None => (tokens[idx], None),
    };
    let lower = size_part.to_ascii_lowercase();
    let size = size_keyword(&lower)
        .map(str::to_string)
        .unwrap_or_else(|| size_part.to_string());
    // `20px / 1.5` with spaces around the slash also occurs in the wild.
    let mut rest = idx + 1;
    let mut line_height = lh_part.filter(|s| !s.is_empty()).map(str::to_string);
    if line_height.is_none() && lh_part == Some("") && rest < tokens.len() {
        line_height = Some(tokens[rest].to_string());
        rest += 1;
    } else if line_height.is_none() && tokens.get(rest) == Some(&"/") {
        line_height = tokens.get(rest + 1).map(|s| s.to_string());
        rest += 2;
    }
    let family = tokens.get(rest..)?.join(" ");
    if family.is_empty() {
        return None;
    }
    // Every token before the size is a style, variant, weight or stretch
    // keyword; anything else makes the shorthand invalid, so it is dropped
    // rather than resetting style, weight and line-height.
    // An angle is only an `oblique <angle>` argument, in any angle unit.
    let is_angle = |t: &str| {
        ["deg", "grad", "rad", "turn"]
            .iter()
            .find_map(|unit| t.strip_suffix(unit))
            .is_some_and(|n| n.parse::<f32>().is_ok())
    };
    let prefix_ok = tokens[..idx].iter().enumerate().all(|(i, t)| {
        let t = t.to_ascii_lowercase();
        let after_oblique = i > 0 && tokens[i - 1].eq_ignore_ascii_case("oblique");
        matches!(
            t.as_str(),
            "normal"
                | "italic"
                | "oblique"
                | "small-caps"
                | "bold"
                | "bolder"
                | "lighter"
                | "ultra-condensed"
                | "extra-condensed"
                | "condensed"
                | "semi-condensed"
                | "semi-expanded"
                | "expanded"
                | "extra-expanded"
                | "ultra-expanded"
        ) || t.parse::<f32>().is_ok_and(|w| (1.0..=1000.0).contains(&w))
            || (after_oblique && is_angle(&t))
    });
    if !prefix_ok {
        return None;
    }
    Some(FontShorthand {
        prefix: tokens[..idx].iter().map(|s| s.to_string()).collect(),
        size,
        line_height,
        family,
    })
}

/// Where a `@font-face` `src` resolves to, given the document it came from.
#[derive(Debug)]
pub(crate) enum FontSource {
    /// Decoded `data:` payload — nothing to fetch.
    Data(Vec<u8>),
    /// A local file. Only reachable from about:/file: documents.
    File(std::path::PathBuf),
    /// Needs the network.
    Remote(Url),
    /// Refused, with the reason for the log line.
    Blocked(&'static str),
}

/// Resolve a `@font-face` `src` against the document's base URL.
///
/// The one security rule: a remote (http/https) document never reads the
/// local filesystem, whatever its stylesheet says. Local documents (inline
/// content via `load_html`, whose base is about:blank; and file: documents)
/// may — that is how parity-capture and the WPT runner hand the engine a
/// font file the way wptserve would have served it.
pub(crate) fn resolve_font_source(base: Option<&Url>, src: &str) -> FontSource {
    let src = src.trim();
    if src.len() >= 5 && src[..5].eq_ignore_ascii_case("data:") {
        return match decode_data_url(src) {
            Some(bytes) => FontSource::Data(bytes),
            None => FontSource::Blocked("undecodable data: URI"),
        };
    }
    let document_is_local = base
        .map(|b| matches!(b.scheme(), "about" | "file"))
        .unwrap_or(true);
    // `C:\fonts\x.ttf` parses as a URL with scheme `c` on every platform,
    // which used to send a Windows absolute path down the "unsupported URL
    // scheme" arm. Real schemes are at least two characters.
    if let Some(url) = Url::parse(src).ok().filter(|u| u.scheme().len() > 1) {
        return match url.scheme() {
            "http" | "https" => FontSource::Remote(url),
            "file" if document_is_local => url
                .to_file_path()
                .map(FontSource::File)
                .unwrap_or(FontSource::Blocked("file: URL is not a local path")),
            "file" => FontSource::Blocked("a remote document may not load file: fonts"),
            _ => FontSource::Blocked("unsupported URL scheme"),
        };
    }
    match base {
        Some(b) if matches!(b.scheme(), "http" | "https") => b
            .join(src)
            .map(FontSource::Remote)
            .unwrap_or(FontSource::Blocked("unresolvable relative URL")),
        Some(b) if b.scheme() == "file" => b
            .join(src)
            .ok()
            .and_then(|u| u.to_file_path().ok())
            .map(FontSource::File)
            .unwrap_or(FontSource::Blocked("unresolvable relative file path")),
        _ => {
            let path = std::path::Path::new(src);
            if path.is_absolute() {
                FontSource::File(path.to_path_buf())
            } else {
                FontSource::Blocked("relative source with no document base (inline content)")
            }
        }
    }
}

/// `data:[<mediatype>][;base64],<payload>` → bytes. Fonts ship base64; the
/// percent-encoded form is decoded too so a valid URI never fails here.
/// Resolve every relative `url(...)` in an EXTERNAL stylesheet against the
/// stylesheet's own URL, returning CSS in which those references are absolute.
///
/// CSS Values 4 §4.2: a relative URL in a style sheet resolves against the
/// sheet's URL, not the document's. The engine resolves `@font-face` sources,
/// background images and the rest against the view's URL later, so a sheet on
/// a CDN (`github.githubassets.com/assets/x.css` → `url(MonaSans.woff2)`) was
/// fetched from the page's origin and 404ed. Absolutising at load time fixes
/// every consumer at once. Comments and quoted strings outside `url(` are
/// copied untouched; `data:`, already-absolute and fragment-only (`#id`)
/// references are left as written.
pub(crate) fn absolutize_css_urls(css: &str, sheet_url: &Url) -> String {
    let b = css.as_bytes();
    let mut out = String::with_capacity(css.len() + 64);
    let mut i = 0;
    let mut copied = 0;
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i = css[i + 2..].find("*/").map_or(b.len(), |e| i + 2 + e + 2);
            }
            q @ (b'"' | b'\'') => {
                let mut j = i + 1;
                while j < b.len() && b[j] != q {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                i = (j + 1).min(b.len());
            }
            b'u' | b'U'
                if b.len() >= i + 4
                    && b[i..i + 4].eq_ignore_ascii_case(b"url(")
                    && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'-' || b[i - 1] == b'_')) =>
            {
                let arg_start = i + 4;
                // A quoted argument ends at its closing quote: a `)` inside it is part of the URL
                // (`url("a_(1).png")`); the first `)` after the quote closes the function.
                let lead = css[arg_start..].len() - css[arg_start..].trim_start().len();
                let (raw_end, close) = match b.get(arg_start + lead) {
                    Some(&q @ (b'"' | b'\'')) => {
                        let mut j = arg_start + lead + 1;
                        while j < b.len() && b[j] != q {
                            j += if b[j] == b'\\' { 2 } else { 1 };
                        }
                        let after = (j + 1).min(b.len());
                        let Some(close) = css[after..].find(')').map(|e| after + e) else {
                            break;
                        };
                        (after, close)
                    }
                    _ => {
                        let Some(close) = css[arg_start..].find(')').map(|e| arg_start + e) else {
                            break;
                        };
                        (close, close)
                    }
                };
                let raw = css[arg_start..raw_end].trim();
                let (quote, inner) = match raw.as_bytes().first() {
                    Some(&q @ (b'"' | b'\'')) if raw.len() >= 2 && raw.as_bytes()[raw.len() - 1] == q => {
                        (Some((q as char).to_string()), &raw[1..raw.len() - 1])
                    }
                    _ => (None, raw),
                };
                if let Some(abs) = absolutize_one(inner, sheet_url) {
                    out.push_str(&css[copied..arg_start]);
                    let q = quote.unwrap_or_else(|| "\"".to_string());
                    out.push_str(&q);
                    out.push_str(&abs.replace('\\', "\\\\").replace(&q, &format!("\\{q}")));
                    out.push_str(&q);
                    copied = close;
                }
                i = close + 1;
            }
            _ => i += 1,
        }
    }
    out.push_str(&css[copied.min(css.len())..]);
    out
}

pub(crate) fn absolutize_one(reference: &str, base: &Url) -> Option<String> {
    let r = reference.trim();
    if r.is_empty() || r.starts_with('#') {
        return None;
    }
    // Already absolute (any scheme, incl. data:) — leave exactly as written.
    if Url::parse(r).is_ok() {
        return None;
    }
    base.join(r).ok().map(|u| u.to_string())
}

pub(crate) fn decode_data_url(src: &str) -> Option<Vec<u8>> {
    let rest = src.get(5..)?;
    // Fetch serializes a data: URL without its fragment, so
    // `data:font/ttf;base64,AAEC#x` is the three bytes `AAEC`, not a
    // base64 error. Same rule as `rustkit_net::decode_data_url` (#712).
    let rest = rest.split_once('#').map_or(rest, |(before, _)| before);
    let (meta, payload) = rest.split_once(',')?;
    if meta.to_ascii_lowercase().contains(";base64") {
        use base64::Engine as _;
        let compact: String = payload.chars().filter(|c| !c.is_whitespace()).collect();
        base64::engine::general_purpose::STANDARD.decode(compact).ok()
    } else {
        Some(percent_decode(payload))
    }
}

pub(crate) fn percent_decode(s: &str) -> Vec<u8> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

impl Engine {
    // -----------------------------------------------------------------
    // Web fonts (@font-face)
    //
    // The parse (#124) and the partitioned loader (#128/#129) landed with
    // no caller: `FontLoader::load_font` tracked rules and fetched nothing,
    // so every `@font-face` family fell through to the platform fallback.
    // This is the missing middle: collect the document's rules, fetch the
    // bytes (local sources synchronously, remote ones with the other
    // subresources), file them in the view's partition, and hand that
    // partition's faces to the text stack before each layout and paint.
    // -----------------------------------------------------------------

    /// The font-cache partition a document belongs to: its host for
    /// http(s), the opaque bucket for inline/about:/file: content.
    pub(crate) fn font_partition(url: Option<&Url>) -> rustkit_layout::TopLevelSite {
        match url {
            Some(u) if matches!(u.scheme(), "http" | "https") => u
                .host_str()
                .map(rustkit_layout::TopLevelSite::from_host)
                .unwrap_or_else(rustkit_layout::TopLevelSite::opaque),
            _ => rustkit_layout::TopLevelSite::opaque(),
        }
    }

    pub(crate) fn layout_font_face(rule: &rustkit_css::FontFaceRule) -> rustkit_layout::FontFaceRule {
        use rustkit_css::FontDisplayValue as D;
        use rustkit_layout::FontDisplay as L;
        rustkit_layout::FontFaceRule {
            family: rule.family.clone(),
            src: rule.src.clone(),
            weight: rule.weight,
            style: rule.style,
            stretch: rule.stretch,
            unicode_range: rule.unicode_range.clone(),
            display: match rule.display {
                D::Auto => L::Auto,
                D::Block => L::Block,
                D::Swap => L::Swap,
                D::Fallback => L::Fallback,
                D::Optional => L::Optional,
            },
        }
    }

    /// Every `@font-face` a view's document declares, in cascade order:
    /// inline `<style>` sheets, then the loaded external sheets.
    pub(crate) fn view_font_face_rules(&self, id: EngineViewId) -> Vec<rustkit_css::FontFaceRule> {
        let Some(view) = self.views.get(&id) else {
            return Vec::new();
        };
        let Some(document) = view.document.as_ref() else {
            return Vec::new();
        };
        let mut rules = Vec::new();
        for sheet in self.inline_sheets(document, Some(id)) {
            rules.extend(sheet.font_face_rules());
        }
        for sheet in view.external_stylesheets.iter() {
            rules.extend(sheet.font_face_rules());
        }
        rules
    }

    /// Load every face reachable WITHOUT the network — `data:` payloads,
    /// `file:` URLs and (for local documents) filesystem paths — into the
    /// partition for `base`. Returns how many faces newly loaded; remote
    /// sources are left for [`load_remote_web_fonts`](Self::load_remote_web_fonts).
    pub(crate) fn load_local_web_fonts_from(
        &self,
        base: Option<&Url>,
        rules: &[rustkit_css::FontFaceRule],
    ) -> usize {
        let partition = Self::font_partition(base);
        let mut loaded = 0;
        for rule in rules {
            let face = Self::layout_font_face(rule);
            let key = rustkit_layout::FontCacheKey::new(partition.clone(), &face);
            if self.lctx.font_loader.is_loaded_key(&key) || self.lctx.font_loader.is_failed(&key) {
                continue;
            }
            match resolve_font_source(base, &rule.src) {
                FontSource::Data(bytes) => {
                    self.lctx.font_loader.insert_loaded(key, bytes);
                    loaded += 1;
                }
                FontSource::File(path) => match std::fs::read(&path) {
                    Ok(bytes) => {
                        debug!(family = %rule.family, ?path, len = bytes.len(), "@font-face: loaded local font");
                        self.lctx.font_loader.insert_loaded(key, bytes);
                        loaded += 1;
                    }
                    Err(e) => {
                        warn!(family = %rule.family, ?path, ?e, "@font-face: could not read local font file");
                        self.lctx.font_loader.mark_failed(key);
                    }
                },
                FontSource::Remote(_) => {}
                FontSource::Blocked(reason) => {
                    warn!(family = %rule.family, src = %str_url_for_log(&rule.src), reason, "@font-face: source not loadable");
                    self.lctx.font_loader.mark_failed(key);
                }
            }
        }
        loaded
    }

    /// [`load_local_web_fonts_from`](Self::load_local_web_fonts_from) for a view's own document.
    pub(crate) fn load_local_web_fonts(&self, id: EngineViewId) -> usize {
        let base = self.views.get(&id).and_then(|v| v.url.clone());
        let rules = self.view_font_face_rules(id);
        let n = self.load_local_web_fonts_from(base.as_ref(), &rules);
        if n > 0 {
            info!(?id, count = n, "Loaded local web fonts");
        }
        n
    }

    /// Fetch the view's http(s)-sourced faces. Returns how many newly loaded.
    pub(crate) async fn load_remote_web_fonts(
        &self,
        id: EngineViewId,
        rules: Vec<rustkit_css::FontFaceRule>,
    ) -> usize {
        let base = self.views.get(&id).and_then(|v| v.url.clone());
        let partition = Self::font_partition(base.as_ref());
        let mut targets = Vec::new();
        for rule in rules {
            let face = Self::layout_font_face(&rule);
            let key = rustkit_layout::FontCacheKey::new(partition.clone(), &face);
            if self.lctx.font_loader.is_loaded_key(&key) || self.lctx.font_loader.is_failed(&key) {
                continue;
            }
            if let FontSource::Remote(url) = resolve_font_source(base.as_ref(), &rule.src) {
                targets.push((key, rule.family, url));
            }
        }

        // Fetch concurrently. One at a time, YouTube's 135 declared faces
        // took 23s — most of the page's 31s and past the real-site board's
        // 30s LOADS budget. Collect in completion order to keep the slots busy,
        // then apply in declaration order (several faces can share a cache key).
        use futures::stream::{self, StreamExt};
        const MAX_IN_FLIGHT: usize = 16;
        let loader = &self.loader;
        let deadline = self.subresource_deadline();
        let referrer = self.subresource_referrer(id);
        let referrer = &referrer;
        let inspector = self.views.get(&id).map(|v| v.inspector.clone());
        let inspector = &inspector;
        let fetches = targets.into_iter().enumerate().map(|(index, (key, family, url))| async move {
            info!(%family, url = %url_for_log(&url), "Loading web font");
            let load = async {
                let guard = inspector
                    .as_ref()
                    .and_then(|i| i.begin_request(&url, "GET", ResourceType::Font, Some("css")))
                    .map(|g| g.over_budget_at(deadline, "subresource budget spent"));
                match loader.fetch(referrer.get_for(url.clone(), RequestDestination::Font)).await {
                    Ok(response) if response.ok() => {
                        let received = guard.map(|g| g.received(&response));
                        match response.bytes().await {
                            Ok(bytes) => {
                                if let Some(received) = received {
                                    received.read(bytes.len());
                                }
                                Ok(bytes.to_vec())
                            }
                            Err(e) => {
                                if let Some(received) = received {
                                    received.fail(FailureStage::Connect, "body cut off");
                                }
                                Err(format!("Failed to read web font body: {e:?}"))
                            }
                        }
                    }
                    Ok(response) => {
                        if let Some(guard) = guard {
                            guard.received(&response).unread();
                        }
                        Err(format!("Failed to fetch web font: status {}", response.status))
                    }
                    Err(e) => {
                        inspector::fail_net(guard, &e);
                        Err(format!("Failed to fetch web font: {e:?}"))
                    }
                }
            };
            let outcome = tokio::time::timeout_at(deadline, load)
                .await
                .unwrap_or_else(|_| Err("Web font over the subresource budget".to_string()));
            (index, key, family, url, outcome)
        });
        let mut fetched: Vec<_> = stream::iter(fetches)
            .buffer_unordered(MAX_IN_FLIGHT)
            .collect()
            .await;

        fetched.sort_unstable_by_key(|entry| entry.0);
        let mut loaded = 0;
        for (_, key, family, url, outcome) in fetched {
            match outcome {
                Ok(bytes) => {
                    self.lctx.font_loader.insert_loaded(key, bytes);
                    loaded += 1;
                }
                Err(reason) => {
                    warn!(%family, url = %url_for_log(&url), %reason, "Web font not loaded");
                    self.lctx.font_loader.mark_failed(key);
                }
            }
        }
        loaded
    }

}

impl layout_ctx::LayoutCtx {
    /// Point the text stack at ONE partition's faces. Called before every
    /// layout and paint of a view, so a view only ever sees its own site's
    /// fonts — the registry is a slot the engine swaps, not a shared cache.
    pub(crate) fn install_web_fonts_for(&self, partition: &rustkit_layout::TopLevelSite) {
        let faces = self.font_loader.faces_for(partition);
        // The tag names the installed set; the loader only ever grows a
        // partition, so partition + count identifies it exactly.
        let tag = format!("{}#{}", partition.as_str(), faces.len());
        let accepted = rustkit_layout::webfonts::install(&tag, &faces);
        if accepted < faces.len() {
            debug!(
                partition = partition.as_str(),
                rejected = faces.len() - accepted,
                "web font face(s) rejected by the platform (unsupported container or bad data)"
            );
        }
    }
}


impl layout_ctx::LayoutCtx {
    /// Loaded faces in the partition of the view being built (the opaque one
    /// for a view-less build).
    pub(crate) fn web_font_count(&self) -> usize {
        let base = self.building_url();
        self.font_loader.faces_for(&Engine::font_partition(base.as_ref())).len()
    }
}

impl Engine {

    pub(crate) fn install_web_fonts(&self, id: EngineViewId) {
        let base = self.views.get(&id).and_then(|v| v.url.as_ref());
        self.lctx.install_web_fonts_for(&Self::font_partition(base));
        // ROOT-REM (R1 nit 2 on #1408): `rem` is per thread too. The frames that paint over boxes
        // already laid out (an animation frame, an element scroll) and the glyph raster come here
        // without a layout, after another view's layout set its own `rem`.
        if let Some(view) = self.views.get(&id) {
            install_view_root_font(&view.lay);
        }
    }

}

impl layout_ctx::LayoutCtx {
    /// Extract CSS variables from :root rules.
    pub(crate) fn extract_css_variables(&self, stylesheets: &[Stylesheet]) -> HashMap<String, String> {
        let mut variables = HashMap::new();

        for stylesheet in stylesheets {
            for rule in &stylesheet.rules {
                // Not per element: an `@container` rule's custom properties
                // would reach every element, inside the container or not.
                if !rule.container.is_empty() {
                    continue;
                }
                // Custom properties are collected document-wide, from rules
                // that select the root element. A selector list counts when
                // any of its items is `:root` or `html`: facebook declares
                // its whole palette on `:root, .__fb-light-mode:root,
                // .__fb-light-mode`, which an exact `== ":root"` test skipped.
                if selects_the_root(&rule.selector) {
                    for decl in &rule.declarations {
                        // CSS custom properties start with --
                        if decl.property.starts_with("--") {
                            // Extract the string value from PropertyValue
                            let value_str = match &decl.value {
                                rustkit_css::PropertyValue::Specified(s) => s.clone(),
                                rustkit_css::PropertyValue::Inherit => "inherit".to_string(),
                                rustkit_css::PropertyValue::Initial => "initial".to_string(),
                            };
                            variables.insert(decl.property.clone(), value_str);
                        }
                    }
                }
            }
        }

        debug!(count = variables.len(), "Extracted CSS variables");
        variables
    }

    /// Resolve CSS variable references in a value.
    ///
    /// Substitution is recursive (a variable's value may itself use `var()`)
    /// and cycle-safe: a variable that is already being resolved higher up
    /// the chain is treated as missing, so its `var()` falls back (CSS
    /// Variables 1 §2.3, cycles make the property invalid at computed-value
    /// time). The previous loop re-scanned its own output, so a
    /// self-reference such as carvana.com's
    /// `--spacing-xs: var(--spacing-xs, .125rem)` substituted forever and hung
    /// the first style pass. Fallbacks are delimited by balanced parentheses,
    /// and the expanded length is capped so fan-out chains cannot grow without
    /// bound.
    /// `resolve_css_variables`, or `None` when the value is invalid at
    /// computed-value time: a `var()` whose variable is unset, invalid or in
    /// a cycle, with no fallback (CSS Variables 1 §3).
    pub(crate) fn resolve_css_variables_or_invalid(
        &self,
        value: &str,
        css_vars: &dyn VarSource,
    ) -> Option<String> {
        if next_var(value).is_none() {
            return Some(resolve_light_dark(value.to_string()));
        }
        let mut invalid = false;
        let out = substitute_css_vars(value, css_vars, None, &mut invalid);
        (!invalid).then(|| resolve_light_dark(out))
    }

    /// A variable can exist but substitute an invalid size, including
    /// the empty token stream. That declaration still wins and resets the
    /// size. Leave literal values to the ordinary parser and defer ch to
    /// the font-aware pass.
    pub(crate) fn resolve_declaration(&self, name: &str, raw: &str, vars: &dyn VarSource) -> Option<String> {
        let value = self.resolve_css_variables_or_invalid(raw, vars)?;
        if matches!(name, "width" | "height" | "inline-size" | "block-size")
            && next_var(raw).is_some()
            && !has_ch_unit(&value)
            && parse_size_length(value.trim()).is_none()
            && !value.trim().eq_ignore_ascii_case("inherit")
            && !(matches!(name, "width" | "inline-size") && is_width_keyword(value.trim()))
        {
            return None;
        }
        Some(value)
    }

    /// A declaration invalid at computed-value time computes as `unset`
    /// (CSS Variables 1 §3): the parent's value for an inherited property,
    /// the initial value otherwise. It still wins the cascade, so an
    /// earlier `width: 50px` does not survive `width: var(--missing)`.
    pub(crate) fn apply_invalid_at_computed_value_time(
        &self,
        style: &mut ComputedStyle,
        parent: Option<&ComputedStyle>,
        property: &str,
    ) {
        let keyword = if is_inherited_property(property) { "inherit" } else { "initial" };
        self.apply_cascaded(style, parent, property, keyword);
    }

    pub(crate) fn resolve_css_variables(&self, value: &str, css_vars: &dyn VarSource) -> String {
        if next_var(value).is_none() {
            return resolve_light_dark(value.to_string());
        }
        resolve_light_dark(substitute_css_vars(value, css_vars, None, &mut false))
    }
}

#[cfg(test)]
impl Engine {
    pub(crate) fn element_custom_properties(
        inherited: &Arc<CustomProperties>,
        declared: &[(&str, Option<&str>)],
    ) -> Arc<CustomProperties> {
        custom_properties::resolve(inherited, declared, None)
    }
}
