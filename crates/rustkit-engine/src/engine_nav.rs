use super::*;

impl Engine {
    /// The default action of a click on a link: the URL to load, or `None`
    /// when there is nothing to load because the link was handled here. A
    /// URL that differs from the document's only in its fragment scrolls
    /// this document, and a `javascript:` URL runs its script.
    pub(crate) fn follow_link_at_point(&mut self, id: EngineViewId, viewport_x: f32, viewport_y: f32) -> Option<String> {
        if let Some(url) = self.link_at_point(id, viewport_x, viewport_y) {
            // A link aimed at another target opens a tab (WINDOW-OPEN): it spends the
            // click's user activation and is queued for `take_open_requests`. A `_blank`
            // link gives no opener unless `rel=opener`; a named target does, unless
            // `rel` says noopener or noreferrer (Chrome 148). It used to load here.
            if let Some((target, rel)) = self.link_target_at_point(id, viewport_x, viewport_y) {
                if opens_elsewhere(&target) {
                    let opener = opener_for(&target, &rel);
                    if let Some(bindings) = self.views.get(&id).and_then(|v| v.live_bindings()) {
                        if bindings.consume_user_activation() {
                            bindings.request_open(&url, opener, "link");
                        } else {
                            bindings.note_blocked_popup(&url);
                        }
                    }
                    return None;
                }
            }
            return match self.fragment_of_this_document(id, &url) {
                Some(target) => {
                    self.navigate_to_fragment(id, target);
                    None
                }
                None => Some(url),
            };
        }
        if let Some(script) = self.javascript_href_at_point(id, viewport_x, viewport_y) {
            if let Err(e) = self.execute_script(id, &script) {
                debug!(?id, ?e, "javascript: link threw");
            }
        }
        None
    }

    /// The `target` and `rel` of the link (`<a href>` or `<area href>`) at a VIEWPORT
    /// point, empty when it has none; `None` when the point is on no link element.
    pub(crate) fn link_target_at_point(&self, id: EngineViewId, viewport_x: f32, viewport_y: f32) -> Option<(String, String)> {
        let raw = self.element_at_point(id, viewport_x, viewport_y)?;
        self.element_chain(id, raw).into_iter().find_map(|n| {
            let node = self.node(id, n)?;
            let tag = node.tag_name()?;
            if !(tag.eq_ignore_ascii_case("a") || tag.eq_ignore_ascii_case("area")) || node.get_attribute("href").is_none() {
                return None;
            }
            let attr = |name: &str| node.get_attribute(name).map(str::to_string).unwrap_or_default();
            Some((attr("target"), attr("rel")))
        })
    }

    /// The referrer policy of the link at a VIEWPORT point, when it has its own: `rel=noreferrer` is
    /// no-referrer, else a valid `referrerpolicy` (Chrome 148, chrome-148.json `/link-noref`, `/link-nrp`,
    /// `/link-origin`).
    pub(crate) fn link_referrer_policy_at_point(&self, id: EngineViewId, viewport_x: f32, viewport_y: f32) -> Option<ReferrerPolicy> {
        let raw = self.element_at_point(id, viewport_x, viewport_y)?;
        self.element_chain(id, raw).into_iter().find_map(|n| {
            let node = self.node(id, n)?;
            let tag = node.tag_name()?;
            if !(tag.eq_ignore_ascii_case("a") || tag.eq_ignore_ascii_case("area")) || node.get_attribute("href").is_none() {
                return None;
            }
            Some(link_referrer_policy(node.get_attribute("rel"), node.get_attribute("referrerpolicy")))
        })?
    }

    /// `url` parsed, when it has a fragment and is otherwise the view's URL.
    pub(crate) fn fragment_of_this_document(&self, id: EngineViewId, url: &str) -> Option<Url> {
        let mut document = self.views.get(&id)?.url.clone()?;
        let target = Url::parse(url).ok()?;
        target.fragment()?;
        let mut bare = target.clone();
        bare.set_fragment(None);
        document.set_fragment(None);
        (bare == document).then_some(target)
    }

    /// Navigate to a fragment of the current document (HTML §7.4.2.3.3,
    /// §7.4.6.4): make `target` the URL and tell script, which scrolls to
    /// what it names (web_scroll.js) and fires `hashchange`.
    pub(crate) fn navigate_to_fragment(&mut self, id: EngineViewId, target: Url) {
        let Some(view) = self.views.get_mut(&id) else {
            return;
        };
        debug!(?id, %target, "Navigating to a fragment");
        // The URL is an argument, not script source.
        let href = target.as_str().to_string();
        view.url = Some(target);
        if let Err(e) = self.execute_host_turn(id, "return __rk.fragmentNavigation(__a[0]);", &[&href]) {
            debug!(?id, ?e, "hashchange listener threw");
        }
    }

    /// A page loaded with a fragment opens at what it names, unless the page
    /// or the user has already moved the window.
    pub(crate) fn scroll_to_loaded_fragment(&mut self, id: EngineViewId) {
        let due = self.views.get(&id).is_some_and(|view| {
            view.scroll_offset == (0.0, 0.0) && view.url.as_ref().is_some_and(|url| url.fragment().is_some())
        });
        if due {
            if let Err(e) = self.execute_host_turn(id, "return __rk.scrollToLocationFragment();", &[]) {
                debug!(?id, ?e, "scroll to the loaded fragment threw");
            }
        }
    }

    /// The top border edge of the first box `node` generated, in document
    /// coordinates.
    #[cfg(test)]
    pub(crate) fn box_top(b: &LayoutBox, node: usize) -> Option<f32> {
        if b.node_id == Some(node) {
            return Some(b.dimensions.border_box().y);
        }
        b.children.iter().find_map(|c| Self::box_top(c, node))
    }

    /// The script of the `javascript:` link under the point, if any. Such
    /// a link has no `link_href` in the layout, so the DOM is asked.
    pub(crate) fn javascript_href_at_point(&self, id: EngineViewId, viewport_x: f32, viewport_y: f32) -> Option<String> {
        let view = self.views.get(&id)?;
        let hit = Self::hit_at(view, viewport_x, viewport_y)?;
        let mut node = view.document.as_ref()?.get_node(rustkit_dom::NodeId::new(hit.node_id?))?;
        loop {
            if let NodeType::Element { tag_name, attributes, .. } = &node.node_type {
                if tag_name.eq_ignore_ascii_case("a") {
                    let href = attributes.get("href")?.trim();
                    let scheme = href.get(.."javascript:".len())?;
                    return scheme
                        .eq_ignore_ascii_case("javascript:")
                        .then(|| String::from_utf8_lossy(&percent_decode(&href[scheme.len()..])).into_owned());
                }
            }
            node = node.parent()?;
        }
    }

    /// Where the page's own script asked this view to go since the last
    /// call: `location.href = url` (and `assign`, `replace`,
    /// `window.location = url`), `link.click()`, `form.submit()`, or a
    /// submit made outside the user's click (a timer's `button.click()` or
    /// `requestSubmit()`). The engine does not navigate; the embedder that
    /// owns the view loads the URL. The live app asks every turn. A capture
    /// never asks, so a page that redirects itself is captured as it was.
    ///
    /// When script asked more than once, the last request of each kind is
    /// kept, and a URL wins over a form.
    pub fn take_script_navigation(&mut self, id: EngineViewId) -> Option<String> {
        self.take_script_navigation_with_replace(id).map(|(url, _)| url)
    }

    /// [`Self::take_script_navigation`], with whether the navigation
    /// replaces the current history entry instead of adding one:
    /// `location.replace()`, `location.reload()`, the document's own URL
    /// again and `<meta http-equiv=refresh>` do, as in Chrome, so Back does
    /// not return to the page that reloaded or refreshed itself.
    pub fn take_script_navigation_with_replace(&mut self, id: EngineViewId) -> Option<(String, bool)> {
        let taken = self.take_script_navigation_inner(id);
        // A link's own referrer policy, taken with its request (an invalid one leaves the page's). It is
        // always taken, so none is left for a later one, and it counts only for a navigation request: a
        // form's submission keeps the page's policy.
        let own = self
            .views
            .get(&id)
            .and_then(|v| v.live_bindings())
            .and_then(|b| b.take_navigation_referrer_policy())
            .and_then(|p| p.parse::<ReferrerPolicy>().ok());
        let (url, replace, requested) = taken?;
        self.hold_nav_initiator(id, &url, own.filter(|_| requested));
        Some((url, replace))
    }

    /// The navigation script asked for, with whether it replaces the entry and whether it was a navigation
    /// request (else a form's submission).
    pub(crate) fn take_script_navigation_inner(&mut self, id: EngineViewId) -> Option<(String, bool, bool)> {
        let bindings = self.views.get(&id)?.live_bindings()?;
        let requested = bindings.take_navigation_requests_with_replace().pop();
        let submit = bindings.take_submit_requests().pop();
        if let Some((url, replace)) = requested {
            return Some((url, replace, true));
        }
        let (form, submitter) = submit?;
        let form = self
            .views
            .get(&id)?
            .document
            .as_ref()?
            .get_node(rustkit_dom::NodeId::new(form))?;
        self.form_submission(id, &form, submitter)
            .and_then(|sub| self.submission_here(id, sub))
            .map(|url| (url, false, false))
    }

    /// Hold who started the navigation to `url` for its load (NAV-INITIATOR-METADATA): this page, its
    /// referrer policy, and whether it has transient user activation now. The embedder loads the URL it
    /// was handed next; any other load (typed, history) has no initiator and reads as the user's.
    /// `own`: the link's referrer policy, over the page's.
    pub(crate) fn hold_nav_initiator(&mut self, id: EngineViewId, url: &str, own: Option<ReferrerPolicy>) {
        let referrer = self.subresource_referrer(id);
        let Some(view) = self.views.get(&id) else { return };
        let (Ok(url), Some(from)) = (Url::parse(url), referrer.url.clone()) else { return };
        let user = view.bindings.as_ref().is_some_and(|b| b.has_transient_activation());
        *view.nav_initiator.borrow_mut() = Some(NavInitiator {
            url,
            from,
            policy: own.unwrap_or(referrer.policy),
            user,
            armed_at: std::time::Instant::now(),
            after_nav: view.navs_begun,
        });
    }

