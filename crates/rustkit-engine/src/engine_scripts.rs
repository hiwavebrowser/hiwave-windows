use super::*;

impl Engine {
    /// Collect the document's `<script>`s in document order and start
    /// fetching the external ones. The returned feed borrows nothing from
    /// the engine, so `load_url` drives it alongside `load_subresources`:
    /// script bytes arrive while stylesheets, images and fonts do, instead
    /// of after them. Each script lands in its own slot as it arrives, and
    /// the run takes it from there (LAT17). A fetch that is still waiting
    /// when the network cap runs out fails; that cap is not the script
    /// budget.
    pub(crate) fn fetch_page_scripts(
        &self,
        id: EngineViewId,
        base: &Url,
        policy: Option<Arc<FetchPolicy>>,
    ) -> Option<ScriptFeed> {
        let document = self.views.get(&id).and_then(|v| v.document.clone())?;
        // The document's own URL, for what each fetched script's errors may say.
        let page_url = self.views.get(&id).and_then(|v| v.url.clone());

        // Collect in document order.
        enum Body {
            Inline(String),
            /// The `src`, and a classic script's `crossorigin` credentials mode (SCRIPT-CROSSORIGIN-MODE).
            External(Url, Option<rustkit_net::CredentialsMode>),
        }
        let mut entries: Vec<(String, usize, Result<(ScriptTiming, Body), ScriptOutcome>, bool, &'static str)> =
            Vec::new();
        let mut index = 0usize;
        // Inline import maps, for resolving the module graph prefetch.
        let mut import_maps: Vec<String> = Vec::new();
        // The base URL in force where the parser meets each script: the first `<base
        // href>` before it in tree order, else the document's address (Chrome 148: a
        // `<script src>` before the `<base>` is fetched from the address, one after it
        // from the base; NAV-FORMS-2). This is `document_base_url` frozen at the script.
        let mut frozen_base: Option<Url> = None;
        let mut parser_sheets = rustkit_dom::ParserSheets::default();
        document.traverse(|node| {
            record_parser_sheet(&mut parser_sheets, node, entries.len());
            if frozen_base.is_none() && node.tag_name().is_some_and(|t| t.eq_ignore_ascii_case("base")) {
                if let Some(href) = node.get_attribute("href") {
                    frozen_base = Some(base.join(href.trim()).unwrap_or_else(|_| base.clone()));
                }
            }
            if node.tag_name().map(|t| t.eq_ignore_ascii_case("script")) != Some(true) {
                return;
            }
            let script_base = frozen_base.as_ref().unwrap_or(base);
            if node.get_attribute("src").is_none()
                && node
                    .get_attribute("type")
                    .is_some_and(|t| t.trim().eq_ignore_ascii_case("importmap"))
            {
                import_maps.push(node.text_content());
            }
            let Some(timing) = script_timing(node) else { return };
            index += 1;
            let kind = match timing {
                _ if is_module_script(node) => "module",
                Ok(ScriptTiming::Defer) => "defer",
                Ok(ScriptTiming::Async) => "async",
                _ => "parser",
            };
            let src = node.get_attribute("src").map(str::trim);
            let label = match src {
                // Not the text itself: what does not parse cannot be reduced
                // to origin and path, and its query may carry a session.
                Some(s) => script_base.join(s).map(|u| u.to_string()).unwrap_or_else(|_| format!("unparseable#{index}")),
                None => format!("inline#{index}"),
            };
            let entry = timing.and_then(|timing| match src {
                Some(s) => script_base
                    .join(s)
                    .map(|u| (timing, Body::External(u, script_cors::credentials(node.get_attribute("crossorigin")))))
                    .map_err(|_| ScriptOutcome::Skipped("unparseable src")),
                None => Ok((timing, Body::Inline(node.text_content()))),
            });
            entries.push((label, node.id.raw(), entry, is_module_script(node), kind));
        });
        // A document with no scripts still has a lifecycle: `load` fires and
        // the timers run (a `<meta http-equiv=refresh>`'s among them).

        // Each fetch has its own network cap, from when it starts. The
        // script budget is not spent here: a slow script still runs once
        // its body arrives.

        // Fetch every external script concurrently, keeping document order.
        use futures::{stream::StreamExt, FutureExt};
        const MAX_CONCURRENT_SCRIPT_LOADS: usize = 8;
        let loader = self.loader.clone();
        let referrer = self.subresource_referrer(id);
        let base = base.clone();
        let inspector = self.views.get(&id).map(|v| v.inspector.clone())?;
        // The module map keys the fetch, not just the evaluation: tags that
        // name one module URL share one request and its answer, as in
        // Chromium. A store page names one component module from each of
        // its instances (S12: 220 tags, 31 URLs); fetching each tag's copy
        // queued the duplicates behind the window below and held the first
        // script back by seconds.
        type SharedModuleFetch = futures::future::Shared<
            futures::future::LocalBoxFuture<'static, Result<(String, String), ScriptOutcome>>,
        >;
        let mut module_fetches: HashMap<Url, SharedModuleFetch> = HashMap::new();
        // S15: each module script's static import graph is fetched as soon
        // as the script's source is in hand, concurrently with the page's
        // other script fetches (see `module_prefetch`). The walk stops when
        // the scripts are all in; it never holds them. Boa takes the
        // answers (or awaits the one still out) when it asks for those
        // imports at run time.
        let prefetch = module_prefetch::ModulePrefetch::default();
        let (discovered, discoveries) = futures::channel::mpsc::unbounded::<module_prefetch::DiscoveredModule>();
        let walker = match &policy {
            Some(policy) if entries.iter().any(|(_, _, entry, is_module, _)| *is_module && entry.is_ok()) => {
                Some(module_prefetch::walk(
                    discoveries,
                    prefetch.clone(),
                    policy.clone(),
                    loader.clone(),
                    base.clone(),
                    import_maps,
                    tokio::time::Instant::now() + SCRIPT_NETWORK_CAP,
                    inspector.clone(),
                ))
            }
            _ => None,
        };
        // What the run needs before anything arrives: the label (for a
        // cancel record), the kind, and the pass the script runs in.
        let meta: Vec<(String, &'static str, u8)> = entries
            .iter()
            .map(|(label, _, entry, is_module, kind)| {
                let pass = match entry {
                    Ok((ScriptTiming::Classic, _)) => 0,
                    Ok((ScriptTiming::Defer, _)) => 1,
                    Ok((ScriptTiming::Async, _)) => 2,
                    // A module that cannot be fetched keeps its place so
                    // its `error` fires in order; a classic one is logged
                    // in its place.
                    Err(_) if *is_module => 1,
                    Err(_) => 0,
                };
                (label.clone(), *kind, pass)
            })
            .collect();
        let slots: Rc<std::cell::RefCell<Vec<Option<FetchedScript>>>> =
            Rc::new(std::cell::RefCell::new((0..meta.len()).map(|_| None).collect()));
        let scripts = futures::stream::iter(entries.into_iter().enumerate().map(move |(position, (label, node_id, entry, is_module, kind))| {
                let loader = loader.clone();
                let referrer = referrer.clone();
                let policy = policy.clone();
                let base = base.clone();
                let inspector = inspector.clone();
                let discovered = discovered.clone();
                let shared_module = match &entry {
                    Ok((_, Body::External(url, _))) if is_module => {
                        let shared = module_fetches.entry(url.clone()).or_insert_with(|| {
                            let (policy, loader, base, inspector, url) =
                                (policy.clone(), loader.clone(), base.clone(), inspector.clone(), url.clone());
                            async move {
                                let Some(policy) = policy else {
                                    return Err(ScriptOutcome::FetchFailed(FetchFailure::Transport(
                                        "no network policy for this page".into(),
                                    )));
                                };
                                let guard = inspector
                                    .begin_request(&url, "GET", ResourceType::Module, Some("parser"))
                                    .map(|g| g.waits_on(&rustkit_net::policy::SlotWait::new()));
                                let wait = guard.as_ref().and_then(|g| g.slot()).cloned();
                                let fetch = policy.fetch_module_waited(&loader, &url, &base, wait.as_ref());
                                let deadline = tokio::time::Instant::now() + SCRIPT_NETWORK_CAP;
                                let guard = guard.map(|g| g.deadline(deadline));
                                let fetched = tokio::time::timeout_at(deadline, fetch).await;
                                inspector::answer_module(guard, &fetched);
                                match fetched {
                                    Ok(Ok(module)) => Ok((module.final_url.to_string(), module.source)),
                                    Ok(Err(denial)) => Err(ScriptOutcome::FetchFailed(match denial {
                                        rustkit_net::policy::Denial::BadStatus(status) => FetchFailure::Status(status),
                                        denial => FetchFailure::Transport(format!("{denial}")),
                                    })),
                                    Err(_) => Err(ScriptOutcome::FetchFailed(FetchFailure::Transport(
                                        "timed out".into(),
                                    ))),
                                }
                            }
                            .boxed_local()
                            .shared()
                        });
                        Some(shared.clone())
                    }
                    _ => None,
                };
                let page_url = page_url.clone();
                async move {
                    let mut label = label;
                    let external = matches!(entry, Ok((_, Body::External(..))));
                    let requested = match &entry {
                        Ok((_, Body::External(url, _))) => Some(url.clone()),
                        _ => None,
                    };
                    let fetch_started = std::time::Instant::now();
                    // An inline script's errors are the page's; a fetched
                    // one's are until its response is known to be the
                    // document's origin all the way.
                    let mut without_detail = external;
                    let result = match entry {
                        Err(outcome) => Err(outcome),
                        Ok((timing, Body::Inline(text))) => Ok((timing, text)),
                        // A module is fetched through the policy's one
                        // module entry point (script destination, CORS,
                        // JavaScript MIME, 2xx, shield, budgets); its
                        // identity is the URL it ends up at.
                        // One fetch per module URL (see `module_fetches`).
                        Ok((timing, Body::External(..))) if is_module => match shared_module {
                            Some(shared) => shared.await.map(|(final_url, source)| {
                                without_detail = match Url::parse(&final_url) {
                                    Ok(landed) => script_error_detail::without_detail(page_url.as_ref(), requested.iter(), &landed),
                                    Err(_) => true,
                                };
                                label = final_url;
                                (timing, source)
                            }),
                            None => Err(ScriptOutcome::Skipped("module fetch not started")),
                        },
                        Ok((timing, Body::External(url, cors))) => {
                            let fetch = async {
                                let deadline = tokio::time::Instant::now() + SCRIPT_NETWORK_CAP;
                                let guard = inspector
                                    .begin_request(&url, "GET", ResourceType::Script, Some("parser"))
                                    .map(|g| g.timeout_at(deadline, "timed out"));
                                let request = referrer.get_for(url, RequestDestination::Script);
                                let request = match cors {
                                    Some(credentials) => script_cors::cors_request(request, credentials),
                                    None => request,
                                };
                                let fetched = tokio::time::timeout_at(deadline, loader.fetch(request)).await;
                                // `<script crossorigin>`: a response the CORS check refuses is a network error.
                                let refused = match (&fetched, cors) {
                                    (Ok(Ok(response)), Some(credentials)) if response.ok() => {
                                        script_cors::check(page_url.as_ref(), response, credentials).err()
                                    }
                                    _ => None,
                                };
                                match fetched {
                                    Ok(Ok(response)) if response.ok() && refused.is_some() => {
                                        let why = refused.unwrap_or_default();
                                        if let Some(guard) = guard {
                                            guard.received(&response).fail(FailureStage::Cors, "CORS refused");
                                        }
                                        Err(ScriptOutcome::FetchFailed(FetchFailure::Cors(why)))
                                    }
                                    Ok(Ok(response)) if response.ok() => {
                                        // A crossorigin script the CORS check allowed is reported in full.
                                        without_detail = cors.is_none()
                                            && script_error_detail::of_response(page_url.as_ref(), &response);
                                        let received = guard.map(|g| g.received(&response));
                                        match response.text().await {
                                            Ok(text) => {
                                                if let Some(received) = received {
                                                    received.read(text.len());
                                                }
                                                Ok((timing, text))
                                            }
                                            Err(e) => {
                                                if let Some(received) = received {
                                                    received.fail(FailureStage::Decode, "body is not UTF-8");
                                                }
                                                Err(ScriptOutcome::FetchFailed(FetchFailure::Transport(format!("{e}"))))
                                            }
                                        }
                                    }
                                    Ok(Ok(response)) => {
                                        if let Some(guard) = guard {
                                            guard.received(&response).unread();
                                        }
                                        Err(ScriptOutcome::FetchFailed(FetchFailure::Status(response.status.as_u16())))
                                    }
                                    // CORS-HOP-STOP: a redirect the CORS check refused, before its target
                                    // was asked, fails the script as the final response's refusal does.
                                    Ok(Err(rustkit_net::NetError::HttpError(rustkit_http::HttpError::RedirectRefused(why)))) => {
                                        if let Some(guard) = guard {
                                            guard.fail(FailureStage::Cors, "CORS refused");
                                        }
                                        Err(ScriptOutcome::FetchFailed(FetchFailure::Cors(why)))
                                    }
                                    Ok(Err(e)) => {
                                        inspector::fail_net(guard, &e);
                                        Err(ScriptOutcome::FetchFailed(FetchFailure::Transport(format!("{e}"))))
                                    }
                                    Err(_) => Err(ScriptOutcome::FetchFailed(FetchFailure::Transport(
                                        "timed out".into(),
                                    ))),
                                }
                            };
                            fetch.await
                        }
                    };
                    let fetched = ScriptFetched {
                        kind,
                        fetch: external.then(|| fetch_started.elapsed()),
                        arrived: external.then(std::time::Instant::now),
                        without_detail,
                    };
                    // A module's source is in: its imports start now. An
                    // external module's imports resolve against the URL it
                    // was served from (its label), an inline one's against
                    // the document.
                    if let (true, Ok((_, text))) = (is_module, &result) {
                        let base = match &requested {
                            Some(_) => Url::parse(&label).ok(),
                            None => Some(base.clone()),
                        };
                        if let Some(base) = base {
                            let _ = discovered.unbounded_send(module_prefetch::DiscoveredModule {
                                requested,
                                base,
                                source: text.clone(),
                            });
                        }
                    }
                    (position, (label, node_id, result, is_module, fetched))
                }
            }))
            // Started in document order, at most this many at once. A
            // fetch that lands frees its place at once: a slow early script
            // does not hold back the later fetches.
            .buffer_unordered(MAX_CONCURRENT_SCRIPT_LOADS);
        let filled = slots.clone();
        let driver = async move {
            // The stream (and with it every sender) is gone once drained,
            // which is what lets the walker finish.
            let fill = async move {
                let mut scripts = std::pin::pin!(scripts);
                while let Some((position, fetched)) = scripts.next().await {
                    filled.borrow_mut()[position] = Some(fetched);
                }
            };
            let walk = async move {
                if let Some(walker) = walker {
                    walker.await;
                }
            };
            futures::join!(fill, walk);
        }
        .boxed_local();
        Some(ScriptFeed { entries: meta, parser_sheets: Rc::new(parser_sheets), slots, driver: Some(driver), prefetch })
    }

    /// Fetch and run external scripts the page inserted.
    ///
    /// `wait` stays until each script prepared so far has fired `load` or
    /// `error`, or `deadline` passes. That is what holds `window` `load`.
    /// `wait` false only enqueues, and runs a body that has already arrived,
    /// so a script inserted from the load handler does not hold the event.
    /// `true` means the load must stop (cancelled, or the JS engine panicked).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn settle_inserted_scripts<P, Fut>(
        &self,
        id: EngineViewId,
        bindings: &DomBindings,
        log: &mut Vec<ScriptRecord>,
        loader: &Arc<ResourceLoader>,
        referrer: &SubresourceReferrer,
        inspector: &Arc<Inspector>,
        watch: Option<&NavWatch>,
        deadline: tokio::time::Instant,
        execute: bool,
        wait: bool,
        pump: &mut P,
    ) -> bool
    where
        P: FnMut(Option<(u64, u32)>) -> Fut,
        Fut: std::future::Future<Output = Option<script_net::Pump>>,
    {
        if nav_cancel::cancelled(watch) {
            return true;
        }
        let Some(inserted) = self.views.get(&id).map(|view| view.live_inserted.clone()) else {
            return true;
        };
        let rounds = if wait { 4 } else { 1 };
        for _ in 0..rounds {
            if nav_cancel::cancelled(watch) {
                inserted.abandon();
                return true;
            }
            let driving = wgate::bucket(wgate::HoldBucket::ScriptNet);
            let driven = nav_cancel::unless_cancelled(
                watch,
                script_net::drive_inserted_scripts(
                    bindings,
                    loader.clone(),
                    referrer,
                    inspector,
                    &inserted,
                    deadline,
                    execute,
                ),
            )
            .await;
            drop(driving);
            let Some(found) = driven else {
                inserted.abandon();
                return true;
            };
            // One drive stops after a fixed number of scripts. A page that
            // inserted more than that still has them queued; keep going
            // while a drive ran something or a response started more.
            let ran = found.requests;
            if Self::absorb_inserted_pump(log, inspector, found, &inserted) {
                return true;
            }
            if !wait {
                break;
            }
            let answered = pump(None).await;
            if let Some(found) = answered {
                let requests = found.requests;
                if Self::absorb_inserted_pump(log, inspector, found, &inserted) {
                    return true;
                }
                if requests == 0 && ran == 0 {
                    break;
                }
            } else if nav_cancel::cancelled(watch) {
                inserted.abandon();
                return true;
            } else {
                break;
            }
        }
        false
    }

    /// Record one inserted-script pump. `true` when the JS engine panicked
    /// and the queue has been dropped.
    pub(crate) fn absorb_inserted_pump(
        log: &mut Vec<ScriptRecord>,
        inspector: &Arc<Inspector>,
        found: script_net::Pump,
        inserted: &script_net::InsertedScripts,
    ) -> bool {
        for record in found.records {
            inspector_glue::log_script(log, inspector, record);
        }
        for message in found.threw {
            // Through `log_script`, as the records are: a limit that ended a continuation here is the
            // load's one stop (#2410).
            inspector_glue::log_script(
                log,
                inspector,
                ScriptRecord {
                    source: "network".into(),
                    bytes: 0,
                    elapsed_ms: 0,
                    outcome: ScriptOutcome::Threw(message),
                },
            );
        }
        if found.poisoned {
            inserted.abandon();
            log.push(ScriptRecord {
                source: "network".into(),
                bytes: 0,
                elapsed_ms: 0,
                outcome: ScriptOutcome::EngineFailed(EngineFailure::Panic),
            });
        }
        found.poisoned
    }

    /// Run the fetched `<script>`s: classic scripts in document order,
    /// then `defer`, then `async`; then `DOMContentLoaded`, `load`, and the
    /// page's timers up to `timer_horizon_ms` of virtual time. External
    /// scripts inserted while the document was loading do not delay
    /// `DOMContentLoaded`. They do delay `window` `load` and `readyState`
    /// `complete`: each runs and fires `load` or `error` first. Every
    /// outcome lands in the view's script log. A script not started once
    /// the budget of JavaScript time is spent is over budget. Network
    /// waits are not part of that budget.
    ///
    /// The document is fully parsed before any script runs, so a script
    /// sees the whole tree rather than the part above it. A script does not
    /// wait for the fetches of the scripts after it (LAT17): each runs once
    /// it and every script before it in its pass are in.
    pub(crate) async fn run_page_scripts(
        &mut self,
        id: EngineViewId,
        mut feed: ScriptFeed,
        budget: std::time::Duration,
        policy: Option<Arc<FetchPolicy>>,
        watch: Option<&NavWatch>,
        yield_inserted: bool,
        serve: Option<&mut ServeFn<'_>>,
    ) {
        // The page's scripts run on the view's bindings and log, taken out of
        // the view for the run so that the engine can lay the page out again
        // between the lifecycle steps (`refresh_layout_for_script`), which
        // needs the view. `&mut self` is held for the whole run, so nothing
        // else can look for them meanwhile.
        let (bindings, mut log) = match self.views.get_mut(&id) {
            Some(view) => match view.bindings.take() {
                Some(bindings) => (bindings, std::mem::take(&mut view.script_log)),
                None => return,
            },
            None => return,
        };
        let _turn = rustkit_js::DiagTurn::enter("load");
        if let Some(watch) = watch {
            rustkit_js::set_diag_nav(watch.nav_id);
        }
        // One budget of JavaScript time for the phase. Each script,
        // callback and microtask drain arms the watchdog on its own; the
        // fetches between them do not.
        let _js = install_load_script_js(&self.config, budget, id, true);
        charge_load_script_js_in_work(&self.config);
        // Out of the view, except while a safe point lends the engine out
        // between two scripts (LAT15): then the view holds them again, so
        // the window's input reaches the page's listeners.
        let mut slot = Some(bindings);
        let load_poisoned = Cell::new(false);
        self.run_page_scripts_with(
            id,
            &mut feed,
            budget,
            policy,
            &mut slot,
            &mut log,
            watch,
            yield_inserted,
            serve,
            &load_poisoned,
        )
        .await;
        let parked = script_net::take_parked_deliveries();
        let handed = script_net::take_handed_requests();
        if let Some(view) = self.views.get_mut(&id) {
            for delivery in parked {
                view.live_requests
                    .push(Box::pin(std::future::ready(delivery)));
            }
            // The timer horizon's requests still out (LOAD-WAITS-ON-TIMER-BEACONS).
            view.live_requests.extend(handed);
        }
        if let Some(view) = self.views.get_mut(&id) {
            log.append(&mut view.script_log);
            view.script_log = log;
            if let Some(bindings) = slot {
                view.bindings = Some(bindings);
            }
            // A panic in a script, listener or timer of the load: no later turn runs script in that context.
            view.doc.script_retired |= load_poisoned.get();
        }
    }

    /// Safe point (c) and its kin while a script's fetch is awaited
    /// (LAT15, LAT17): the bindings go back to the view so the window's
    /// input reaches the listeners the scripts so far added, and come back
    /// after. Without `serve` (or a watch) the load only yields.
    pub(crate) async fn lend_at_safe_point(
        &mut self,
        id: EngineViewId,
        watch: Option<&NavWatch>,
        serve: &mut Option<&mut ServeFn<'_>>,
        slot: &mut Option<DomBindings>,
        log: &mut Vec<ScriptRecord>,
        poisoned: &Cell<bool>,
    ) {
        match (serve.is_some(), watch) {
            (true, Some(watch)) => {
                // PANIC-LEND-AT-SAFE-POINT: a script of this load panicked, so the context may be left
                // mid-call and must run no more script. The view is retired at the panic (here, before
                // the bindings go back to it), not when the load ends: a click or an eval the window
                // sent meanwhile is served at this safe point and would run in it.
                if poisoned.get() {
                    self.retire_script(id);
                }
                if let Some(view) = self.views.get_mut(&id) {
                    view.bindings = slot.take();
                }
                self.safe_point(id, watch, serve).await;
                // What the served commands logged (a listener that threw,
                // one the budget stopped) follows the scripts already run,
                // in time order.
                if let Some(view) = self.views.get_mut(&id) {
                    log.append(&mut view.script_log);
                }
                *slot = self.views.get_mut(&id).and_then(|view| view.bindings.take());
                // The other way round: a command served here panicked (a timer's turn) and its catch site
                // retired the view. The load's own cell follows, or its next parser script runs in the
                // panicked context.
                self.spread_retirement(id);
                if self.views.get(&id).is_some_and(|view| view.doc.script_retired) {
                    poisoned.set(true);
                }
            }
            _ => tokio::task::yield_now().await,
        }
    }

    /// The load ended because its page asked to navigate: the requests the
    /// page made before that still go out, as in Chromium, with nobody to
    /// answer (LAT17). Not when the load goes on (the window did not take
    /// the navigation): the page then gets its answers as usual.
    ///
    /// `queued` was taken from the page before the safe point. If the load
    /// goes on after all, they start as live requests and the page gets its
    /// answers from the live loop, after the load.
    pub(crate) fn send_leaving_requests(
        &mut self,
        id: EngineViewId,
        queued: Vec<rustkit_bindings::NetRequest>,
        policy: &Option<Arc<FetchPolicy>>,
        loader: &Arc<ResourceLoader>,
        inspector: &Arc<Inspector>,
        watch: Option<&NavWatch>,
    ) {
        let Some(policy) = policy.as_ref() else {
            return;
        };
        if queued.is_empty() {
            return;
        }
        if nav_cancel::cancelled(watch) {
            let deadline = tokio::time::Instant::now() + SCRIPT_NETWORK_CAP;
            let sent = script_net::send_for_leaving_page(policy, loader, queued, deadline, inspector);
            debug!(sent, "The page left with requests out: sent, unanswered");
            return;
        }
        let Some(view) = self.views.get_mut(&id) else { return };
        let deadline = tokio::time::Instant::now() + LIVE_REQUEST_TIMEOUT;
        for request in queued {
            let out = view.live_requests.len();
            view.live_requests.push(script_net::start_live(
                policy.clone(),
                loader.clone(),
                request,
                deadline,
                inspector.clone(),
                out,
            ));
        }
    }

    /// What the page has queued for the network and not yet sent.
    pub(crate) fn take_queued_requests(slot: &Option<DomBindings>) -> Vec<rustkit_bindings::NetRequest> {
        let Some(bindings) = slot.as_ref() else { return Vec::new() };
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| bindings.take_net_requests())).unwrap_or_default()
    }

    pub(crate) async fn run_page_scripts_with(
        &mut self,
        id: EngineViewId,
        feed: &mut ScriptFeed,
        _budget: std::time::Duration,
        policy: Option<Arc<FetchPolicy>>,
        slot: &mut Option<DomBindings>,
        log: &mut Vec<ScriptRecord>,
        watch: Option<&NavWatch>,
        yield_inserted: bool,
        mut serve: Option<&mut ServeFn<'_>>,
        poisoned: &Cell<bool>,
    ) {
        let Some(bindings) = slot.as_ref() else { return };
        let horizon_ms = self.config.timer_horizon_ms;
        let post_load_live = self.config.post_load_requests_live;
        let loop_limit = self.config.script_loop_iteration_limit;
        let net_rounds = self.config.script_network_rounds;
        let loader = self.loader.clone();
        let referrer = self.subresource_referrer(id);
        let Some(view) = self.views.get(&id) else { return };
        let document_url = view.url.clone();
        let inspector = view.inspector.clone();
        let view_document = view.document.clone();
        bindings.set_scroll_state(view.scroll_offset, view.max_scroll_offset);
        if view.view_blurred {
            let _ = bindings.set_view_focused(false);
        }
        bindings.set_loop_iteration_limit(loop_limit);
        bindings.set_max_job_iterations(microtask_job_cap(&self.config));
        bindings.set_armed_max_job_iterations(armed_microtask_job_cap(&self.config));

        // Execution order: classic, defer (module scripts run here, in
        // document order with them), async (stable within each). A module
        // whose fetch failed keeps its place so its `error` event fires in
        // order; a classic script failure is only logged, in its place.
        // Each is taken from the feed when its turn comes, waiting for its
        // fetch only then (LAT17).
        let prefetch = feed.prefetch.clone();
        let prefetch = &prefetch;
        let mut order: Vec<usize> = (0..feed.entries.len()).collect();
        order.sort_by_key(|&position| feed.entries[position].2);

        // A panic inside the JS engine leaves its state unknowable: record
        // it and run nothing more on this page.
        // `f` is given the source's label.
        let run = |bindings: &DomBindings, source: String, bytes: usize, f: &dyn Fn(&str) -> Result<(), String>| {
            // Lifecycle steps (`DOMContentLoaded`, `load`, timers) still run
            // after the budget is spent. Only a script not yet started is
            // skipped; that check is at the script loop. With interruption
            // off a step runs to its end, so it is not an over-budget record.
            let started = std::time::Instant::now();
            // One execution: the script or callback, and the microtask drain
            // `evaluate` runs before it returns. The turn is not armed
            // across a later network wait.
            let (caught, stopped) = with_script_js(bindings, || {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&source)))
            });
            let elapsed_ms = started.elapsed().as_millis() as u64;
            let outcome = if stopped {
                log_script_stopped(&source, elapsed_ms, take_script_js_overrun());
                ScriptOutcome::OverBudget
            } else {
                match caught {
                    Ok(Ok(())) => ScriptOutcome::Ran,
                    Ok(Err(message)) => ScriptOutcome::Threw(message),
                    Err(_) => {
                        poisoned.set(true);
                        ScriptOutcome::EngineFailed(EngineFailure::Panic)
                    }
                }
            };
            ScriptRecord {
                source,
                bytes,
                elapsed_ms,
                outcome,
            }
        };
        let strip = |e: rustkit_bindings::BindingError| {
            let message = e.to_string();
            message
                .strip_prefix("JS error: Execution error: ")
                .map(str::to_string)
                .unwrap_or(message)
        };

        // Import maps (inline only, as the spec has it) are read before any
        // module is resolved. A map that is not usable is reported and
        // changes nothing.
        if let Some(document) = view_document.clone() {
            let mut maps: Vec<String> = Vec::new();
            document.traverse(|node| {
                if node.tag_name().map(|t| t.eq_ignore_ascii_case("script")) == Some(true)
                    && node.get_attribute("src").is_none()
                    && node
                        .get_attribute("type")
                        .map(|t| t.trim().eq_ignore_ascii_case("importmap"))
                        .unwrap_or(false)
                {
                    maps.push(node.text_content());
                }
            });
            for text in maps {
                if let Err(message) = bindings.add_import_map(&text) {
                    let record = ScriptRecord {
                        source: "importmap".into(),
                        bytes: text.len(),
                        elapsed_ms: 0,
                        outcome: ScriptOutcome::EngineFailed(EngineFailure::ImportMap(message)),
                    };
                    inspector_glue::log_script(log, &inspector, record);
                }
            }
        }
        let _ = bindings.set_ready_state("loading");
        let scripts_started = std::time::Instant::now();
        let mut frame_at = std::time::Instant::now();
        let modules_fetched = Cell::new(0usize);
        let mut external_scripts = 0usize;
        // What listeners reported while a script ran, for the script log at
        // the next lifecycle step.
        let mut carried: Vec<String> = Vec::new();
        // A cancelled load runs none of the rest; each still gets its one
        // Inspector record, arrived or not.
        let cancel_rest = |feed: &mut ScriptFeed, rest: &mut dyn Iterator<Item = usize>| {
            for position in rest {
                let taken = feed.slots.borrow_mut()[position].take();
                match taken {
                    Some((label, _, _, _, facts)) => facts.cancelled(&inspector, &label),
                    None => {
                        let (label, kind, _) = &feed.entries[position];
                        ScriptFetched { kind, fetch: None, arrived: None, without_detail: true }.cancelled(&inspector, label);
                    }
                }
            }
        };
        let follows = self.config.follows_script_navigation;
        // The leave boundary is offered once per load: a navigation the
        // window does not take (nothing reported it) does not turn every
        // later boundary into a safe point, and the requests later scripts
        // make stay with the load's own pump.
        let mut offered = false;
        let mut rest = order.into_iter();
        // `readyState` has moved on from `loading`.
        let mut parsing_ended = false;
        // Counts the scripts that reach their run, as before LAT17.
        #[cfg(test)]
        let mut index = 0usize;
        while let Some(position) = rest.next() {
            // Between scripts, on the same cadence as a live turn: the load
            // stays pending and the poll loop publishes the frame.
            //
            // Safe point (c) (LAT15): the bindings go back to the view for
            // it, so a click reaches the listeners the scripts so far added.
            // At once when the last script asked to leave the page: the
            // safe point reports it, and the window's navigation ends this
            // load (LAT17).
            let leaving = follows
                && !offered
                && serve.is_some()
                && slot.as_ref().is_some_and(|bindings| bindings.navigation_requested());
            offered |= leaving;
            if leaving || frame_at.elapsed() >= std::time::Duration::from_millis(LIVE_FRAME_MS) {
                // Taken before the safe point: once the window takes the
                // navigation it raises the interrupt word, and the old
                // page's queue can no longer be read.
                let queued = if leaving { Self::take_queued_requests(slot) } else { Vec::new() };
                feed.alongside(self.lend_at_safe_point(id, watch, &mut serve, slot, log, poisoned)).await;
                frame_at = std::time::Instant::now();
                self.send_leaving_requests(id, queued, &policy, &loader, &inspector, watch);
            }
            // Its fetch, if it is still out. The others keep arriving
            // meanwhile, and the window is served every frame (LAT17).
            let fetched = loop {
                if nav_cancel::cancelled(watch) {
                    debug!("Navigation cancelled: the rest of its scripts do not run");
                    cancel_rest(feed, &mut std::iter::once(position).chain(&mut rest));
                    return;
                }
                if let Some(fetched) = feed.take(position) {
                    break fetched;
                }
                let waiting = wgate::bucket(wgate::HoldBucket::ScriptFetch);
                // Served every frame while it waits; with nothing to serve
                // (the same-thread load) it waits for the slot alone.
                let serving = serve.is_some() && watch.is_some();
                let tick = async move {
                    match serving {
                        true => tokio::time::sleep(std::time::Duration::from_millis(LIVE_FRAME_MS)).await,
                        false => std::future::pending::<()>().await,
                    }
                };
                let arrived = nav_cancel::unless_cancelled(watch, feed.wait_for(position, tick)).await;
                drop(waiting);
                if arrived == Some(false) {
                    feed.alongside(self.lend_at_safe_point(id, watch, &mut serve, slot, log, poisoned)).await;
                    frame_at = std::time::Instant::now();
                }
            };
            let (label, node_id, result, is_module, facts) = fetched;
            // Only a parser-blocking script (classic, no `defer`, no `async`) runs while the parser
            // still has a document to cut: `stop()` from any other finds it finished (Chrome 148).
            let parser_blocking = !is_module && matches!(&result, Ok((ScriptTiming::Classic, _)));
            let source = match result {
                Ok((_, text)) => Ok(text),
                Err(outcome) if is_module => Err(outcome),
                Err(outcome) => {
                    // A classic script that will not run: logged in its place. One the CORS check refused
                    // fires `error` at its element, as in Chrome 148 (SCRIPT-CROSSORIGIN-MODE).
                    let cors = matches!(outcome, ScriptOutcome::FetchFailed(FetchFailure::Cors(_)));
                    let record = ScriptRecord { source: label, bytes: 0, elapsed_ms: 0, outcome };
                    facts.ended(&inspector, &record, None, cors.then_some("error"));
                    inspector_glue::log_script(log, &inspector, record);
                    if let (true, Some(bindings)) = (cors, slot.as_ref()) {
                        let _ = bindings.fire_script_event(node_id, "error");
                    }
                    continue;
                }
            };
            let Some(bindings) = slot.as_ref() else {
                debug!(source = %label, "The page's bindings went away at a safe point: the rest of its scripts do not run");
                facts.cancelled(&inspector, &label);
                cancel_rest(feed, &mut rest);
                return;
            };
            // Between two scripts: a cancelled load runs none of the rest.
            #[cfg(test)]
            {
                load_phase(&format!("script:{index}"));
                index += 1;
            }
            if nav_cancel::cancelled(watch) {
                debug!(source = %label, "Navigation cancelled: the rest of its scripts do not run");
                facts.cancelled(&inspector, &label);
                cancel_rest(feed, &mut rest);
                return;
            }
            // The parser is done once the classic scripts have run: the
            // deferred and module scripts (and the async ones this load runs
            // after them) see `interactive` (HTML §13.2.7 "the end"; Chrome
            // for Testing 148 fires `readystatechange` before the first of
            // them). The DOMContentLoaded step's own update is then a no-op.
            if !parsing_ended && feed.entries[position].2 >= 1 {
                parsing_ended = true;
                // A stop() a handler made before this point has made the document `complete`.
                if !bindings.consume_stop() {
                    let _ = bindings.set_ready_state("interactive");
                }
            }
            let text = match source {
                Ok(text) => text,
                Err(outcome) => {
                    // A module script that could not be fetched: logged, and
                    // its element hears `error`.
                    let record = ScriptRecord {
                        source: label,
                        bytes: 0,
                        elapsed_ms: 0,
                        outcome,
                    };
                    facts.ended(&inspector, &record, None, Some("error"));
                    log.push(record);
                    let _ = bindings.fire_script_event(node_id, "error");
                    continue;
                }
            };
            if poisoned.get() || script_js_exhausted() {
                let record = ScriptRecord {
                    source: label,
                    bytes: text.len(),
                    elapsed_ms: 0,
                    outcome: if poisoned.get() {
                        ScriptOutcome::Skipped("JS engine panicked earlier on this page")
                    } else {
                        ScriptOutcome::OverBudget
                    },
                };
                facts.ended(&inspector, &record, None, None);
                log.push(record);
                continue;
            }
            // A script over MAX_PAGE_SCRIPT_BYTES is not started: Boa's
            // parse of it alone would take more memory than a page should
            // (about 85 bytes per source byte at its peak).
            if text.len() > MAX_PAGE_SCRIPT_BYTES {
                let record = ScriptRecord {
                    source: label,
                    bytes: text.len(),
                    elapsed_ms: 0,
                    outcome: ScriptOutcome::Skipped("too large to run inside the script budget"),
                };
                facts.ended(&inspector, &record, None, None);
                log.push(record);
                continue;
            }
            if is_module {
                // The identity of a module is the URL it was served from; an
                // inline module is the document plus its position.
                let module_url = match (label.strip_prefix("inline#"), &document_url) {
                    (Some(position), Some(document)) => format!("{document}#inline-module-{position}"),
                    _ => label.clone(),
                };
                // Named by the engine, so its positions read `inline#n`; a
                // page module whose URL merely ends the same way does not.
                if module_url != label {
                    inspector.alias_script(&module_url, &label);
                }
                // An inline module is the page's own code; an external one
                // is what its fetch found it to be.
                match (label.starts_with("inline#"), &document_url) {
                    (true, Some(document)) => bindings.register_script(&module_url, document.as_str(), false),
                    _ => bindings.register_script(&module_url, &module_url, facts.without_detail),
                }
                info!(source = %label, bytes = text.len(), "Running module script");
                let module_started = std::time::Instant::now();
                let (begun, begin_stopped) = with_script_js(bindings, || {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        bindings.begin_module(&module_url, &text)
                    }))
                });
                let (outcome, event) = if begin_stopped {
                    log_script_stopped(
                        &label,
                        module_started.elapsed().as_millis() as u64,
                        take_script_js_overrun(),
                    );
                    (ScriptOutcome::OverBudget, None)
                } else {
                    match begun {
                        Err(_) => {
                            poisoned.set(true);
                            (ScriptOutcome::EngineFailed(EngineFailure::Panic), None)
                        }
                        // A syntax error: the module graph was never built.
                        Ok(Err(message)) => (ScriptOutcome::Threw(message), Some("error")),
                        Ok(Ok(handle)) => {
                            if let (Some(policy), Some(document)) = (&policy, &document_url) {
                                let mut count = modules_fetched.get();
                                let importing = wgate::bucket(wgate::HoldBucket::ScriptNet);
                                let found = feed.alongside(nav_cancel::unless_cancelled(
                                    watch,
                                    script_net::pump_modules(
                                        bindings,
                                        policy,
                                        &loader,
                                        tokio::time::Instant::now() + SCRIPT_NETWORK_CAP,
                                        document,
                                        &mut count,
                                        &inspector,
                                        Some(prefetch),
                                    ),
                                ))
                                .await;
                                drop(importing);
                                let Some(found) = found else {
                                    // Cancelled while its imports were fetched:
                                    // the graph never runs.
                                    facts.cancelled(&inspector, &label);
                                    cancel_rest(feed, &mut rest);
                                    return;
                                };
                                modules_fetched.set(count);
                                if found.poisoned {
                                    poisoned.set(true);
                                }
                            }
                            if script_js_exhausted() {
                                // A module fetch's JavaScript (not the wait) spent
                                // the budget. The graph is not evaluated.
                                if script_js_stopped() {
                                    log_script_stopped(
                                        &label,
                                        script_js_stopped_ms(),
                                        take_script_js_overrun(),
                                    );
                                }
                                (ScriptOutcome::OverBudget, None)
                            } else {
                                let (polled, poll_stopped) = with_script_js(bindings, || {
                                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                        bindings.poll_module(&handle)
                                    }))
                                });
                                if poll_stopped {
                                    log_script_stopped(
                                        &label,
                                        module_started.elapsed().as_millis() as u64,
                                        take_script_js_overrun(),
                                    );
                                    (ScriptOutcome::OverBudget, None)
                                } else {
                                    match polled {
                                        Err(_) => {
                                            poisoned.set(true);
                                            (
                                                ScriptOutcome::EngineFailed(EngineFailure::Panic),
                                                None,
                                            )
                                        }
                                        // Loaded and run (a pending top-level `await` is
                                        // still running): the element hears `load`.
                                        Ok(rustkit_bindings::ModuleState::Done)
                                        | Ok(rustkit_bindings::ModuleState::Evaluating) => {
                                            (ScriptOutcome::Ran, Some("load"))
                                        }
                                        // The graph loaded and ran, and threw: reported,
                                        // and the fetch itself succeeded.
                                        Ok(rustkit_bindings::ModuleState::Threw(message)) => {
                                            (ScriptOutcome::Threw(message), Some("load"))
                                        }
                                        // The graph could not be loaded or linked.
                                        Ok(rustkit_bindings::ModuleState::Failed(message)) => (
                                            ScriptOutcome::Threw(format!(
                                                "module graph failed: {message}"
                                            )),
                                            Some("error"),
                                        ),
                                        Ok(rustkit_bindings::ModuleState::Loading) => (
                                            ScriptOutcome::Threw(
                                                "module imports were not loaded".into(),
                                            ),
                                            Some("error"),
                                        ),
                                    }
                                }
                            }
                        }
                    }
                };
                let elapsed_ms = module_started.elapsed().as_millis() as u64;
                // What the module logged comes before what it threw: module
                // evaluation ends in no `evaluate_script`, which would flush.
                bindings.flush_console();
                let record = ScriptRecord {
                    source: label.clone(),
                    bytes: text.len(),
                    elapsed_ms,
                    outcome,
                };
                facts.ended(&inspector, &record, Some(module_started), event);
                inspector_glue::log_script(log, &inspector, record);
                inspector_glue::drain_script_reports(bindings, &inspector, &mut carried, &label);
                if let Some(event) = event {
                    let _ = bindings.fire_script_event(node_id, event);
                }
                // A `stop()` from a module finds the parser finished: nothing to cut.
                if bindings.take_stop_request() {
                    bindings.mark_parser_stopped();
                    self.release_stopped_images(id, bindings.take_stopped_image_writes());
                }
                continue;
            }
            info!(source = %label, bytes = text.len(), "Running page script");
            // The script runs under a name its positions carry: its
            // `inline#n` label, or for an external one `script#n`, which
            // the Inspector shows as its URL. Not the URL itself: that would
            // make it the base of the script's dynamic `import()`s.
            // The same names with the Inspector on or off, so the script
            // log reads the same either way; only a listening Inspector
            // records which URL each stands for. The console-log switch, when
            // set, records the same names so a log line can show the URL.
            let external: Option<String> = if label.starts_with("inline#") {
                if let Some(url) = document_url.as_ref() {
                    crate::console_log::alias(inspector.view_id(), &label, url.as_str());
                }
                // The page's own code: its `error` events name the document.
                bindings.register_script(&label, document_url.as_ref().map_or("", |url| url.as_str()), false);
                None
            } else {
                external_scripts += 1;
                let name = format!("script#{external_scripts}");
                inspector.alias_script(&name, &label);
                crate::console_log::alias(inspector.view_id(), &name, &label);
                // What its `error` events may say was decided at its fetch.
                bindings.register_script(&name, &label, facts.without_detail);
                Some(name)
            };
            let began = std::time::Instant::now();
            let record = run(bindings, label, text.len(), &|label| {
                let name = external.as_deref().unwrap_or(label);
                // `document.currentScript` is this element while it runs.
                let _ = bindings.set_current_script(Some(node_id));
                let evaluate = || bindings.evaluate_named(&text, name).map(|_| ()).map_err(strip);
                let result = match view_document.as_deref() {
                    Some(doc) if parser_blocking => bindings.with_parser_sheets(doc, &feed.parser_sheets, position, evaluate),
                    _ => evaluate(),
                };
                let _ = bindings.set_current_script(None);
                result
            });
            facts.ended(&inspector, &record, Some(began), None);
            let source = record.source.clone();
            inspector_glue::log_script(log, &inspector, record);
            // What its listeners threw (a synchronous `click()`, an `on*`
            // attribute) is this script's in the Inspector; the script log
            // keeps it for the next lifecycle step (`carried`).
            inspector_glue::drain_script_reports(bindings, &inspector, &mut carried, &source);
            // `window.stop()` in this script: the parser stops where it is. What follows the
            // script in the document was never parsed (Chrome 148), no later parser script runs.
            // The page itself goes on: this script, its timers and its handlers are not stopped.
            if bindings.take_stop_request() {
                // Chrome 148: a stopped document never fires DOMContentLoaded or load.
                bindings.mark_parser_stopped();
                // What was in flight AT the stop() call is let go: the images script had written
                // the `src` of then, which no fetch has started for. A write after the call (the
                // same script, a timer, a later script) loads.
                self.release_stopped_images(id, bindings.take_stopped_image_writes());
                if parser_blocking {
                    if let Some(script) = view_document.as_ref().and_then(|document| document.get_node(rustkit_dom::NodeId::new(node_id))) {
                        let mut at = Some(script);
                        while let Some(node) = at {
                            while let Some(next) = node.next_sibling() {
                                next.remove_from_parent();
                            }
                            at = node.parent();
                        }
                    }
                    cancel_rest(feed, &mut rest);
                    break;
                }
            }
        }
        // The last script (or a promise reaction it queued, drained with
        // it) asked to leave: the same boundary as between two scripts, so
        // the page fires no DOMContentLoaded or `load` (LAT17).
        if follows
            && !offered
            && serve.is_some()
            && slot.as_ref().is_some_and(|bindings| bindings.navigation_requested())
        {
            let queued = Self::take_queued_requests(slot);
            feed.alongside(self.lend_at_safe_point(id, watch, &mut serve, slot, log, poisoned)).await;
            self.send_leaving_requests(id, queued, &policy, &loader, &inspector, watch);
        }
        if poisoned.get() || nav_cancel::cancelled(watch) {
            return;
        }
        let Some(bindings) = slot.as_ref() else { return };

        info!(
            elapsed_ms = scripts_started.elapsed().as_millis() as u64,
            "Page scripts ran (fetching the module graphs included)"
        );
        // What the scripts asked of the network, answered before the
        // lifecycle events fire (a handler can start more; see the rounds).
        // Delivery only: the timers run in their own step below.
        load_phase("network");
        let pump = |timers: Option<(u64, u32)>, requests: bool| {
            let policy = policy.clone();
            let loader = loader.clone();
            let document = document_url.clone();
            let modules_fetched = &modules_fetched;
            let inspector = &inspector;
            async move {
                match policy {
                    Some(policy) => {
                        let mut count = modules_fetched.get();
                        // Network requests and dynamic imports alternate:
                        // one can start the other. The deadline is the
                        // network cap, not what is left of the script budget.
                        // Inserted scripts are not fetched here. The ones
                        // prepared while the document is still loading are
                        // settled after DOMContentLoaded and before window
                        // load.
                        let _settling = wgate::bucket(wgate::HoldBucket::ScriptNet);
                        let found = nav_cancel::unless_cancelled(
                            watch,
                            script_net::pump_all(
                                bindings,
                                &policy,
                                &loader,
                                tokio::time::Instant::now() + SCRIPT_NETWORK_CAP,
                                net_rounds,
                                timers,
                                document.as_ref(),
                                &mut count,
                                inspector,
                                requests,
                                post_load_live,
                            ),
                        )
                        .await;
                        modules_fetched.set(count);
                        found
                    }
                    None => None,
                }
            }
        };
        let after_scripts = pump(None, true).await;
        if nav_cancel::cancelled(watch) {
            return;
        }
        if let Some(mut found) = after_scripts {
            for record in found.records.drain(..) {
                inspector_glue::log_script(log, &inspector, record);
            }
            if found.poisoned {
                let record = ScriptRecord {
                    source: "network".into(),
                    bytes: 0,
                    elapsed_ms: 0,
                    outcome: ScriptOutcome::EngineFailed(EngineFailure::Panic),
                };
                inspector_glue::log_script(log, &inspector, record);
                return;
            }
            for message in found.threw {
                let record = ScriptRecord {
                    source: "network".into(),
                    bytes: 0,
                    elapsed_ms: 0,
                    outcome: ScriptOutcome::Threw(message),
                };
                inspector_glue::log_script(log, &inspector, record);
            }
        }

        let timers_ran = Cell::new(0u32);
        let mut yielded = false;
        // Lifecycle events and timers. Listener/callback exceptions are
        // caught in JS and drained after each step.
        let steps: [(&str, &dyn Fn() -> Result<(), String>); 2] = [
            ("event:DOMContentLoaded", &|| {
                if bindings.consume_stop() {
                    return Ok(());
                }
                bindings.set_ready_state("interactive").map_err(strip)?;
                bindings
                    .fire_lifecycle_event(rustkit_bindings::LifecycleTarget::Document, "DOMContentLoaded")
                    .map_err(strip)?;
                bindings
                    .fire_lifecycle_event(rustkit_bindings::LifecycleTarget::Window, "DOMContentLoaded")
                    .map_err(strip)
            }),
            ("event:load", &|| {
                if bindings.consume_stop() {
                    return Ok(());
                }
                bindings.set_ready_state("complete").map_err(strip)?;
                bindings
                    .fire_lifecycle_event(rustkit_bindings::LifecycleTarget::Window, "load")
                    .map_err(strip)
            }),
        ];
        for (index, (source, step)) in steps.into_iter().enumerate() {
            if nav_cancel::cancelled(watch) {
                return;
            }
            // What the scripts (or the previous step) wrote is laid out
            // before the next step runs, so its script reads fresh geometry.
            self.refresh_layout_for_script(id, bindings);
            // From `load` on, what the page asks of the network is the live
            // loop's (`post_load_requests_live`). The images its scripts
            // added before `load` delay it, so they are fetched now, not
            // with those the load handler and the timers add.
            let after_load = post_load_live && source != "event:DOMContentLoaded";
            let leaving = self.config.follows_script_navigation && bindings.navigation_requested();
            // E54: before the window's `load`, every image that has settled
            // hears its own `load` or `error`. The images of the markup
            // arrived before the scripts ran; what the scripts added is
            // waited for here (as the app loads a page), one subresource
            // budget at most, and an image still out then goes on as live
            // work and hears its event when it arrives. A handler may name
            // another image (a placeholder's `onload` setting the real
            // `src`): that one gets one more wait of the same length, and
            // no further round, so the window's `load` is at most two
            // budgets behind the scripts whatever the handlers do.
            // Only before `load`, at most two rounds (`source` does not change in the loop: the
            // condition was a `while` on it, which clippy refuses as a loop condition that never
            // changes).
            let rounds = if source == "event:load" { 2 } else { 0 };
            for _round in 1..=rounds {
                self.note_image_writes_of(id, bindings);
                if after_load && !leaving {
                    match nav_cancel::unless_cancelled(watch, self.load_images_added_by_scripts(id)).await {
                        None => return,
                        Some(Ok(0)) => {}
                        Some(Ok(count)) => {
                            info!(count, "Loaded images added by page scripts before load");
                            if let Err(e) = self.relayout_for(id, RelayoutCause::ImageLoaded { count }) {
                                warn!(?e, "relayout after images added before load failed");
                            }
                        }
                        Some(Err(e)) => warn!(?e, "Failed to load images added by page scripts"),
                    }
                }
                let (_, events) = self.image_events_due(id, false);
                if events.is_empty() {
                    break;
                }
                info!(count = events.len(), "Images settled before load: firing load/error");
                // Not sliced like the live turn's events: the whole batch
                // runs here under the load's one script budget, which can
                // stop it (R1 probe e).
                let record = run(bindings, "event:image".to_string(), 0, &|_| {
                    Self::fire_image_events(bindings, &events);
                    Ok(())
                });
                if record.outcome != ScriptOutcome::Ran {
                    inspector_glue::log_script(log, &inspector, record);
                }
                if poisoned.get() || nav_cancel::cancelled(watch) {
                    return;
                }
                self.refresh_layout_for_script(id, bindings);
            }
            info!(%source, "Running page lifecycle step");
            load_phase(source);
            inspector.lifecycle(if index == 0 { "DOMContentLoaded" } else { "load" });
            let step_started = std::time::Instant::now();
            let record = run(bindings, source.to_string(), 0, &|_| step());
            info!(
                %source,
                elapsed_ms = step_started.elapsed().as_millis() as u64,
                callbacks = timers_ran.get(),
                "Page lifecycle step done"
            );
            // Only an escaped error (the loop limit, a panic) is worth a
            // record of its own; a clean step is not a script.
            // The step's time is recorded once: on its own record when it
            // has one, else on the first error it reported (SCRIPT-TIME-DUP).
            let mut step_ms = step_started.elapsed().as_millis() as u64;
            if record.outcome != ScriptOutcome::Ran {
                step_ms = 0;
                inspector_glue::log_script(log, &inspector, record);
            }
            if poisoned.get() {
                return;
            }
            // The step's requests are answered now. The timer horizon is
            // its own loop below, so a response here does not run timers.
            if let Some(found) = pump(None, !after_load).await {
                for record in found.records {
                    inspector_glue::log_script(log, &inspector, record);
                }
                for message in found.threw {
                    let record = ScriptRecord {
                        source: "network".into(),
                        bytes: 0,
                        elapsed_ms: step_started.elapsed().as_millis() as u64,
                        outcome: ScriptOutcome::Threw(message),
                    };
                    inspector_glue::log_script(log, &inspector, record);
                }
                if found.poisoned {
                    let record = ScriptRecord {
                        source: "network".into(),
                        bytes: 0,
                        elapsed_ms: step_started.elapsed().as_millis() as u64,
                        outcome: ScriptOutcome::EngineFailed(EngineFailure::Panic),
                    };
                    inspector_glue::log_script(log, &inspector, record);
                    return;
                }
            }
            for message in carried.drain(..) {
                log.push(ScriptRecord {
                    source: source.to_string(),
                    bytes: 0,
                    elapsed_ms: std::mem::take(&mut step_ms),
                    outcome: ScriptOutcome::Threw(message),
                });
            }
            inspector_glue::drain_reports(bindings, &inspector, log, source, step_ms);
            // External scripts prepared while the document is still loading
            // do not hold DOMContentLoaded. They do hold `window` `load`
            // and `readyState` `complete`: each runs, and its element hears
            // `load` or `error`, before those fire. The wait is the network
            // cap. A script inserted by the load handler itself is after
            // the event, so it is settled below without waiting.
            //
            // A yielding load returns here instead of waiting out the
            // chain. The document stays `interactive`. Live turns run the
            // scripts, one arrived body each, and fire `load` when the
            // chain is idle. A page with nothing queued does not yield:
            // `load` still fires before this call returns.
            if index == 0
                && yield_inserted
                && self.inserted_chain_pending(id, bindings, &loader, &referrer, &inspector)
            {
                if let Some(watch) = watch {
                    if let Some(view) = self.views.get_mut(&id) {
                        view.load_tail = Some(watch.nav_id);
                        yielded = true;
                    }
                }
                if yielded {
                    break;
                }
            }
            if index == 0
                && self
                    .settle_inserted_scripts(
                        id,
                        bindings,
                        log,
                        &loader,
                        &referrer,
                        &inspector,
                        watch,
                        tokio::time::Instant::now() + SCRIPT_NETWORK_CAP,
                        true,
                        true,
                        // Before `load`: the page's requests are answered here.
                        &mut |timers| pump(timers, true),
                    )
                    .await
            {
                return;
            }
        }
        // The timer horizon, one frame at a time. A callback that changes
        // the page is laid out before the next slice, and the yield lets
        // the load's poll loop publish that frame while later timers and
        // the parser's remaining work continue. A single callback is not
        // cut short: the slice stops between callbacks.
        if !yielded && !poisoned.get() && !nav_cancel::cancelled(watch) {
            let mut remaining = MAX_TIMER_CALLBACKS;
            // Slices of virtual time, not real time (LOAD-VIRTUAL-TIME).
            let virtual_frames = self.config.virtual_load_frames;
            // The script time of every slice, for the errors the timers reported (H19c).
            let mut timers_ms: u64 = 0;
            loop {
                if nav_cancel::cancelled(watch) {
                    return;
                }
                self.refresh_layout_for_script(id, bindings);
                let step_started = std::time::Instant::now();
                let (caught, stopped) = with_script_js(bindings, || {
                    let _job = rustkit_js::DiagJob::enter("timer");
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        #[cfg(test)]
                        timer_turn_tests_hook::before_timers();
                        if virtual_frames {
                            bindings.run_timers_for_virtual_frame(horizon_ms, remaining, LIVE_FRAME_MS)
                        } else {
                            bindings.run_timers_for_frame(horizon_ms, remaining, LIVE_FRAME_MS)
                        }
                    }))
                });
                let slice_ms = step_started.elapsed().as_millis() as u64;
                // A slice that ends in a record of its own (stopped, threw)
                // has its time there, not in the errors' (SCRIPT-TIME-DUP).
                if !(stopped || matches!(caught, Ok(Err(_)) | Err(_))) {
                    timers_ms += slice_ms;
                }
                // A slice the budget stopped is one over-budget record, as a
                // lifecycle step's is (`run` above), not the interrupt's
                // RuntimeLimitError. The timers it did not reach stay due.
                if stopped && !matches!(caught, Err(_)) {
                    let elapsed_ms = slice_ms;
                    log_script_stopped("timers", elapsed_ms, take_script_js_overrun());
                    inspector_glue::log_script(
                        log,
                        &inspector,
                        ScriptRecord {
                            source: "timers".into(),
                            bytes: 0,
                            elapsed_ms,
                            outcome: ScriptOutcome::OverBudget,
                        },
                    );
                    if let Ok(Ok((ran, _))) = caught {
                        timers_ran.set(timers_ran.get() + ran);
                    }
                    break;
                }
                let (ran, frame_yield) = match caught {
                    Ok(Ok(ran)) => ran,
                    Ok(Err(e)) => {
                        inspector_glue::log_script(
                            log,
                            &inspector,
                            ScriptRecord {
                                source: "timers".into(),
                                bytes: 0,
                                elapsed_ms: step_started.elapsed().as_millis() as u64,
                                outcome: ScriptOutcome::Threw(strip(e)),
                            },
                        );
                        break;
                    }
                    Err(_) => {
                        poisoned.set(true);
                        inspector_glue::log_script(
                            log,
                            &inspector,
                            ScriptRecord {
                                source: "timers".into(),
                                bytes: 0,
                                elapsed_ms: step_started.elapsed().as_millis() as u64,
                                outcome: ScriptOutcome::EngineFailed(EngineFailure::Panic),
                            },
                        );
                        return;
                    }
                };
                timers_ran.set(timers_ran.get() + ran);
                remaining = remaining.saturating_sub(ran);
                info!(
                    source = "timers",
                    elapsed_ms = step_started.elapsed().as_millis() as u64,
                    callbacks = timers_ran.get(),
                    "Page lifecycle step done"
                );
                if !frame_yield || remaining == 0 || stopped || script_js_exhausted() {
                    break;
                }
                tokio::task::yield_now().await;
            }
            if nav_cancel::cancelled(watch) {
                return;
            }
            // After `load`, what the timers ask of the network is the live
            // loop's, as for the steps above (`post_load_requests_live`).
            if let Some(found) = pump(Some((horizon_ms, MAX_TIMER_CALLBACKS)), !post_load_live).await {
                for record in found.records {
                    inspector_glue::log_script(log, &inspector, record);
                }
                for message in found.threw {
                    let record = ScriptRecord {
                        source: "network".into(),
                        bytes: 0,
                        elapsed_ms: 0,
                        outcome: ScriptOutcome::Threw(message),
                    };
                    inspector_glue::log_script(log, &inspector, record);
                }
                if found.poisoned {
                    let record = ScriptRecord {
                        source: "network".into(),
                        bytes: 0,
                        elapsed_ms: 0,
                        outcome: ScriptOutcome::EngineFailed(EngineFailure::Panic),
                    };
                    inspector_glue::log_script(log, &inspector, record);
                    return;
                }
            }
            inspector_glue::drain_reports(bindings, &inspector, log, "timers", timers_ms);
        }
        if yielded {
            return;
        }
        // Scripts the load handler or a timer inserted. Enqueue them, and
        // run one whose body has already arrived. Do not wait: they must
        // not delay the load event, which has already fired.
        if self
            .settle_inserted_scripts(
                id,
                bindings,
                log,
                &loader,
                &referrer,
                &inspector,
                watch,
                tokio::time::Instant::now(),
                !script_js_exhausted(),
                false,
                &mut |timers| pump(timers, !post_load_live),
            )
            .await
        {
            return;
        }
    }

    /// The script phase of [`Engine::load_html_as`]: the document's inline
    /// classic scripts in document order, then `DOMContentLoaded` and
    /// `load`, as [`Engine::run_page_scripts`] runs them for a URL load:
    /// the same `inline#n` names, script budget and script log. An inline
    /// HTML load has no network, so an external or module script is logged
    /// as skipped, and the page's timers are left to the live loop. Does
    /// nothing when JavaScript is off.
    pub(crate) fn run_html_load_scripts(&mut self, id: EngineViewId, watch: &NavWatch) -> bool {
        let (bindings, mut log, document, inspector) = match self.views.get_mut(&id) {
            Some(view) => match (view.bindings.take(), view.document.clone()) {
                (Some(bindings), Some(document)) => (
                    bindings,
                    std::mem::take(&mut view.script_log),
                    document,
                    view.inspector.clone(),
                ),
                (bindings, _) => {
                    view.bindings = bindings;
                    return false;
                }
            },
            None => return false,
        };
        let loop_limit = self.config.script_loop_iteration_limit;
        bindings.set_loop_iteration_limit(loop_limit);
        bindings.set_max_job_iterations(microtask_job_cap(&self.config));
        bindings.set_armed_max_job_iterations(armed_microtask_job_cap(&self.config));
        let budget = std::time::Duration::from_millis(self.config.script_budget_ms);
        let _js = install_load_script_js(&self.config, budget, id, true);
        charge_load_script_js_in_work(&self.config);

        // Counted as `fetch_page_scripts` counts them, so `inline#n` names
        // the same element on either path.
        let mut scripts: Vec<(String, usize, Result<String, ScriptOutcome>)> = Vec::new();
        let mut parser_sheets = rustkit_dom::ParserSheets::default();
        let mut index = 0usize;
        document.traverse(|node| {
            record_parser_sheet(&mut parser_sheets, node, scripts.len());
            if node.tag_name().map(|t| t.eq_ignore_ascii_case("script")) != Some(true) {
                return;
            }
            let Some(timing) = script_timing(node) else { return };
            index += 1;
            let external = node.get_attribute("src").is_some();
            let label = if external { format!("external#{index}") } else { format!("inline#{index}") };
            let body = match timing {
                Err(outcome) => Err(outcome),
                Ok(_) if external || is_module_script(node) => {
                    Err(ScriptOutcome::Skipped(HTML_LOAD_RUNS_INLINE_CLASSIC_ONLY))
                }
                Ok(_) => Ok(node.text_content()),
            };
            scripts.push((label, node.id.raw(), body));
        });

        let poisoned = Cell::new(false);
        let strip = |e: rustkit_bindings::BindingError| {
            let message = e.to_string();
            message
                .strip_prefix("JS error: Execution error: ")
                .map(str::to_string)
                .unwrap_or(message)
        };
        let run = |source: String, bytes: usize, f: &dyn Fn() -> Result<(), String>| {
            let started = std::time::Instant::now();
            let (caught, stopped) = with_script_js(&bindings, || {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    #[cfg(test)]
                    timer_turn_tests_hook::before_load_script();
                    f()
                }))
            });
            let elapsed_ms = started.elapsed().as_millis() as u64;
            let outcome = if stopped {
                log_script_stopped(&source, elapsed_ms, take_script_js_overrun());
                ScriptOutcome::OverBudget
            } else {
                match caught {
                    Ok(Ok(())) => ScriptOutcome::Ran,
                    Ok(Err(message)) => ScriptOutcome::Threw(message),
                    Err(_) => {
                        poisoned.set(true);
                        ScriptOutcome::EngineFailed(EngineFailure::Panic)
                    }
                }
            };
            ScriptRecord { source, bytes, elapsed_ms, outcome }
        };

        let _ = bindings.set_ready_state("loading");
        let mut carried: Vec<String> = Vec::new();
        let mut cancelled = false;
        let parser_sheets = Rc::new(parser_sheets);
        for (index, (label, node_id, body)) in scripts.into_iter().enumerate() {
            #[cfg(test)]
            load_phase(&format!("html-script:{index}"));
            if nav_cancel::cancelled(Some(watch)) {
                debug!(source = %label, "Navigation cancelled: the rest of its scripts do not run");
                cancelled = true;
                break;
            }
            let text = match body {
                Ok(text) => text,
                Err(outcome) => {
                    let record = ScriptRecord { source: label, bytes: 0, elapsed_ms: 0, outcome };
                    inspector_glue::log_script(&mut log, &inspector, record);
                    continue;
                }
            };
            if poisoned.get() || script_js_exhausted() || text.len() > MAX_PAGE_SCRIPT_BYTES {
                let outcome = if poisoned.get() {
                    ScriptOutcome::Skipped("JS engine panicked earlier on this page")
                } else if text.len() > MAX_PAGE_SCRIPT_BYTES {
                    ScriptOutcome::Skipped("too large to run inside the script budget")
                } else {
                    ScriptOutcome::OverBudget
                };
                log.push(ScriptRecord { source: label, bytes: text.len(), elapsed_ms: 0, outcome });
                continue;
            }
            info!(source = %label, bytes = text.len(), "Running inline script of an HTML load");
            let record = run(label.clone(), text.len(), &|| {
                let _ = bindings.set_current_script(Some(node_id));
                // An inline script of markup the host loaded: the page's own.
                bindings.register_script(&label, bindings.document_url().as_ref().map_or("", |url| url.as_str()), false);
                let result = bindings.with_parser_sheets(&document, &parser_sheets, index, || {
                    bindings.evaluate_named(&text, &label).map(|_| ()).map_err(strip)
                });
                let _ = bindings.set_current_script(None);
                result
            });
            inspector_glue::log_script(&mut log, &inspector, record);
            inspector_glue::drain_script_reports(&bindings, &inspector, &mut carried, &label);
        }

        let steps: [(&str, &dyn Fn() -> Result<(), String>); 2] = [
            ("event:DOMContentLoaded", &|| {
                if bindings.consume_stop() {
                    return Ok(());
                }
                bindings.set_ready_state("interactive").map_err(strip)?;
                bindings
                    .fire_lifecycle_event(rustkit_bindings::LifecycleTarget::Document, "DOMContentLoaded")
                    .map_err(strip)?;
                bindings
                    .fire_lifecycle_event(rustkit_bindings::LifecycleTarget::Window, "DOMContentLoaded")
                    .map_err(strip)
            }),
            ("event:load", &|| {
                if bindings.consume_stop() {
                    return Ok(());
                }
                bindings.set_ready_state("complete").map_err(strip)?;
                bindings
                    .fire_lifecycle_event(rustkit_bindings::LifecycleTarget::Window, "load")
                    .map_err(strip)
            }),
        ];
        for (source, step) in steps {
            if poisoned.get() || cancelled {
                break;
            }
            if nav_cancel::cancelled(Some(watch)) {
                cancelled = true;
                break;
            }
            // What the scripts wrote is laid out before the step, so its
            // listeners read fresh geometry.
            self.refresh_layout_for_script(id, &bindings);
            let record = run(source.to_string(), 0, step);
            if record.outcome != ScriptOutcome::Ran {
                inspector_glue::log_script(&mut log, &inspector, record);
            }
            for message in carried.drain(..) {
                log.push(ScriptRecord {
                    source: source.to_string(),
                    bytes: 0,
                    elapsed_ms: 0,
                    outcome: ScriptOutcome::Threw(message),
                });
            }
            inspector_glue::drain_reports(&bindings, &inspector, &mut log, source, 0);
        }

        if let Some(view) = self.views.get_mut(&id) {
            log.append(&mut view.script_log);
            view.script_log = log;
            view.bindings = Some(bindings);
            // A panic in a script of the load: no later turn runs script in that context.
            view.doc.script_retired |= poisoned.get();
        }
        cancelled
    }
}