    /// The tabs the page asked to open since the last call, oldest first (WINDOW-OPEN):
    /// `window.open`, and links and forms aimed at another target. Popups refused for
    /// want of a user activation are logged here (`Blocked popup`) and not returned.
    pub fn take_open_requests(&mut self, id: EngineViewId) -> Vec<OpenRequest> {
        let Some(bindings) = self.views.get(&id).and_then(|v| v.live_bindings()) else {
            return Vec::new();
        };
        let (requests, blocked) = bindings.take_open_requests();
        let mut posts = self.views.get(&id).map(|v| std::mem::take(&mut *v.open_posts.borrow_mut())).unwrap_or_default();
        for url in blocked {
            info!(?id, url = %console_log::brief_place(&url), "Blocked popup: no user activation");
        }
        requests
            .into_iter()
            .map(|r| {
                let frames: Vec<String> = r
                    .frames
                    .iter()
                    .take(3)
                    .map(|f| {
                        format!(
                            "{}@{}:{}:{}",
                            f.function.as_deref().unwrap_or("<anonymous>"),
                            console_log::brief_place(&f.at.path),
                            f.at.line,
                            f.at.column
                        )
                    })
                    .collect();
                let initiator = if frames.is_empty() {
                    format!("kind={}", r.kind)
                } else {
                    format!("kind={} frames={}", r.kind, frames.join(" < "))
                };
                let post = (r.kind == "form")
                    .then(|| posts.iter().position(|(url, _)| *url == r.url))
                    .flatten()
                    .map(|at| posts.remove(at).1);
                OpenRequest { url: r.url, opener: r.opener, initiator, post }
            })
            .collect()
    }

    /// A submission's URL when it navigates this page. One aimed at another target is
    /// a new tab instead (WINDOW-OPEN): it spends the page's user activation and is
    /// queued for [`Self::take_open_requests`], or is refused without one, as Chrome 148
    /// does. Its opener follows the form's `rel` as a link's does: none for `_blank`
    /// unless `rel=opener`, one for a named target unless `noopener` or `noreferrer`.
    pub(crate) fn submission_here(&self, id: EngineViewId, sub: rustkit_dom::forms::FormSubmission) -> Option<String> {
        let policy = self.subresource_referrer(id).policy;
        if !opens_elsewhere(&sub.target) {
            return Some(self.arm_submission(id, sub));
        }
        let Some(view) = self.views.get(&id) else {
            return None;
        };
        let Some(bindings) = view.live_bindings() else {
            return None;
        };
        if !bindings.consume_user_activation() {
            bindings.note_blocked_popup(&sub.url);
            return None;
        }
        // A POST goes to the new tab with its body (Chrome 148), armed on this view: the
        // app's single content view loads the new tab's URL next. One that cannot be
        // sent is refused, never turned into a GET without its body.
        let url = sub.url.clone();
        let opener = opener_for(&sub.target, &sub.rel);
        if sub.is_post() {
            let post = match (sub.body.clone(), sub.content_type.clone(), view.url.clone()) {
                (Some(body), Some(content_type), Some(from)) if Url::parse(&url).is_ok() => {
                    OpenPost { body, content_type, from, policy }
                }
                _ => {
                    info!(?id, url = %console_log::brief_place(&url), "Form POST to a new tab refused: no body or page address to send it with");
                    return None;
                }
            };
            view.open_posts.borrow_mut().push((url.clone(), post));
        }
        self.arm_submission(id, sub);
        bindings.request_open(&url, opener, "form");
        None
    }

    /// Arm `post` for the next load of `url` in view `id` (WINDOW-OPEN): for an embedder
    /// that loads a form's new tab ([`OpenRequest::post`]) in a view other than the one
    /// that asked. That load sends the body, its Content-Type, Origin and Referer.
    pub fn arm_open_post(&self, id: EngineViewId, url: &str, post: OpenPost) -> bool {
        let (Some(view), Ok(url)) = (self.views.get(&id), Url::parse(url)) else {
            return false;
        };
        *view.armed_post.borrow_mut() = Some(ArmedPost {
            url,
            body: post.body,
            content_type: post.content_type,
            from: post.from,
            policy: post.policy,
            armed_at: std::time::Instant::now(),
            after_nav: view.navs_begun,
        });
        true
    }

    /// Forget the POST armed for the next load of `url` in view `id` ([`Self::arm_open_post`],
    /// or a form's submission to a new tab): that tab loads in another view (WINDOW-OPEN with a
    /// view per tab). Whether one was armed for `url`.
    pub fn disarm_open_post(&self, id: EngineViewId, url: &str) -> bool {
        let (Some(view), Ok(url)) = (self.views.get(&id), Url::parse(url)) else {
            return false;
        };
        let mut armed = view.armed_post.borrow_mut();
        if armed.as_ref().is_some_and(|post| post.url == url) {
            *armed = None;
            return true;
        }
        false
    }

    /// [`Self::take_script_navigation_with_replace`], with what asked for it: the kind
    /// and the page's innermost frames (NAV-FORMS), for the embedder's log.
    pub fn take_script_navigation_detail(&mut self, id: EngineViewId) -> Option<ScriptNavigation> {
        let (url, replace) = self.take_script_navigation_with_replace(id)?;
        let (navigation, submission) = self
            .views
            .get(&id)
            .and_then(|v| v.live_bindings())
            .map(|b| b.take_navigation_initiators())
            .unwrap_or_default();
        // A URL wins over a form (`take_script_navigation_with_replace`): with a
        // navigation taken, the URL is its.
        let (kind, frames) = match navigation {
            Some((kind, frames)) => (
                match kind.as_str() {
                    "link" => "link",
                    "replace" => "replace",
                    "reload" => "reload",
                    "refresh" => "refresh",
                    "open" => "open",
                    _ => "assign",
                },
                frames,
            ),
            None => ("form", submission.unwrap_or_default()),
        };
        let frames = frames
            .iter()
            .take(3)
            .map(|f| {
                format!(
                    "{}@{}:{}:{}",
                    f.function.as_deref().unwrap_or("<anonymous>"),
                    console_log::brief_place(&f.at.path),
                    f.at.line,
                    f.at.column
                )
            })
            .collect();
        Some(ScriptNavigation { url, replace, kind, frames })
    }

    /// The last form script asked to submit since the previous call, with
    /// its submitter (raw NodeIds).
    pub(crate) fn take_submit_request(&self, id: EngineViewId) -> Option<(usize, Option<usize>)> {
        self.views.get(&id)?.live_bindings()?.take_submit_requests().pop()
    }

    /// A load's safe point (LAT15): lend the engine to `serve`, then yield
    /// so the load's poll loop publishes what that changed.
    ///
    /// The load reaches one after its first layout, once a frame while its
    /// images arrive, and between page scripts. No script of the load is
    /// running and the view holds its document, bindings and layout, so the
    /// window's input, resizes, evals and devtools reads run as they would
    /// on a live turn, each as its own W-gate entry. A cancelled load serves
    /// nothing. A command that asked to leave the page cancels this load:
    /// the window loads the page asked for, and this one fires no `load`.
    ///
    /// The style memo spans two of the load's builds on the promise that
    /// no script runs between them; anything served breaks that promise,
    /// so the memo is put aside while serving and dropped if anything ran.
    pub(crate) async fn safe_point(&mut self, id: EngineViewId, watch: &NavWatch, serve: &mut Option<&mut ServeFn<'_>>) {
        let Some(serve) = serve.as_deref_mut() else {
            return;
        };
        if self.nav_superseded(id, watch.nav_id) {
            return;
        }
        let served = {
            let _hold = wgate::suspend_hold();
            let mut memo = StyleMemoAside::take();
            let _serving = ServingScope::enter();
            let served = serve(self);
            if served.ran {
                memo.0 = None;
            }
            served
        };
        if served.leave {
            debug!(?id, nav_id = watch.nav_id, "A command at a safe point left the page: the load ends");
            watch.canceller.cancel_nav(watch.nav_id);
        }
        tokio::task::yield_now().await;
    }

    pub async fn load_url(&mut self, id: EngineViewId, url: Url) -> Result<(), EngineError> {
        self.begin_view_visit(id, url.host_str());
        let _hold = wgate::hold("load");
        self.load_url_with_disposition(id, url, false, false, None, None)
            .await
            .map(|_| ())
    }

    /// Load `url` through `DOMContentLoaded`, then return while an inserted
    /// script is still arriving.
    ///
    /// [`LoadYield::Complete`] is [`Engine::load_url`]: `window` `load` has
    /// fired and `PageLoaded` was sent. A page that inserted no external
    /// script during the parse or `DOMContentLoaded` always completes here.
    /// [`LoadYield::Yielded`] means `readyState` is `interactive` and the
    /// chain is still queued. Each later [`Engine::pump_live`] runs at most
    /// one arrived script. When the chain is idle that turn fires
    /// `readystatechange` / `complete` and `window` `load`, runs the timer
    /// horizon and any script the load handler inserted, then sends
    /// `PageLoaded`. A newer navigation abandons the chain and does not
    /// fire `load`.
    pub async fn load_url_yielding(
        &mut self,
        id: EngineViewId,
        url: Url,
    ) -> Result<LoadYield, EngineError> {
        self.begin_view_visit(id, url.host_str());
        let _hold = wgate::hold("load");
        self.load_url_with_disposition(id, url, false, true, None, None)
            .await
    }

    /// [`Engine::load_url_yielding`] for a navigation id the window already
    /// allocated. A stale id (a newer one exists, or this one was cancelled)
    /// loads nothing.
    pub async fn load_url_yielding_as(
        &mut self,
        id: EngineViewId,
        url: Url,
        nav_id: u64,
    ) -> Result<LoadYield, EngineError> {
        self.begin_view_visit(id, url.host_str());
        let _hold = wgate::hold("load");
        self.load_url_with_disposition(id, url, false, true, Some(nav_id), None)
            .await
    }

    /// [`Engine::load_url_yielding`] (`nav_id` `None`) or
    /// [`Engine::load_url_yielding_as`], lending the engine to `serve` at
    /// the load's safe points (LAT15; see [`Engine::safe_point`]). The
    /// content thread passes the half of its endpoint that applies the
    /// window's commands.
    pub(crate) async fn load_url_serving(
        &mut self,
        id: EngineViewId,
        url: Url,
        nav_id: Option<u64>,
        serve: Option<&mut ServeFn<'_>>,
    ) -> Result<LoadYield, EngineError> {
        wgate::begin_visit(id.raw(), url.host_str());
        let _hold = wgate::hold("load");
        self.load_url_with_disposition(id, url, false, true, nav_id, serve)
            .await
    }

    /// Load a URL, optionally REPLACING the current history entry instead of
    /// pushing a new one.
    ///
    /// `replace = true` is how history traversal works end to end: go_back /
    /// go_forward / reload move the SessionHistory cursor (or keep it, for
    /// reload) and then arrive here as a replace-load against the entry they
    /// landed on. Replacing an entry with its own URL is a no-op that
    /// PRESERVES the entry's state objects — which is exactly why traversal
    /// must never come through the pushing path: pushing would truncate the
    /// forward stack the user is trying to walk.
    pub(crate) async fn load_url_with_disposition(
        &mut self,
        id: EngineViewId,
        url: Url,
        replace: bool,
        yield_inserted: bool,
        preset_nav: Option<u64>,
        serve: Option<&mut ServeFn<'_>>,
    ) -> Result<LoadYield, EngineError> {
        let result = self
            .load_url_with_disposition_inner(id, url, replace, yield_inserted, preset_nav, serve)
            .await;
        // The load's own layouts had their images looked for by the load,
        // or were cancelled with it: not the live loop's to fetch. A yielded
        // tail's later layouts happen on live turns, which plan their own.
        if let Some(view) = self.views.get_mut(&id) {
            view.images_planned_for = view.frame_generation;
        }
        result
    }

    pub(crate) async fn load_url_with_disposition_inner(
        &mut self,
        id: EngineViewId,
        url: Url,
        replace: bool,
        yield_inserted: bool,
        preset_nav: Option<u64>,
        serve: Option<&mut ServeFn<'_>>,
    ) -> Result<LoadYield, EngineError> {
        debug_assert!(!serving(), "a load started at another load's safe point");
        let _turn = rustkit_js::DiagTurn::enter("load");
        if let Some(nav_id) = preset_nav {
            let newest = self.nav_seq.load(Ordering::Acquire);
            let current = self.views.get(&id).map(|view| view.nav_id).unwrap_or(0);
            let cancelled = self
                .views
                .get(&id)
                .is_some_and(|view| view.control.nav_cancelled(nav_id));
            if nav_id == 0 || newest > nav_id || nav_id < current || cancelled {
                debug!(?id, nav_id, "Navigation rejected before it started");
                return Ok(LoadYield::Complete);
            }
        }
        let view = self
            .views
            .get_mut(&id)
            .ok_or(EngineError::ViewNotFound(id))?;

        info!(?id, url = %url_for_log(&url), replace, "Loading URL");
        debug!(?id, %url, "Loading URL (whole)");

        // A load still in progress is left for this one.
        if view.navigation.is_loading() {
            view.inspector.emit_with(|inspector| InspectorEvent::LoadEndedEarly {
                url: view.url.as_ref().map(|u| inspector.url(u)),
                reason: EndReason::NavigatedAway,
                detail: "another navigation started".into(),
            });
        }
        view.inspector.navigation_started(Some(&url));

        // Start navigation
        let request = if replace {
            NavigationRequest::new(url.clone()).with_replace()
        } else {
            NavigationRequest::new(url.clone())
        };
        view.navigation
            .start_navigation(request)
            .map_err(|e| EngineError::NavigationError(e.to_string()))?;

        // This load's navigation, taken BEFORE the first await. A newer
        // load, Stop, or a cancel from another thread makes it stale, and
        // a stale load must not touch view state (M3b). A preset id the
        // window has already replaced loads nothing.
        let watch = match preset_nav {
            Some(nav_id) => self.begin_nav_as(id, nav_id)?,
            None => self.begin_nav(id)?,
        };
        if preset_nav.is_some() && self.nav_superseded(id, watch.nav_id) {
            debug!(?id, nav_id = watch.nav_id, "Navigation rejected: stale");
            return Ok(LoadYield::Complete);
        }
        rustkit_js::set_diag_nav(watch.nav_id);
        console_log::doc(
            "navigation-start",
            &format!("url={}", console_log::brief_url(url.as_str())),
        );
        let mut in_progress =
            LoadInProgress::begin(watch.canceller.control().clone(), watch.nav_id);
        // Boxed: the load's state is large, and the debug build's stack
        // is not.
        let result = Box::pin(self.load_url_for_nav(id, url, &watch, yield_inserted, serve)).await;
        if !self.nav_superseded(id, watch.nav_id)
            && self
                .views
                .get(&id)
                .is_some_and(|view| view.load_tail == Some(watch.nav_id))
        {
            // The tail fires `load` and sends `PageLoaded` from a later live
            // turn. Until then a Stop still sees this load in progress.
            in_progress.handed_off = true;
            return Ok(LoadYield::Yielded);
        }
        if self
            .views
            .get(&id)
            .is_some_and(|view| view.load_tail == Some(watch.nav_id))
        {
            self.abandon_load_tail(id, watch.nav_id);
        }
        if self.nav_superseded(id, watch.nav_id) {
            self.load_cancelled(id, watch.nav_id);
        }
        result.map(|_| LoadYield::Complete)
    }

    /// The rest of [`Engine::load_url_with_disposition`], for navigation
    /// `watch.nav_id`.
    pub(crate) async fn load_url_for_nav(
        &mut self,
        id: EngineViewId,
        url: Url,
        watch: &NavWatch,
        yield_inserted: bool,
        mut serve: Option<&mut ServeFn<'_>>,
    ) -> Result<(), EngineError> {
        let generation = watch.nav_id;

        // Emit event
        let _ = self.event_tx.send(EngineEvent::NavigationStarted {
            view_id: id,
            url: url.clone(),
        });

        // Fetch the URL
        // A form POST armed for this URL (POST-NAVIGATION) goes out as a POST. Whatever was armed
        // is taken either way: the next load is the POST or it is not, never a later one.
        let armed = self
            .views
            .get(&id)
            .and_then(|view| view.armed_post.borrow_mut().take())
            .filter(|armed| armed.url == url && armed.armed_at.elapsed() < ARMED_POST_TTL);
        // The next navigation of the view and no other: this one began after the arming, so the
        // count is one more. Anything that began in between (a cancelled load, a tab or about
        // page) left it behind, and Back to the URL later is a GET, not a second purchase.
        let armed = armed.filter(|armed| {
            self.views.get(&id).is_some_and(|view| view.navs_begun == armed.after_nav + 1)
        });
        let method = if armed.is_some() { "POST" } else { "GET" };
        // Who started this navigation, if the page did (NAV-INITIATOR-METADATA), taken like the armed POST:
        // for this URL, the view's next navigation, within the TTL.
        let initiator = self
            .views
            .get(&id)
            .and_then(|view| {
                let taken = view.nav_initiator.borrow_mut().take();
                taken.filter(|i| {
                    i.url == url && i.armed_at.elapsed() < ARMED_POST_TTL && view.navs_begun == i.after_nav + 1
                })
            });
        let request = match armed {
            Some(armed) => {
                let mut request = Request::post(url.clone(), bytes::Bytes::from(armed.body));
                if let Ok(value) = http::HeaderValue::from_str(&armed.content_type) {
                    request = request.header(http::header::CONTENT_TYPE, value);
                }
                // The page's referrer policy holds for a POST as for a GET, and decides its Origin
                // (POST-FORM-REFERRER).
                let origin = post_origin(armed.policy, &armed.from, &url);
                if let Ok(value) = http::HeaderValue::from_str(&origin) {
                    request = request.header(http::header::ORIGIN, value);
                }
                // A form the user submitted is user-activated (Chrome 148); one held without an initiator
                // (a form aimed at a new tab, armed by the embedder) stays as before.
                request.user_activation = initiator.as_ref().is_none_or(|i| i.user);
                request.referrer(armed.from).referrer_policy(armed.policy)
            }
            None => match &initiator {
                Some(i) => {
                    let mut request = Request::get(url.clone()).referrer(i.from.clone()).referrer_policy(i.policy);
                    request.user_activation = i.user;
                    request
                }
                None => Request::get(url.clone()),
            },
        }
        .destination(RequestDestination::Document);
        let view = self.views.get(&id).ok_or(EngineError::ViewNotFound(id))?;
        let guard = view
            .inspector
            .begin_request(&url, method, ResourceType::Document, Some("navigation"))
            .map(|g| g.dropped_as(FailureStage::Cancelled, "navigation superseded"));
        let doc_fetch = wgate::bucket(wgate::HoldBucket::DocFetch);
        let Some(fetched) = watch.unless_cancelled(self.loader.fetch(request)).await else {
            debug!(?id, %url, "Navigation cancelled during the document fetch");
            return Ok(());
        };
        let response = match fetched {
            Ok(response) => response,
            Err(e) => {
                inspector::fail_net(guard, &e);
                if let Some(view) = self.views.get(&id) {
                    view.inspector.emit_with(|inspector| InspectorEvent::LoadEndedEarly {
                        url: Some(inspector.url(&url)),
                        reason: EndReason::Failed,
                        detail: inspector::net_error_kind(&e).into(),
                    });
                }
                return Err(e.into());
            }
        };

        if let (Some(view), Some(_)) = (self.views.get(&id), &guard) {
            let chain: Vec<(Url, u16)> = response
                .redirect_chain
                .iter()
                .map(|(from, status)| (from.clone(), status.as_u16()))
                .collect();
            view.inspector.redirects(&chain, &response.url);
        }
        let received = guard.map(|g| g.received(&response));

        // First await boundary crossed — are we still the current navigation?
        if self.nav_superseded(id, generation) {
            debug!(?id, %url, "Navigation abandoned: superseded or stopped");
            return Ok(());
        }

        // After redirects the document is the last hop's: its location,
        // base URL, history entry and address bar (HTML "navigate"; Fetch
        // keeps the request's fragment when the last hop has none). Until
        // S1 the requested URL was committed, so every relative URL on
        // www.gmail.com's sign-in page was asked of www.gmail.com.
        let url = {
            let last = url_after_redirects(&url, &response.url, !response.redirect_chain.is_empty());
            if last != url {
                debug!(?id, from = %url, to = %last, "Navigation redirected");
                if let Some(view) = self.views.get_mut(&id) {
                    view.navigation.redirected_to(last.clone());
                }
            }
            last
        };

        let status = response.status;
        let header_referrer_policy = response
            .headers
            .get("referrer-policy")
            .and_then(|v| v.to_str().ok())
            .and_then(ReferrerPolicy::parse_header);

        // A 204 or 205 aborts the navigation (HTML, "process a navigate
        // response"): the document on screen stays and keeps running. It
        // is not a failure; the load just ends with nothing committed.
        if matches!(status.as_u16(), 204 | 205) {
            info!(?id, url = %url_for_log(&url), %status, "Navigation answered with no content; the page stays");
            if let Some(received) = received {
                received.read(0);
            }
            if let Some(view) = self.views.get_mut(&id) {
                let _ = view.navigation.fail_navigation(format!("HTTP {status}"));
            }
            return Ok(());
        }

        // A server's error page is a page: the body of a 403 or a 404 is
        // shown like any other document. Only an error response with
        // nothing in it fails the navigation.
        let mut response = Some(response);
        let mut received = received;
        let mut error_page = None;
        if !status.is_success() {
            let body = match response.take() {
                // Decoded like any document (NAV-UTF8-REFUSED): a strict UTF-8 read
                // turned a windows-1252 403 page into '' and failed the load.
                Some(response) => match watch.unless_cancelled(response.html_text()).await {
                    Some(text) => text.map(|(text, _)| text).unwrap_or_default(),
                    None => return Ok(()),
                },
                None => String::new(),
            };
            if let Some(received) = received.take() {
                received.read(body.len());
            }
            if self.nav_superseded(id, generation) {
                debug!(?id, %url, "Navigation abandoned after the body of an error response");
                return Ok(());
            }
            if body.trim().is_empty() {
                let error = format!("HTTP {status}");
                let view = self
                    .views
                    .get_mut(&id)
                    .ok_or(EngineError::ViewNotFound(id))?;
                view.inspector.emit_with(|inspector| InspectorEvent::LoadEndedEarly {
                    url: Some(inspector.url(&url)),
                    reason: EndReason::Failed,
                    detail: error.clone(),
                });
                view.navigation
                    .fail_navigation(error.clone())
                    .map_err(|e| EngineError::NavigationError(e.to_string()))?;

                let _ = self.event_tx.send(EngineEvent::NavigationFailed {
                    view_id: id,
                    url,
                    error,
                });

                return Err(EngineError::NavigationError("HTTP error".into()));
            }
            warn!(?id, url = %url_for_log(&url), %status, bytes = body.len(), "Showing the body of an error response as the page");
            error_page = Some(body);
        }

        // Commit navigation
        let view = self
            .views
            .get_mut(&id)
            .ok_or(EngineError::ViewNotFound(id))?;
        view.navigation
            .commit_navigation()
            .map_err(|e| EngineError::NavigationError(e.to_string()))?;
        // A committed navigation replaces the document; start at the top.
        view.scroll_offset = (0.0, 0.0);
        view.lay.forget_script_restyle();

        let _ = self.event_tx.send(EngineEvent::NavigationCommitted {
            view_id: id,
            url: url.clone(),
        });

        // Parse HTML
        let html = match (error_page, response) {
            (Some(body), _) => body,
            // Decoded by the HTML encoding sniffing algorithm, not as strict UTF-8:
            // a windows-1251 or GBK page failed the load (NAV-UTF8-REFUSED).
            (None, Some(response)) => match watch.unless_cancelled(response.html_text()).await {
                None => {
                    debug!(?id, %url, "Navigation cancelled while its body was read");
                    return Ok(());
                }
                Some(Ok((text, encoding))) => {
                    if encoding != "UTF-8" {
                        debug!(?id, encoding, "Document decoded from a legacy encoding");
                    }
                    if let Some(received) = received.take() {
                        received.read(text.len());
                    }
                    text
                }
                Some(Err(e)) => {
                    if let Some(received) = received.take() {
                        received.fail(FailureStage::Decode, "body could not be read");
                    }
                    return Err(e.into());
                }
            },
            (None, None) => String::new(),
        };

        drop(doc_fetch);
        // Body fully read — still current?
        if self.nav_superseded(id, generation) {
            debug!(?id, %url, "Navigation abandoned after body read");
            return Ok(());
        }
        let parsing = wgate::bucket(wgate::HoldBucket::Parse);
        let document =
            Document::parse_html_scripted(&html, self.config.javascript_enabled)
                .map_err(|e| EngineError::RenderError(e.to_string()))?;
        drop(parsing);
        let document = Rc::new(document);
        load_phase("parse");
        // A cancel that arrived during the parse: the parsed document never
        // replaces the one the view shows.
        if self.nav_superseded(id, generation) {
            debug!(?id, %url, "Navigation abandoned after the parse");
            return Ok(());
        }

        // Get title
        let title = document.title();

        // Store in view
        let view = self
            .views
            .get_mut(&id)
            .ok_or(EngineError::ViewNotFound(id))?;
        view.summarize_relayouts_for_navigation();
        view.url = Some(url.clone());
        view.document = Some(document.clone());
        console_log::doc(
            "document-replace",
            &format!("url={}", console_log::brief_url(url.as_str())),
        );
        view.title = title.clone();
        view.header_referrer_policy = header_referrer_policy;
        view.http_status = Some(status.as_u16());
        view.reset_for_new_document();
        // The commit: the interrupt word is this document's from here, and
        // a cancel now stops its script (M3b). Until this, a cancel ends
        // the load at its next await and leaves the shown page's script.
        view.control.commit_nav(generation);
        console_log::doc(
            "navigation-commit",
            &format!(
                "url={} status={}",
                console_log::brief_url(url.as_str()),
                status.as_u16()
            ),
        );
        // Not laid out yet. Set to whether the first layout waits for the
        // sheets below; a cancel that comes first lays it out
        // (`load_cancelled`), or the frame keeps the previous page's.
        view.initial_layout_deferred = true;
        view.inspector.emit_with(|inspector| InspectorEvent::NavigationCommit {
            url: Some(inspector.url(&url)),
            status: Some(status.as_u16()),
        });
        let inspector = view.inspector.clone();

        // Initialize JavaScript if enabled
        let mut script_policy: Option<Arc<FetchPolicy>> = None;
        if self.config.javascript_enabled {
            let mut js_runtime = JsRuntime::with_config(rustkit_js::JsRuntimeConfig {
                max_job_iterations: microtask_job_cap(&self.config),
                timeout: Some(std::time::Duration::from_millis(self.config.script_budget_ms)),
                ..Default::default()
            })
            .map_err(|e| EngineError::JsError(e.to_string()))?;
            self.apply_host_reentry_limit(&mut js_runtime);
            // Census2x's counter hook, only with HIWAVE_BENCH_HOOKS=1 and the work counters on.
            let bench_hook = work_counters::bench_hook_wanted();
            if bench_hook {
                work_counters::register_bench_hook(&mut js_runtime).map_err(|e| EngineError::JsError(e.to_string()))?;
            }

            let bindings =
                DomBindings::new(js_runtime).map_err(|e| EngineError::JsError(e.to_string()))?;
            if bench_hook {
                bindings.evaluate(work_counters::BENCH_HOOK_JS).map_err(|e| EngineError::JsError(e.to_string()))?;
            }
            // navigator reports the identity this engine's requests send
            // (docs/NETWORK_IDENTITY.md); the profile is already installed.
            if self.config.user_agent != identity::user_agent() {
                bindings
                    .set_user_agent(&self.config.user_agent)
                    .map_err(|e| EngineError::JsError(e.to_string()))?;
            }
            // A capture (animations disabled for determinism) reads a page clock with no real time in it.
            bindings.set_deterministic_clock(self.config.deterministic_page_clock);
            bindings.set_grid_frame_stamps(self.config.grid_frame_stamps);
            bindings.set_armed_max_job_iterations(armed_microtask_job_cap(&self.config));
            // Script's `matches(':focus')` reads the view's focus as the
            // cascade does (CH2.E22).
            let lay = self.views.get(&id).map(|view| view.lay.clone());
            bindings.set_selector_matcher(Rc::new(move |node, selector, checked| {
                // Only a selector that names a focus pseudo-class reads it:
                // a `querySelectorAll` of anything else clones nothing.
                let _focus = lay
                    .as_ref()
                    .filter(|_| selector.contains(":focus"))
                    .map(|lay| WalkFocusScope::enter(lay.focus_chain.borrow().clone(), lay.focus_visible.get()));
                SelectorMatcher.node_matches(node, selector, checked)
            }));
            bindings.set_canvas_text_measurer(Some(canvas_paint::text_measurer()));
            bindings.set_media_can_play(Some(Box::new(media::can_play_type)));
            bindings.set_media_playback(self.media_backend.is_some());
            bindings.set_dialog_handler(Some(self.dialog_forwarder(id)));
            bindings.set_canvas_image_loader(Some(canvas_paint::image_loader(self.lctx.image_manager.clone(), self.lctx.canvas_svgs.clone())));
            if self.config.nested_contexts {
                if let Err(e) = bindings.enable_frames() {
                    warn!(error = %e, "nested browsing contexts: the frame bindings did not install");
                }
            }
            if self.config.webassembly {
                if let Err(e) = bindings.enable_webassembly() {
                    warn!(error = %e, "WebAssembly did not install");
                }
            }
            if let Some(view) = self.views.get_mut(&id) {
                view.canvases = Some(bindings.canvas_source());
            }

            bindings
                .set_document(document.clone())
                .map_err(|e| EngineError::JsError(e.to_string()))?;

            bindings
                .set_location(&url)
                .map_err(|e| EngineError::JsError(e.to_string()))?;
            // The document is `loading` until its scripts have run and
            // DOMContentLoaded fires. Script reads it before then only at a
            // safe point (LAT15): a click's listener, the app's evals.
            let _ = bindings.set_ready_state("loading");
            // `document.cookie` is the jar the document's own requests use.
            if let Some(jar) = self.loader.cookie_jar() {
                let (read, read_url, write_url) = (jar.clone(), url.clone(), url.clone());
                bindings
                    .set_cookie_access(
                        Box::new(move || read.header_for(&read_url, true).unwrap_or_default()),
                        Box::new(move |value| jar.set(&write_url, value, rustkit_http::CookieSource::Script)),
                    )
                    .map_err(|e| EngineError::JsError(e.to_string()))?;
            }
            // WEB-STORAGE-ORIGIN: `localStorage` is the origin's, process-wide,
            // and `sessionStorage` this tab's for the origin. A document with
            // an opaque origin keeps its own Maps.
            if let Some(tab) = self.views.get(&id).map(|v| v.storage_key()) {
                let origin = url.origin();
                if origin.is_tuple() {
                    let origin = origin.ascii_serialization();
                    web_storage::show(tab, &origin);
                    let page_url = url.to_string();
                    bindings
                        .set_web_storage(Box::new(move |area, op, key, value| {
                            storage_call(tab, &origin, &page_url, area, op, key, value)
                        }))
                        .map_err(|e| EngineError::JsError(e.to_string()))?;
                }
            }
            inspector_glue::attach(&bindings, &inspector, id.raw());
            self.attach_editing(id, &bindings);

            // `window.innerWidth/innerHeight` are this view's size, not the
            // bindings' 800x600 placeholder: pages pick layouts from them.
            if let Some((width, height)) = self.view_viewport(id) {
                bindings
                    .set_dimensions(width as f64, height as f64)
                    .map_err(|e| EngineError::JsError(e.to_string()))?;
                if let Some(view) = self.views.get_mut(&id) {
                    view.announced_viewport = Some((width as u32, height as u32));
                }
            }

            // One FetchPolicy per URL-loaded document, owning its request
            // counters and preflight cache; every script-initiated fetch
            // (module graph, XHR, fetch) goes through it. A page with no URL
            // (load_html) has none.
            let page_policy = FetchPolicy::for_page(url.clone(), None);
            // FETCH-REFERRER-POLICY: the page's scripts follow its referrer policy (the header,
            // then a <meta name=referrer> the parse has seen). A meta that script inserts later
            // comes with each request (`NetRequest::document_referrer_policy`).
            page_policy.set_referrer_policy(self.subresource_referrer(id).policy);
            script_policy = Some(Arc::new(page_policy));
            bindings.set_module_base(url.as_str());
            // The script-network bridge exists only with a policy to
            // answer it, and only if enabled.
            if self.config.script_network_enabled {
                bindings
                    .enable_net_bridge()
                    .map_err(|e| EngineError::JsError(e.to_string()))?;
                // SYNC-XHR: synchronous requests (this page's and its frames', which share its
                // runtime) go through the same policy, loader and Inspector, answered while the
                // page's script waits.
                if let Some(policy) = script_policy.clone() {
                    let loader = self.loader.clone();
                    let inspector = inspector.clone();
                    bindings.set_sync_net_handler(Some(std::rc::Rc::new(move |request| {
                        script_net::execute_sync(policy.clone(), loader.clone(), request, inspector.clone())
                    })));
                }
            }

            let view = self
                .views
                .get_mut(&id)
                .ok_or(EngineError::ViewNotFound(id))?;
            // The word was handed to this document at the commit above.
            bindings.set_view_control(Some(view.control.clone()));
            view.bindings = Some(bindings);
            // A fresh runtime: the document it runs is not the one a panic retired.
            view.doc.script_retired = false;
            view.script_policy = script_policy.clone();
        }

        // LAST GATE before we mutate anything visible: a stop that landed
        // while the body was parsed must not fall through into layout.
        if self.nav_superseded(id, generation) {
            debug!(?id, %url, "Navigation abandoned before layout");
            return Ok(());
        }

        // Initial layout and render (inline data:-sourced faces first; the
        // remote ones arrive with the other subresources below)
        self.load_local_web_fonts(id);
        // ...unless the document links stylesheets. Those block rendering
        // (as in Chrome), so a layout now would cascade the whole page
        // without its sheets only for the sheets relayout to redo it:
        // the first of three full cascades per load on wikipedia.
        let defer = self
            .views
            .get(&id)
            .and_then(|v| {
                let doc = v.document.as_ref()?;
                Some(!self.discover_external_stylesheets(doc, v.url.as_ref()).is_empty())
            })
            .unwrap_or(false);
        if let Some(view) = self.views.get_mut(&id) {
            view.initial_layout_deferred = defer;
        }
        // Undeferred, this layout has every sheet the load will lay out
        // with, so `load_subresources`' relayouts join this memo span and the
        // images relayout replays it: cnn, which links no sheets, cascaded
        // twice in full. Not while a previous document's sheets are still
        // assigned (they are cleared below), and gone before any script runs.
        let style_memo = match !defer
            && self
                .views
                .get(&id)
                .is_some_and(|v| v.external_stylesheets.is_empty())
        {
            true => StyleMemoScope::arm(),
            false => None,
        };
        if !defer {
            self.relayout_for(id, RelayoutCause::InitialLoad)?;
            // The first frame is on the event channel. Yield before any
            // script runs, so the load's poll loop can publish it before
            // a beacon the script sends. A fast answer must not be the
            // first thing the window can show.
            tokio::task::yield_now().await;
            // Safe point (a): what the window sent meanwhile runs on the
            // page now shown, before any of its scripts.
            self.safe_point(id, watch, &mut serve).await;
        }

        // Load external resources (stylesheets, images, fonts), and fetch
        // the page's scripts at the same time. Scripts still run after the
        // subresources. They do not wait for each other's fetches: each runs
        // once it and the scripts before it are in (LAT17), so the feed is
        // driven here and handed over part-filled.
        let mut scripts = if self.config.javascript_enabled {
            self.fetch_page_scripts(id, &url, script_policy.clone())
        } else {
            None
        };
        let subresources = self.load_subresources_serving(id, Some(watch), serve.as_deref_mut());
        // A cancel drops every fetch still out, the page's scripts too.
        let feed = &mut scripts;
        let Some(subresources) = watch
            .unless_cancelled(Box::pin(async move {
                match feed.as_mut() {
                    Some(feed) => feed.alongside(subresources).await,
                    None => subresources.await,
                }
            }))
            .await
        else {
            debug!(?id, %url, "Navigation cancelled during its subresources");
            return Ok(());
        };
        drop(style_memo);
        // This will trigger additional relayouts as resources arrive
        if let Err(e) = subresources {
            warn!(?e, "Failed to load some subresources");
            // Continue even if some resources fail to load
        }
        // Still deferred means load_subresources failed before laying out.
        if !self.nav_superseded(id, generation)
            && self
                .views
                .get(&id)
                .is_some_and(|v| v.initial_layout_deferred)
        {
            if let Some(view) = self.views.get_mut(&id) {
                view.initial_layout_deferred = false;
            }
            self.relayout_for(id, RelayoutCause::InitialLoad)?;
            tokio::task::yield_now().await;
            self.safe_point(id, watch, &mut serve).await;
        }

        // Subresource loading awaited the network too: a stop during a
        // stylesheet or image fetch must not finish the navigation, push the
        // history entry, or announce PageLoaded for a page the user cancelled.
        if self.nav_superseded(id, generation) {
            debug!(?id, %url, "Navigation abandoned after subresources");
            return Ok(());
        }

        // Page scripts, then DOMContentLoaded / load and the timers they
        // schedule. Script failures are the page's, not the navigation's:
        // they go to the view's script log.
        //
        // The script budget is JavaScript time only. How long the fetches
        // took, including a fetch that outlasted the subresources, does
        // not spend it.
        if let Some(feed) = scripts {
            let budget = std::time::Duration::from_millis(self.config.script_budget_ms);
            self.run_page_scripts(
                id,
                feed,
                budget,
                script_policy,
                Some(watch),
                yield_inserted,
                serve.as_deref_mut(),
            )
            .await;
            if self.nav_superseded(id, generation) {
                debug!(?id, %url, "Navigation abandoned after page scripts");
                return Ok(());
            }
            if self
                .views
                .get(&id)
                .is_some_and(|view| view.load_tail.is_some())
            {
                // `DOMContentLoaded` has fired. `window` `load`, the timer
                // horizon and `PageLoaded` wait for the inserted-script chain.
                return Ok(());
            }
            // The load's scripts are over. If it lost one (a script skipped
            // or failed here that Chromium runs), a custom element present
            // now and still undefined may never get its definition: the
            // cascade treats its name as `:defined` from now on, so a rule
            // that hides it until its upgrade does not hide it for good.
            // Script still sees the registry. A load that lost no script
            // keeps Chromium's behaviour.
            if let Some(view) = self.views.get(&id) {
                let settled = load_lost_a_script(&view.script_log)
                    && view
                        .document
                        .as_ref()
                        .is_some_and(|d| d.settle_custom_element_definitions());
                if let (true, Some(bindings)) = (settled, view.live_bindings()) {
                    bindings.mark_dirty(DomDirty::Style);
                }
            }
            self.flush_script_dom_writes(id, None)?;

            // Images were discovered before the scripts ran. One more pass
            // fetches what the scripts added, and lays out again only if
            // one of those arrived. Not for a page that has asked to leave
            // and will be left: the wait is on the window's thread, for a
            // frame nobody sees (3 s of a 4.9 s stay, i0a_nav, 2026-10-12).
            let leaving = self.config.follows_script_navigation
                && self
                    .views
                    .get(&id)
                    .and_then(|view| view.live_bindings())
                    .is_some_and(|bindings| bindings.navigation_requested());
            if leaving {
                info!(?id, "Page asked to navigate: not waiting for images its scripts added");
            }
            // With `post_load_requests_live` the images added before `load`
            // have arrived; what is new now came after it, and the live loop
            // fetches it while no turn waits.
            let post_load_live = self.config.post_load_requests_live;
            if post_load_live && !leaving {
                match self.plan_image_loads(id, true) {
                    Ok(Some(plan)) if !plan.is_empty() => {
                        if let Some(view) = self.views.get_mut(&id) {
                            view.live_images.extend(Self::start_planned_images(plan));
                        }
                    }
                    Ok(_) => {}
                    Err(e) => warn!(?e, "Failed to look for images added after load"),
                }
            }
            let added = match leaving || post_load_live {
                true => Ok(0),
                false => {
                    let _images = wgate::bucket(wgate::HoldBucket::Images);
                    match watch.unless_cancelled(self.load_images_added_by_scripts(id)).await {
                        Some(added) => added,
                        None => return Ok(()),
                    }
                }
            };
            match added {
                Ok(0) => {}
                Ok(count) => {
                    info!(count, "Loaded images added by page scripts");
                    if !self.nav_superseded(id, generation) {
                        self.relayout_for(id, RelayoutCause::ImageLoaded { count })?;
                    }
                }
                Err(e) => warn!(?e, "Failed to load images added by page scripts"),
            }
            // Those images hear `load` or `error` now (E54); with
            // `post_load_requests_live` the live loop tells them.
            if !post_load_live && !leaving && !self.nav_superseded(id, generation) {
                self.settle_image_events(id);
            }
            if self.nav_superseded(id, generation) {
                debug!(?id, %url, "Navigation abandoned after script-added images");
                return Ok(());
            }
        }

        // The load is over. A cancel that came before this is reported by
        // it; one that comes after finds no load and changes nothing.
        if !watch.canceller.control().end_load(generation) {
            debug!(?id, %url, "Navigation cancelled as it finished");
            return Ok(());
        }
        self.scroll_to_loaded_fragment(id);

        // A resize observation held for a frame gets that frame now: no turn may follow.
        if let Err(e) = self.run_held_observation_frame(id) {
            debug!(?id, ?e, "Held resize observation frame failed");
        }
        // Finish navigation
        let view = self
            .views
            .get_mut(&id)
            .ok_or(EngineError::ViewNotFound(id))?;
        view.navigation
            .finish_navigation()
            .map_err(|e| EngineError::NavigationError(e.to_string()))?;

        // Emit events
        if let Some(ref title) = title {
            let _ = self.event_tx.send(EngineEvent::TitleChanged {
                view_id: id,
                title: title.clone(),
            });
        }

        view.inspector.emit_with(|inspector| InspectorEvent::LoadFinished {
            url: Some(inspector.url(&url)),
            scripts_over_budget: view
                .script_log
                .iter()
                .filter(|r| r.outcome == ScriptOutcome::OverBudget)
                .count() as u32,
        });

        let _ = self.event_tx.send(EngineEvent::PageLoaded {
            view_id: id,
            url,
            title: view.title.clone(),
        });

        Ok(())
    }

    /// Load HTML content directly into a view.
    ///
    /// This is used for loading inline HTML content like the Chrome UI,
    /// without making an HTTP request. With JavaScript on, the document's
    /// inline classic scripts run in order, then `DOMContentLoaded` and
    /// `load` fire, before `PageLoaded`.
    pub fn load_html(&mut self, id: EngineViewId, html: &str) -> Result<(), EngineError> {
        self.load_html_as(id, html, None)
    }

    /// [`Engine::load_html`] for a navigation id the window already
    /// allocated. A stale id (a newer one exists, or this one was cancelled)
    /// does not replace the document. `None` allocates, as [`Self::load_html`].
    pub fn load_html_as(
        &mut self,
        id: EngineViewId,
        html: &str,
        preset_nav: Option<u64>,
    ) -> Result<(), EngineError> {
        self.load_html_doc(id, html, preset_nav, false)
    }

    /// [`Engine::load_html_as`] for one of the app's own pages shown in a
    /// web content view (the report page). That document, and no later
    /// one, gets the internal page's `window.ipc`
    /// ([`DomBindings::new_internal_page`]); what it posts is read with
    /// [`Self::drain_view_internal_reads`] and answered with
    /// [`Self::answer_view_internal_read`]. A URL load never gets it.
    pub fn load_internal_page_as(
        &mut self,
        id: EngineViewId,
        html: &str,
        preset_nav: Option<u64>,
    ) -> Result<(), EngineError> {
        self.load_html_doc(id, html, preset_nav, true)
    }

    pub(crate) fn load_html_doc(
        &mut self,
        id: EngineViewId,
        html: &str,
        preset_nav: Option<u64>,
        internal_page: bool,
    ) -> Result<(), EngineError> {
        self.begin_view_visit(id, None);
        let _hold = wgate::hold("load_html");
        // A navigation of its own (M3b). Nothing in it awaits, so the only
        // cancel that can reach it is the interrupt word stopping a script.
        let _turn = rustkit_js::DiagTurn::enter("load");
        if let Some(nav_id) = preset_nav {
            let newest = self.nav_seq.load(Ordering::Acquire);
            let current = self.views.get(&id).map(|view| view.nav_id).unwrap_or(0);
            let cancelled = self
                .views
                .get(&id)
                .is_some_and(|view| view.control.nav_cancelled(nav_id));
            if nav_id == 0 || newest > nav_id || nav_id < current || cancelled {
                debug!(?id, nav_id, "HTML load rejected before it started");
                return Ok(());
            }
        }
        let watch = match preset_nav {
            Some(nav_id) => self.begin_nav_as(id, nav_id)?,
            None => self.begin_nav(id)?,
        };
        if preset_nav.is_some() && self.nav_superseded(id, watch.nav_id) {
            debug!(?id, nav_id = watch.nav_id, "HTML load rejected: stale");
            return Ok(());
        }
        rustkit_js::set_diag_nav(watch.nav_id);
        console_log::doc("navigation-start", "url=about:blank");
        let _in_progress = LoadInProgress::begin(watch.canceller.control().clone(), watch.nav_id);
        let view = self
            .views
            .get_mut(&id)
            .ok_or(EngineError::ViewNotFound(id))?;

        info!(?id, len = html.len(), "Loading HTML content");

        // Use a synthetic about:blank URL for inline content
        // SAFETY: "about:blank" is a constant URL that will always parse successfully
        let url = Url::parse("about:blank").unwrap();
        view.inspector.navigation_started(None);

        // Start navigation
        let request = NavigationRequest::new(url.clone());
        view.navigation
            .start_navigation(request)
            .map_err(|e| EngineError::NavigationError(e.to_string()))?;

        // Emit event
        let _ = self.event_tx.send(EngineEvent::NavigationStarted {
            view_id: id,
            url: url.clone(),
        });

        // Commit navigation
        view.navigation
            .commit_navigation()
            .map_err(|e| EngineError::NavigationError(e.to_string()))?;
        // A committed navigation replaces the document; start at the top.
        view.scroll_offset = (0.0, 0.0);
        view.lay.forget_script_restyle();

        let _ = self.event_tx.send(EngineEvent::NavigationCommitted {
            view_id: id,
            url: url.clone(),
        });

        // Parse HTML
        let document = Document::parse_html_scripted(html, self.config.javascript_enabled)
            .map_err(|e| EngineError::RenderError(e.to_string()))?;
        let document = Rc::new(document);

        // Get title
        let title = document.title();

        // Store in view
        let view = self
            .views
            .get_mut(&id)
            .ok_or(EngineError::ViewNotFound(id))?;
        view.summarize_relayouts_for_navigation();
        view.url = Some(url.clone());
        view.document = Some(document.clone());
        console_log::doc("document-replace", "url=about:blank");
        view.title = title.clone();
        view.header_referrer_policy = None;
        view.http_status = None;
        view.reset_for_new_document();
        // The commit: the interrupt word is this document's from here (M3b).
        view.control.commit_nav(watch.nav_id);
        console_log::doc("navigation-commit", "url=about:blank status=-");
        view.inspector.emit(InspectorEvent::NavigationCommit { url: None, status: None });
        let inspector = view.inspector.clone();

        // Initialize JavaScript if enabled
        if self.config.javascript_enabled {
            let mut js_runtime = JsRuntime::with_config(rustkit_js::JsRuntimeConfig {
                max_job_iterations: microtask_job_cap(&self.config),
                timeout: Some(std::time::Duration::from_millis(self.config.script_budget_ms)),
                ..Default::default()
            })
            .map_err(|e| EngineError::JsError(e.to_string()))?;
            self.apply_host_reentry_limit(&mut js_runtime);

            // CH3.A7: the app bridge only for a document the app itself
            // loads into a view it owns (the chrome, a panel). A URL load
            // (`load_url_for_nav`) never gets it.
            let app_owned = self.views.get(&id).is_some_and(|view| view.app_owned);
            let bindings = if app_owned {
                DomBindings::new_app_owned(js_runtime)
            } else if internal_page {
                DomBindings::new_internal_page(js_runtime)
            } else {
                DomBindings::new(js_runtime)
            }
            .map_err(|e| EngineError::JsError(e.to_string()))?;
            // navigator reports the identity this engine's requests send
            // (docs/NETWORK_IDENTITY.md); the profile is already installed.
            if self.config.user_agent != identity::user_agent() {
                bindings
                    .set_user_agent(&self.config.user_agent)
                    .map_err(|e| EngineError::JsError(e.to_string()))?;
            }
            bindings.set_deterministic_clock(self.config.deterministic_page_clock);
            bindings.set_grid_frame_stamps(self.config.grid_frame_stamps);
            bindings.set_armed_max_job_iterations(armed_microtask_job_cap(&self.config));
            // Script's `matches(':focus')` reads the view's focus as the
            // cascade does (CH2.E22).
            let lay = self.views.get(&id).map(|view| view.lay.clone());
            bindings.set_selector_matcher(Rc::new(move |node, selector, checked| {
                // Only a selector that names a focus pseudo-class reads it:
                // a `querySelectorAll` of anything else clones nothing.
                let _focus = lay
                    .as_ref()
                    .filter(|_| selector.contains(":focus"))
                    .map(|lay| WalkFocusScope::enter(lay.focus_chain.borrow().clone(), lay.focus_visible.get()));
                SelectorMatcher.node_matches(node, selector, checked)
            }));
            bindings.set_canvas_text_measurer(Some(canvas_paint::text_measurer()));
            bindings.set_media_can_play(Some(Box::new(media::can_play_type)));
            bindings.set_media_playback(self.media_backend.is_some());
            bindings.set_dialog_handler(Some(self.dialog_forwarder(id)));
            bindings.set_canvas_image_loader(Some(canvas_paint::image_loader(self.lctx.image_manager.clone(), self.lctx.canvas_svgs.clone())));
            if self.config.nested_contexts {
                if let Err(e) = bindings.enable_frames() {
                    warn!(error = %e, "nested browsing contexts: the frame bindings did not install");
                }
            }
            if self.config.webassembly {
                if let Err(e) = bindings.enable_webassembly() {
                    warn!(error = %e, "WebAssembly did not install");
                }
            }
            if let Some(view) = self.views.get_mut(&id) {
                view.canvases = Some(bindings.canvas_source());
            }

            bindings
                .set_document(document.clone())
                .map_err(|e| EngineError::JsError(e.to_string()))?;

            bindings
                .set_location(&url)
                .map_err(|e| EngineError::JsError(e.to_string()))?;
            inspector_glue::attach(&bindings, &inspector, id.raw());
            self.attach_editing(id, &bindings);

            // `window.innerWidth/innerHeight` are this view's size, not the
            // bindings' 800x600 placeholder: pages pick layouts from them.
            if let Some((width, height)) = self.view_viewport(id) {
                bindings
                    .set_dimensions(width as f64, height as f64)
                    .map_err(|e| EngineError::JsError(e.to_string()))?;
                if let Some(view) = self.views.get_mut(&id) {
                    view.announced_viewport = Some((width as u32, height as u32));
                }
            }

            let view = self
                .views
                .get_mut(&id)
                .ok_or(EngineError::ViewNotFound(id))?;
            // The word was handed to this document at the commit above.
            bindings.set_view_control(Some(view.control.clone()));
            view.bindings = Some(bindings);
            // A fresh runtime: the document it runs is not the one a panic retired.
            view.doc.script_retired = false;
        }

        // Fonts the document declares inline (data:/file:/local paths) must
        // be in place BEFORE the first layout, or text is measured in the
        // fallback face and only repainted right on a later relayout.
        self.load_local_web_fonts(id);

        // Layout and render
        self.relayout_for(id, RelayoutCause::InitialLoad)?;

        // The document's inline scripts, then `DOMContentLoaded` and `load`,
        // as a URL load runs them. Script failures are the page's: they go
        // to the script log, not to this load's result.
        // A navigation away while they run: the rest of them and the
        // lifecycle events do not run, and this load fails as cancelled.
        if self.run_html_load_scripts(id, &watch) {
            self.load_cancelled(id, watch.nav_id);
            return Ok(());
        }
        self.flush_script_dom_writes(id, None)?;

        // A resize observation held for a frame gets that frame now: no turn may follow.
        if let Err(e) = self.run_held_observation_frame(id) {
            debug!(?id, ?e, "Held resize observation frame failed");
        }
        // Finish navigation
        let view = self
            .views
            .get_mut(&id)
            .ok_or(EngineError::ViewNotFound(id))?;
        view.navigation
            .finish_navigation()
            .map_err(|e| EngineError::NavigationError(e.to_string()))?;

        // Emit events
        if let Some(ref title) = title {
            let _ = self.event_tx.send(EngineEvent::TitleChanged {
                view_id: id,
                title: title.clone(),
            });
        }

        view.inspector.emit(InspectorEvent::LoadFinished {
            url: None,
            scripts_over_budget: view
                .script_log
                .iter()
                .filter(|r| r.outcome == ScriptOutcome::OverBudget)
                .count() as u32,
        });

        let _ = self.event_tx.send(EngineEvent::PageLoaded {
            view_id: id,
            url,
            title: view.title.clone(),
        });

        Ok(())
    }

    /// Stop the in-flight navigation for a view.
    ///
    /// Returns `true` if the view exists. Safe and idempotent when nothing is
    /// loading: stopping an idle view cancels nothing and only drops the
    /// image decodes it has out. A load in progress is cancelled through
    /// the view's [`NavCanceller`], as the window thread does from M4.
    ///
    /// WHAT THIS DOES AND DOES NOT DO, because the distinction is the whole
    /// honesty of the feature:
    ///  - DOES: guarantee the engine will not apply the result of the
    ///    abandoned load. No document swap, no layout, no paint, no
    ///    NavigationCompleted event, no history entry.
    ///  - DOES NOT: abort the underlying socket. `rustkit-net`'s `fetch` has
    ///    no cancellation surface today, so the request completes in the
    ///    background and its bytes are dropped. That is a separate unit
    ///    (thread a cancel token through the loader) and is NOT claimed here.
    ///
    /// This is deliberately NOT the `DownloadManager` cancel path in
    /// rustkit-net — that one cancels FILE DOWNLOADS and has nothing to do
    /// with page loads. Conflating them was the first wrong turn on this unit.
    /// After a Stop (LAT15 R1): the document left on screen reads
    /// `complete`, as Chrome's does, once its interrupt word is lowered.
    pub(crate) fn settle_ready_state(&self, id: EngineViewId) {
        settle_ready_state(self.views.get(&id).and_then(|view| view.live_bindings()));
    }

    pub fn stop(&mut self, id: EngineViewId) -> bool {
        match self.views.get_mut(&id) {
            Some(view) => {
                // A submission that was waiting for its navigation is abandoned with the rest.
                view.armed_post.borrow_mut().take();
                // A load in progress is cancelled: its running script is
                // interrupted and none of its later scripts or subresources
                // reach the document (M3b).
                if view.control.loading_nav() != 0 {
                    NavCanceller::new(view.control.clone(), view.nav_signal.clone())
                        .cancel_nav(view.nav_id);
                }
                // A yielded load parked on this view: its queued scripts are
                // dropped and `load` never fires (#727 R1 H2).
                if let Some(nav_id) = view.load_tail.take() {
                    if view.nav_id == nav_id {
                        view.live_inserted.abandon();
                    }
                    view.control.end_load(nav_id);
                }
                // Decodes out for this document are dropped either way (D1).
                view.decode_epoch = view.decode_epoch.wrapping_add(1);
                // So are the scripts it inserted that have not run, as a
                // browser's Stop cancels the fetches still out: none of them
                // runs or hears an event afterwards.
                view.live_inserted.abandon();
                if let Some(bindings) = view.live_bindings() {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| bindings.take_inserted_scripts()));
                }
                self.lctx.image_manager.begin_navigation(id.0, view.decode_epoch);
                // Only a load that was actually in flight has anything to
                // report: the state machine must leave Provisional/Committed
                // (or `is_loading` stays true until the next start), and UI
                // listeners must not see "stopped" spam from a Stop mash on
                // an idle view.
                if view.navigation.is_loading() {
                    info!(?id, "Navigation stopped");
                    view.inspector.emit_with(|inspector| InspectorEvent::LoadEndedEarly {
                        url: view.url.as_ref().map(|u| inspector.url(u)),
                        reason: EndReason::NavigatedAway,
                        detail: "stopped".into(),
                    });
                    let _ = view.navigation.fail_navigation("stopped".to_string());
                    let _ = self.event_tx.send(EngineEvent::NavigationFailed {
                        view_id: id,
                        url: view.url.clone().unwrap_or_else(|| {
                            Url::parse("about:blank").expect("about:blank parses")
                        }),
                        error: "stopped".to_string(),
                    });
                } else {
                    trace!(
                        ?id,
                        "Stop on an idle view: decodes dropped, nothing to cancel"
                    );
                }
                true
            }
            None => false,
        }
    }

    /// A handle that cancels this view's navigations from any thread
    /// (threads plan M3b): the window thread's Stop and a new navigation
    /// requested while the page thread is still loading the last one.
    pub fn nav_canceller(&self, id: EngineViewId) -> Option<NavCanceller> {
        let view = self.views.get(&id)?;
        Some(NavCanceller::new(
            view.control.clone(),
            view.nav_signal.clone(),
        ))
    }

    /// The view's control block. A [`PageHandle`] holds one so a later
    /// content thread can cancel and interrupt without owning the engine.
    pub fn view_control(&self, id: EngineViewId) -> Option<Arc<rustkit_js::ViewControl>> {
        self.views.get(&id).map(|view| Arc::clone(&view.control))
    }

    /// Whether a yielded load is parked on the view: it has returned to
    /// the event loop, and a live turn will fire its `load`. A Stop then
    /// goes to [`Engine::stop`].
    pub fn load_tail_open(&self, id: EngineViewId) -> bool {
        self.views.get(&id).is_some_and(|view| view.load_tail.is_some())
    }

    /// The view's newest navigation id; 0 before its first navigation.
    pub fn nav_id(&self, id: EngineViewId) -> Option<u64> {
        self.views.get(&id).map(|view| view.nav_id)
    }

    /// Cancel navigation `nav_id` of the view and every earlier one, as
    /// [`NavCanceller::cancel_nav`] does from another thread. Whether a
    /// load in progress was cancelled.
    pub fn cancel_nav(&self, id: EngineViewId, nav_id: u64) -> bool {
        self.nav_canceller(id)
            .is_some_and(|canceller| canceller.cancel_nav(nav_id))
    }

    /// Start the view's next navigation: a new `nav_id`, which cancels a
    /// load of an earlier one still marked in progress (its future was
    /// dropped), and a new decode epoch.
    pub(crate) fn begin_nav(&mut self, id: EngineViewId) -> Result<NavWatch, EngineError> {
        let nav_id = self.nav_seq.fetch_add(1, Ordering::AcqRel) + 1;
        self.begin_nav_as(id, nav_id)
    }

    /// Install navigation `nav_id` when it is still the newest one on
    /// [`Engine::nav_seq`]. A stale id does not cancel the navigation that
    /// replaced it and does not become the view's id.
    pub(crate) fn begin_nav_as(&mut self, id: EngineViewId, nav_id: u64) -> Result<NavWatch, EngineError> {
        let view = self
            .views
            .get_mut(&id)
            .ok_or(EngineError::ViewNotFound(id))?;
        let canceller = NavCanceller::new(view.control.clone(), view.nav_signal.clone());
        let newest = self.nav_seq.load(Ordering::Acquire);
        // `newest > nav_id` means a later navigation was already allocated.
        // A preset id that is still the newest, or ahead of the counter,
        // becomes the view's id and pulls the counter forward.
        let stale = nav_id == 0 || nav_id < view.nav_id || newest > nav_id;
        if stale {
            return Ok(NavWatch { canceller, nav_id });
        }
        self.nav_seq.fetch_max(nav_id, Ordering::AcqRel);
        canceller.cancel_nav(view.control.loading_nav());
        view.nav_id = nav_id;
        view.navs_begun += 1;
        // The Inspector's outline names a node of the document going away;
        // node ids do not survive a navigation (#785 R1).
        view.devtools_highlight = None;
        view.control.begin_nav(view.nav_id);
        view.decode_epoch = view.decode_epoch.wrapping_add(1);
        self.lctx.image_manager.begin_navigation(id.0, view.decode_epoch);
        Ok(NavWatch {
            canceller,
            nav_id: view.nav_id,
        })
    }

    /// The page thread has seen that navigation `nav_id`'s load was
    /// cancelled: no more of its script runs (the live loop included), its
    /// decodes still out are dropped, and the navigation fails as
    /// "cancelled" if Stop has not already failed it. Nothing for a load
    /// superseded by a newer navigation, which owns the view now.
    pub(crate) fn load_cancelled(&mut self, id: EngineViewId, nav_id: u64) {
        let _turn = rustkit_js::DiagTurn::enter("navigation-teardown");
        rustkit_js::set_diag_nav(nav_id);
        // The stylesheet links the stopped load held, so the live loop does
        // not request them as links a script inserted (CH2.E20): a cancel
        // drops the load's fetches, and a sheet that lands after Stop must
        // not restyle the page or start its images.
        let held_links = self
            .views
            .get(&id)
            .and_then(|v| v.document.as_ref().map(|d| (v, d)))
            .map(|(v, d)| self.discover_external_stylesheets(d.as_ref(), v.base_url().as_ref()))
            .unwrap_or_default();
        let Some(view) = self.views.get_mut(&id) else {
            return;
        };
        if view.nav_id != nav_id || !view.control.nav_cancelled(nav_id) {
            return;
        }
        view.sheet_urls_seen.extend(held_links);
        // Before the commit the word is the shown page's, whose script
        // keeps running: the cancel is of the load, not of that page.
        let committed = view.control.nav_committed(nav_id);
        console_log::doc("navigation-teardown", &format!("committed={committed}"));
        if committed {
            view.control.stop_cancelled();
        }
        // The document this load committed stays on screen. It read
        // `loading` from the commit (LAT15); stopped, it reads `complete`.
        if committed {
            settle_ready_state(view.live_bindings());
        }
        // A cancel during a render-blocking sheet (or before the first
        // layout) leaves the committed document never laid out: lay it out
        // as it is, unstyled as Chrome shows a stopped one, so the frame and
        // hit-testing are not the previous page's.
        let unlaid = committed && std::mem::take(&mut view.initial_layout_deferred);
        view.decode_epoch = view.decode_epoch.wrapping_add(1);
        self.lctx.image_manager.begin_navigation(id.0, view.decode_epoch);
        if view.navigation.is_loading() {
            info!(?id, nav_id, "Navigation cancelled");
            view.inspector
                .emit_with(|inspector| InspectorEvent::LoadEndedEarly {
                    url: view.url.as_ref().map(|u| inspector.url(u)),
                    reason: EndReason::NavigatedAway,
                    detail: "cancelled".into(),
                });
            let _ = view.navigation.fail_navigation("cancelled".to_string());
            let _ = self.event_tx.send(EngineEvent::NavigationFailed {
                view_id: id,
                url: view
                    .url
                    .clone()
                    .unwrap_or_else(|| Url::parse("about:blank").expect("about:blank parses")),
                error: "cancelled".to_string(),
            });
        }
        if unlaid {
            if let Err(e) = self.relayout_for(id, RelayoutCause::InitialLoad) {
                warn!(?e, "Failed to lay out a cancelled load's document");
            }
        }
    }

    /// Has this navigation been superseded by a newer one, or cancelled
    /// (Stop, [`NavCanceller`])?
    ///
    /// A view that vanished mid-load counts as superseded — the alternative is
    /// writing into a view that no longer exists.
    pub(crate) fn nav_superseded(&self, id: EngineViewId, nav_id: u64) -> bool {
        match self.views.get(&id) {
            Some(view) => view.nav_id != nav_id || view.control.nav_cancelled(nav_id),
            None => true,
        }
    }

    /// The decode epoch an image decode started now belongs to. A decode
    /// that comes back after the view's epoch moved on (a newer load, Stop,
    /// a cancel) is dropped by the image manager.
    pub(crate) fn decode_nav(&self, id: EngineViewId) -> rustkit_image::DecodeNav {
        rustkit_image::DecodeNav {
            view: id.0,
            nav_id: self.views.get(&id).map_or(0, |view| view.decode_epoch),
        }
    }

    /// Go back one entry in the view's session history and load it.
    ///
    /// Returns `Ok(false)` when there is nowhere to go — pressing Back on the
    /// first page is a no-op, not an error. The cursor moves FIRST, then the
    /// landed-on entry is loaded as a REPLACE against itself, so the traversal
    /// neither pushes a duplicate nor truncates the forward stack the user is
    /// walking, and the entry's pushState state survives.
    ///
    /// This is the capability the hybrid shell rents from Chromium as
    /// `evaluate_script("history.back()")`. Here it is ours: SessionHistory
    /// cursor + our own loader, no JavaScript, no WebView2.
    pub async fn go_back(&mut self, id: EngineViewId) -> Result<bool, EngineError> {
        let target = {
            let view = self.views.get_mut(&id).ok_or(EngineError::ViewNotFound(id))?;
            view.navigation.go_back().cloned()
        };
        match target {
            Some(url) => {
                self.load_url_with_disposition(id, url, true, false, None, None)
                    .await?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// Go forward one entry. Mirror of [`Engine::go_back`] in every respect.
    pub async fn go_forward(&mut self, id: EngineViewId) -> Result<bool, EngineError> {
        let target = {
            let view = self.views.get_mut(&id).ok_or(EngineError::ViewNotFound(id))?;
            view.navigation.go_forward().cloned()
        };
        match target {
            Some(url) => {
                self.load_url_with_disposition(id, url, true, false, None, None)
                    .await?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// Re-load the current history entry. `Ok(false)` if the view has never
    /// finished a navigation (nothing to reload). A reload is a REPLACE — it
    /// must not push a duplicate of the page onto its own back stack.
    pub async fn reload(&mut self, id: EngineViewId) -> Result<bool, EngineError> {
        let target = {
            let view = self.views.get(&id).ok_or(EngineError::ViewNotFound(id))?;
            view.navigation.current_url().cloned()
        };
        match target {
            Some(url) => {
                self.load_url_with_disposition(id, url, true, false, None, None)
                    .await?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// Test hook: start a navigation and return its id, exactly as
    /// `load_url` does before its first await; the load stays in progress.
    ///
    /// Exists so the stop CONTRACT can be tested without standing up a network
    /// fetch. Kept `cfg(test)` so it cannot become a production back door.
    #[cfg(test)]
    pub(crate) fn bump_nav_generation_for_test(&mut self, id: EngineViewId) -> u64 {
        self.begin_nav(id).expect("view exists").nav_id
    }
}
