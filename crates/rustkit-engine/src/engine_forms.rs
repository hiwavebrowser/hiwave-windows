use super::*;

impl Engine {
    /// Use `clipboard` for every view's copy/cut/paste and
    /// `navigator.clipboard`. The default is an in-memory clipboard
    /// ([`MemoryClipboard`]); the macOS `NSPasteboard` one (CH2.E3) is
    /// installed here by the app.
    pub fn set_clipboard(&mut self, clipboard: SharedClipboard) {
        for view in self.views.values() {
            if let Some(bindings) = view.live_bindings() {
                bindings.set_clipboard(clipboard.clone());
            }
        }
        self.clipboard = clipboard;
    }

    /// The clipboard this engine's views edit with.
    pub fn clipboard(&self) -> SharedClipboard {
        self.clipboard.clone()
    }

    /// CH3.A7: mark view `id` as one the app owns (the chrome, the shelf,
    /// the Inspector, the settings page). Documents the app loads into it
    /// from then on get the app bridge; a web view (the default) never does.
    pub fn set_app_owned(&mut self, id: EngineViewId, owned: bool) {
        if let Some(view) = self.views.get_mut(&id) {
            view.app_owned = owned;
        }
    }

    /// Whether the app owns view `id` (see [`Self::set_app_owned`]).
    pub fn is_app_owned(&self, id: EngineViewId) -> bool {
        self.views.get(&id).is_some_and(|view| view.app_owned)
    }

    /// Let script in view `id` read the clipboard
    /// (`navigator.clipboard.readText`, `execCommand('paste')`), for this
    /// and later documents. Off by default: a web page must not read what
    /// the user copied in another tab. HiWave's own chrome views opt in.
    /// The user's own paste works either way.
    pub fn set_script_clipboard_read_allowed(&mut self, id: EngineViewId, allowed: bool) {
        if allowed {
            self.clipboard_readers.insert(id);
        } else {
            self.clipboard_readers.remove(&id);
        }
        if let Some(bindings) = self.views.get(&id).and_then(|v| v.live_bindings()) {
            bindings.set_clipboard_read_allowed(allowed);
        }
    }

    /// A new page's bindings edit with this engine's clipboard and the
    /// view's edit states (the ones layout paints).
    pub(crate) fn attach_editing(&self, id: EngineViewId, bindings: &DomBindings) {
        bindings.set_clipboard(self.clipboard.clone());
        bindings.set_clipboard_read_allowed(self.clipboard_readers.contains(&id));
        if let Some(view) = self.views.get(&id) {
            bindings.share_edit_states(view.lay.edit_states.clone());
        }
    }

    /// Build the submission for the form containing the focused control.
    ///
    /// Returns `None` when nothing is focused, the focused control has no
    /// enclosing `<form>`, or the form has no submittable fields. Values come
    /// from live edit state where it exists, so a submit carries what the
    /// user actually typed rather than the authored attribute.
    ///
    /// GET and POST forms (`method=dialog` returns `None`). The submission carries the method, the
    /// encoded body and its Content-Type; a navigation made from it (`arm_submission`) sends them.
    pub fn form_submission_for_focus(
        &self,
        id: EngineViewId,
    ) -> Option<rustkit_dom::forms::FormSubmission> {
        let view = self.views.get(&id)?;
        let focused = view.lay.focused_node.get()?;
        let document = view.document.as_ref()?;

        // Walk up to the enclosing <form>.
        let form = {
            let mut cur = document.get_node(focused)?;
            loop {
                match &cur.node_type {
                    NodeType::Element { tag_name, .. } if tag_name.eq_ignore_ascii_case("form") => {
                        break cur
                    }
                    _ => cur = cur.parent()?,
                }
            }
        };
        self.form_submission(id, &form, None)
    }

    /// Enter in the focused field: the URL to load when that submits its
    /// form.
    ///
    /// The page hears `keydown` first. Unless a listener cancels it, the
    /// form is submitted the way the page would see a person do it
    /// (implicit submission, HTML §4.10.21.2): a click on the form's
    /// default button, validation, then `submit`. `None` when there is no
    /// form, a listener cancelled, or the form is not a GET to this view.
    /// A page without script submits as before.
    pub fn submit_focused_form(&mut self, id: EngineViewId) -> Option<String> {
        let _hold = wgate::hold("submit");
        // Enter in an open `<select>` drop-down picks an option
        // (`handle_text_key`); it submits nothing.
        if self.select_popup_open(id) {
            return None;
        }
        let focused = self.views.get(&id)?.lay.focused_node.get()?.raw();
        if !self.fire_key(id, Some(focused), "keydown", 0x0D, "", false, false, false) {
            return None;
        }
        // Enter is a character key: its `keypress` follows, and cancelling
        // that stops the submission too.
        if !self.fire_key(id, Some(focused), "keypress", 0x0D, "", false, false, false) {
            return None;
        }
        let Some(bindings) = self.views.get(&id)?.live_bindings() else {
            return self
                .form_submission_for_focus(id)
                .and_then(|sub| self.submission_here(id, sub));
        };
        // A submit made before this key has nobody to navigate for it.
        bindings.take_submit_requests();
        if let Err(e) = bindings.implicit_submit(focused) {
            debug!(?id, error = %e, "implicit submission threw");
        }
        let request = bindings.take_submit_requests().pop();
        if let Err(e) = self.flush_script_dom_writes(id, Some(RelayoutCause::Input)) {
            debug!(?id, error = %e, "relayout after implicit submission failed");
        }
        let (form, submitter) = request?;
        let form = self
            .views
            .get(&id)?
            .document
            .as_ref()?
            .get_node(rustkit_dom::NodeId::new(form))?;
        self.form_submission(id, &form, submitter)
            .and_then(|sub| self.submission_here(id, sub))
    }

    /// Fire `keydown` or `keyup` for a key at `node` (`None`: the page's
    /// active element) and lay out what its listeners wrote. `key_code` is
    /// the Win32 virtual key `handle_text_key` takes; `text` is the typed
    /// character, empty for a named key. Returns false when a listener
    /// cancelled it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn fire_key(
        &mut self,
        id: EngineViewId,
        node: Option<usize>,
        event_type: &str,
        key_code: u32,
        text: &str,
        ctrl: bool,
        shift: bool,
        alt: bool,
    ) -> bool {
        self.fire_key_mods(id, node, event_type, key_code, text, (ctrl, shift, alt, false))
    }

    /// [`Self::fire_key`] with the Meta key as well: `mods` is
    /// (ctrl, shift, alt, meta). A macOS Cmd chord is `metaKey` (CH2.E3).
    pub(crate) fn fire_key_mods(
        &mut self,
        id: EngineViewId,
        node: Option<usize>,
        event_type: &str,
        key_code: u32,
        text: &str,
        mods: (bool, bool, bool, bool),
    ) -> bool {
        let (ctrl, shift, alt, meta) = mods;
        let key = match key_code {
            0x08 => "Backspace",
            0x09 => "Tab",
            0x0D => "Enter",
            0x1B => "Escape",
            0x21 => "PageUp",
            0x22 => "PageDown",
            0x23 => "End",
            0x24 => "Home",
            0x25 => "ArrowLeft",
            0x26 => "ArrowUp",
            0x27 => "ArrowRight",
            0x28 => "ArrowDown",
            0x2E => "Delete",
            _ => text,
        };
        let Some(view) = self.views.get(&id) else {
            return true;
        };
        let Some(bindings) = view.live_bindings() else {
            return true;
        };
        // As `fire_mouse`: a document being left hears no key.
        if view.control.stops_all() {
            debug!(?id, event_type, "Key event not dispatched: the document is being left");
            return true;
        }
        let data = rustkit_bindings::KeyboardEventBindingData {
            key: key.to_string(),
            // A named key's code is its name; a character's physical key
            // is not known here.
            code: if key.chars().count() > 1 { key.to_string() } else { String::new() },
            ctrl_key: ctrl,
            alt_key: alt,
            shift_key: shift,
            meta_key: meta,
            ..Default::default()
        };
        let _turn = rustkit_js::DiagTurn::enter("live");
        let armed = arm_live_turn(&self.config, bindings);
        let not_cancelled = bindings.fire_key_event(node, event_type, &data).unwrap_or_else(|e| {
            debug!(?id, event_type, error = %e, "key listener threw");
            true
        });
        let stopped = end_live_turn(&self.config, armed, bindings, &format!("event:{event_type}"));
        if let (Some(stopped), Some(view)) = (stopped, self.views.get_mut(&id)) {
            view.script_log.push(stopped);
        }
        if let Err(e) = self.flush_script_dom_writes(id, Some(RelayoutCause::Input)) {
            debug!(?id, error = %e, "relayout after key event failed");
        }
        not_cancelled
    }

    /// The URL a form submission navigates to. A POST also waits, armed on the view, for the load of
    /// that URL: the embedder navigates by URL, and that load sends the body, its Content-Type, the
    /// submitting page's Origin and its Referer (POST-NAVIGATION). A GET clears anything armed, so
    /// the next load is never a stale POST.
    pub(crate) fn arm_submission(&self, id: EngineViewId, sub: rustkit_dom::forms::FormSubmission) -> String {
        let policy = self.subresource_referrer(id).policy;
        let Some(view) = self.views.get(&id) else {
            return sub.url;
        };
        let armed = match (sub.is_post(), Url::parse(&sub.url), sub.body, sub.content_type, view.url.clone()) {
            (true, Ok(url), Some(body), Some(content_type), Some(from)) => Some(ArmedPost {
                url,
                body,
                content_type,
                from,
                policy,
                armed_at: std::time::Instant::now(),
                after_nav: view.navs_begun,
            }),
            _ => None,
        };
        *view.armed_post.borrow_mut() = armed;
        sub.url
    }

    /// A `<select>`'s `size`, parsed as HTML's non-negative integer (`"3px"` is 3);
    /// `None` when it is missing or not a number. 0 means the default.
    pub(crate) fn select_size(node: &Rc<Node>) -> Option<u32> {
        let raw = node.get_attribute("size")?;
        let digits: String = raw
            .trim_start_matches(['\t', '\n', '\x0c', '\r', ' '])
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        digits.parse::<u64>().ok().map(|n| n.min(u32::MAX as u64) as u32).filter(|&n| n > 0)
    }

    /// An option's text: its descendant text, leaving out what is inside a `script`
    /// (HTML's or SVG's), as `HTMLOptionElement.text` reads it (Chrome 148).
    pub(crate) fn option_text(option: &Rc<Node>) -> String {
        fn walk(node: &Rc<Node>, out: &mut String) {
            for child in node.children() {
                match &child.node_type {
                    NodeType::Text(data) => out.push_str(data),
                    NodeType::Element { tag_name, .. } if tag_name.eq_ignore_ascii_case("script") => {}
                    NodeType::Element { .. } => walk(&child, out),
                    _ => {}
                }
            }
        }
        let mut out = String::new();
        walk(option, &mut out);
        out
    }

    /// A colour input's value as submitted: the colour as lowercase `#rrggbb`, black when it is not one.
    pub(crate) fn sanitized_colour(value: &str) -> String {
        match rustkit_css::parse_color(value) {
            Some(c) if c.a >= 1.0 => format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b),
            _ => "#000000".to_string(),
        }
    }

    /// A range input's value as submitted (HTML value sanitization): a number clamped to [min, max] and rounded to
    /// the step grid from `min` (ties up; the grid's last point below `max`); the midpoint, rounded the same way,
    /// when it is not a number. `step=any` does not round.
    pub(crate) fn sanitized_range(value: &str, attr: &dyn Fn(&str) -> Option<String>) -> String {
        let num = |k: &str| attr(k).and_then(|v| v.trim().parse::<f64>().ok()).filter(|n| n.is_finite());
        let min = num("min").unwrap_or(0.0);
        let max = num("max").unwrap_or(100.0).max(min);
        let any = attr("step").is_some_and(|s| s.trim().eq_ignore_ascii_case("any"));
        let step = num("step").filter(|s| *s > 0.0).unwrap_or(1.0);
        let wanted = value.trim().parse::<f64>().ok().filter(|n| n.is_finite()).unwrap_or(min + (max - min) / 2.0);
        let mut v = wanted.clamp(min, max);
        if !any {
            let k = (v - min) / step;
            // A value already on the grid goes out as it came; otherwise the grid point, rounded to the decimals
            // of the step and the minimum so that 0.1 steps do not send 0.7000000000000001.
            if (k - k.round()).abs() > 1e-9 {
                let mut snapped = min + (k + 0.5).floor() * step;
                if snapped > max {
                    snapped -= step;
                }
                let decimals = |n: f64| {
                    let t = format!("{n}");
                    t.split_once('.').map_or(0, |(_, f)| f.len()).min(12) as i32
                };
                let scale = 10f64.powi(decimals(step).max(decimals(min)));
                v = (snapped * scale).round() / scale;
            }
        }
        format!("{v}")
    }

    /// The directionality a `dirname` entry reports: the nearest `dir` of ltr or rtl up the tree, or, for `dir=auto`
    /// on the control itself, that of the first strong character of its value; ltr otherwise.
    pub(crate) fn text_direction(node: &Rc<Node>, value: &str) -> &'static str {
        let mut cur = Some(node.clone());
        while let Some(n) = cur {
            if let Some(dir) = n.get_attribute("dir") {
                match dir.trim().to_ascii_lowercase().as_str() {
                    "ltr" => return "ltr",
                    "rtl" => return "rtl",
                    "auto" => {
                        // On the control: its value; on an ancestor: that element's text.
                        let own;
                        let text = if Rc::ptr_eq(&n, node) {
                            value
                        } else {
                            own = n.text_content();
                            own.as_str()
                        };
                        for c in text.chars() {
                            if matches!(c, '\u{0590}'..='\u{08FF}' | '\u{FB1D}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFF}') {
                                return "rtl";
                            }
                            if c.is_alphabetic() {
                                return "ltr";
                            }
                        }
                        return "ltr";
                    }
                    _ => {}
                }
            }
            cur = n.parent();
        }
        "ltr"
    }

    /// Build the submission of `form`. `submitter` is the button that
    /// submitted it (by raw NodeId): its own name and value go with the
    /// form's data, in tree order. The same limits as
    /// [`Self::form_submission_for_focus`].
    pub(crate) fn form_submission(
        &self,
        id: EngineViewId,
        form: &Rc<Node>,
        submitter: Option<usize>,
    ) -> Option<rustkit_dom::forms::FormSubmission> {
        use rustkit_dom::forms::{FormDataEntry, FormDataValue, FormState};

        let view = self.views.get(&id)?;
        // What script set in this turn (a select's option, a field's value) before it
        // submitted: the writes reach the control states only at the turn's flush,
        // and the submission is built before it (NAV-FORMS).
        if let Some(bindings) = view.live_bindings() {
            Self::apply_script_control_writes(
                &mut view.lay.edit_states.borrow_mut(),
                &mut view.lay.checked_states.borrow_mut(),
                bindings,
            );
        }
        let doc_url = view.url.clone()?;
        let base = view.base_url().unwrap_or_else(|| doc_url.clone());
        let document = view.document.clone()?;
        let NodeType::Element {
            attributes: form_attrs,
            ..
        } = &form.node_type
        else {
            return None;
        };
        // The submitter's `formaction` and `formmethod` win over the form's (HTML
        // §4.10.21.3 steps 11 and 8).
        let submitter_node = submitter.and_then(|raw| document.get_node(rustkit_dom::NodeId::new(raw)));
        let from_submitter = |name: &str| submitter_node.as_ref().and_then(|b| b.get_attribute(name).map(|v| v.to_string()));

        // The action: an empty one is the document's URL, anything else is parsed
        // against the document base URL (`<base href>`); both are Chrome 148's
        // (NAV-FORMS). It used to be the document's URL for both.
        let action = from_submitter("formaction").or_else(|| form_attrs.get("action").cloned()).unwrap_or_default();
        let action = if action.trim().is_empty() {
            doc_url.to_string()
        } else {
            base.join(action.trim()).map(|u| u.to_string()).unwrap_or(action)
        };
        let state = FormState::new();
        state.set_action(action);
        if let Some(m) = from_submitter("formmethod").or_else(|| form_attrs.get("method").cloned()) {
            state.set_method(rustkit_dom::forms::FormMethod::from_str(&m));
        }
        // The submitter's `formtarget` wins over the form's `target`: another target is
        // a new tab ([`Self::submission_here`], WINDOW-OPEN).
        if let Some(t) = from_submitter("formtarget").or_else(|| form_attrs.get("target").cloned()) {
            state.set_target(t);
        }
        // `rel` decides whether that tab gets an opener (Chrome 148).
        if let Some(rel) = form_attrs.get("rel") {
            state.set_rel(rel.clone());
        }

        // GET and POST navigate; `method=dialog` closes a dialog and loads nothing.
        if !matches!(
            state.method(),
            rustkit_dom::forms::FormMethod::Get | rustkit_dom::forms::FormMethod::Post
        ) {
            debug!(?id, "Form submit skipped: not a GET or POST form");
            return None;
        }
        // The submitter's own `formenctype` overrides the form's enctype (POST-NAVIGATION).
        if let Some(enctype) = from_submitter("formenctype").or_else(|| form_attrs.get("enctype").cloned()) {
            state.set_enctype(rustkit_dom::forms::FormEnctype::from_str(&enctype.trim().to_ascii_lowercase()));
        }

        // The form's controls in tree order (HTML "constructing the entry list"): its
        // form-associated elements, those a `form="id"` names it from anywhere in the
        // document included, and those naming another form left out (NAV-FORMS).
        let form_raw = form.id.raw();
        let owner_of = |node: &Rc<Node>| -> Option<usize> {
            if let Some(named) = node.get_attribute("form") {
                return document
                    .get_element_by_id(named)
                    .filter(|f| f.tag_name().is_some_and(|t| t.eq_ignore_ascii_case("form")))
                    .map(|f| f.id.raw());
            }
            let mut cur = node.parent()?;
            loop {
                if cur.tag_name().is_some_and(|t| t.eq_ignore_ascii_case("form")) {
                    return Some(cur.id.raw());
                }
                cur = cur.parent()?;
            }
        };
        let mut entries = Vec::new();
        let mut stack = vec![document.root().clone()];
        while let Some(node) = stack.pop() {
            for child in node.children().into_iter().rev() {
                stack.push(child);
            }
            let NodeType::Element { tag_name, attributes, .. } = &node.node_type else {
                continue;
            };
            let tag = tag_name.to_ascii_lowercase();
            if !matches!(tag.as_str(), "button" | "input" | "textarea" | "select") {
                continue;
            }
            if owner_of(&node) != Some(form_raw) {
                continue;
            }
            let is_submitter = submitter == Some(node.id.raw());
            // An image button is successful only as the submitter, and sends where it
            // was clicked, from its padding edge: `name.x` and `name.y`, or `x` and `y`
            // with no name; (0, 0) for a click that was not a person's at a point
            // (a key, `click()`, `requestSubmit()`). Chrome 148.
            if tag == "input" && attributes.get("type").is_some_and(|t| t.trim().eq_ignore_ascii_case("image")) {
                if is_submitter && !Self::in_disabled_control(node.clone()) {
                    let (x, y) = view
                        .image_click
                        .get()
                        .filter(|(n, _, _)| *n == node.id.raw())
                        .map_or((0, 0), |(_, x, y)| (x, y));
                    let name = attributes.get("name").cloned().unwrap_or_default();
                    for (axis, at) in [("x", x), ("y", y)] {
                        let key = if name.is_empty() { axis.to_string() } else { format!("{name}.{axis}") };
                        entries.push(FormDataEntry { name: key, value: FormDataValue::String(at.to_string()) });
                    }
                }
                continue;
            }
            // A control without a name is not successful (HTML §4.10), and disabled
            // controls (their own `disabled`, or a disabled fieldset's) never submit.
            let name = attributes.get("name").cloned().unwrap_or_default();
            if name.is_empty() || Self::in_disabled_control(node.clone()) {
                continue;
            }
            let string = |value: String| FormDataEntry { name: name.clone(), value: FormDataValue::String(value) };
            match tag.as_str() {
                // A button is successful only as the submitter.
                "button" => {
                    let kind = attributes.get("type").map(|t| t.to_ascii_lowercase());
                    if is_submitter && !matches!(kind.as_deref(), Some("button" | "reset")) {
                        entries.push(string(attributes.get("value").cloned().unwrap_or_default()));
                    }
                }
                // Each selected option. A drop-down (no `multiple`, display size 1) with
                // none selected submits the one it shows, the first enabled; a list box
                // (`size` above 1) with none selected submits nothing. An option's value
                // is its `value`, else its text (Chrome 148).
                "select" => {
                    let options = select_popup::options_of(&node);
                    let live = view.lay.checked_states.borrow();
                    let selected = |o: &select_popup::SelectOption| live.get(&o.node).copied().unwrap_or(o.default_selected);
                    let multiple = node.get_attribute("multiple").is_some();
                    let drop_down = !multiple && Self::select_size(&node).is_none_or(|n| n <= 1);
                    let picked: Vec<usize> = if multiple {
                        (0..options.len()).filter(|&i| selected(&options[i])).collect()
                    } else if drop_down || options.iter().any(selected) {
                        select_popup::displayed_index(&options, selected).into_iter().collect()
                    } else {
                        Vec::new()
                    };
                    for i in picked {
                        let option = &options[i];
                        if option.disabled {
                            continue;
                        }
                        let Some(option_node) = document.get_node(rustkit_dom::NodeId::new(option.node)) else {
                            continue;
                        };
                        let value = match option_node.get_attribute("value") {
                            Some(v) => v.to_string(),
                            None => Self::option_text(&option_node)
                                .split(|c: char| matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' '))
                                .filter(|w| !w.is_empty())
                                .collect::<Vec<_>>()
                                .join(" "),
                        };
                        entries.push(string(value));
                    }
                }
                _ => {
                    let kind = attributes.get("type").map(|t| t.to_lowercase()).unwrap_or_else(|| "text".into());
                    // A file input with nothing chosen sends one empty file (Chrome 148: `name=` in a GET).
                    if kind == "file" {
                        entries.push(FormDataEntry {
                            name: name.clone(),
                            value: FormDataValue::File { name: String::new(), content: Vec::new() },
                        });
                        continue;
                    }
                    let skip = matches!(kind.as_str(), "button" | "reset" | "image")
                        || (kind == "submit" && !is_submitter)
                        || (matches!(kind.as_str(), "checkbox" | "radio")
                            && !self.checked_in(id, node.id.raw(), attributes));
                    if skip {
                        continue;
                    }
                    // A button's value is its attribute; edit state (seeded on focus) is
                    // a text control's.
                    let value = (kind != "submit")
                        .then(|| self.edit_value_in(id, node.id.raw()))
                        .flatten()
                        .map(|(v, _)| v)
                        .unwrap_or_else(|| {
                            if tag == "textarea" {
                                node.text_content()
                            } else if kind == "submit" && !attributes.contains_key("value") {
                                // A submit button with no value sends its label (Chrome 148).
                                "Submit".into()
                            } else if matches!(kind.as_str(), "checkbox" | "radio") {
                                attributes.get("value").cloned().unwrap_or_else(|| "on".into())
                            } else {
                                attributes.get("value").cloned().unwrap_or_default()
                            }
                        });
                    // A hidden `_charset_` carries the encoding; a colour is sanitised to lowercase #rrggbb (any CSS colour
                    // Chrome parses, else black); a range is clamped and stepped (Chrome 148).
                    let value = if kind == "hidden" && name.eq_ignore_ascii_case("_charset_") {
                        "UTF-8".to_string()
                    } else if kind == "color" {
                        Self::sanitized_colour(&value)
                    } else if kind == "range" {
                        Self::sanitized_range(&value, &|k| attributes.get(k).cloned())
                    } else {
                        value
                    };
                    // `dirname` adds the control's directionality after its value, for the text-like types.
                    let dirname_applies = tag == "textarea"
                        || !matches!(
                            kind.as_str(),
                            "button" | "reset" | "file" | "image" | "submit" | "checkbox" | "radio" | "number" | "date"
                                | "month" | "week" | "time" | "datetime-local" | "color" | "range"
                        );
                    let dir = dirname_applies.then(|| attributes.get("dirname").cloned()).flatten().map(|d| {
                        let dir = Self::text_direction(&node, &value);
                        (d, dir)
                    });
                    entries.push(string(value));
                    if let Some((dirname, dir)) = dir {
                        entries.push(FormDataEntry { name: dirname, value: FormDataValue::String(dir.into()) });
                    }
                }
            }
        }

        // A form with no successful controls still submits (HTML form
        // submission algorithm): a GET goes to `action?`.
        Some(state.create_submission(doc_url.as_str(), &entries))
    }

}

impl layout_ctx::LayoutCtx {
    /// The selected characters `[start, end)` of a text control in the view
    /// being laid out, when its selection is not collapsed. The edit state
    /// counts bytes; the painter counts characters.
    pub(crate) fn edit_selection(&self, node_raw: usize) -> Option<(usize, usize)> {
        self.with_building_lay(|lay| {
            let states = lay.edit_states.borrow();
            let state = states.get(&node_raw)?;
            let sel = state.selection().normalize();
            let value = state.value();
            (!sel.is_collapsed()).then(|| {
                (selection::char_of_byte(&value, sel.start), selection::char_of_byte(&value, sel.end))
            })
        })
        .flatten()
    }

    /// Current value of a control's live edit state, if it has one.
    ///
    /// Layout reads through this so an edited field renders its typed text
    /// while the DOM attribute stays untouched.
    /// The caret of a control's live edit state as the painter takes it: a
    /// CHARACTER index into the value, as `edit_selection` gives the
    /// selection (the edit state counts UTF-8 bytes; after `é` the painter
    /// put the caret a character too far right). CARET-ONE-RUN.
    pub(crate) fn edit_caret(&self, node_raw: usize) -> Option<usize> {
        self.edit_value(node_raw)
            .map(|(value, caret)| selection::char_of_byte(&value, caret))
    }

    pub fn edit_value(&self, node_raw: usize) -> Option<(String, usize)> {
        // Resolves against the view currently being laid out; outside a
        // build there is no unambiguous answer, so it declines rather than
        // guessing across views.
        self.with_building_lay(|lay| {
            lay.edit_states
                .borrow()
                .get(&node_raw)
                .map(|s| (s.value(), s.caret_position()))
        })
        .flatten()
    }

    /// Resolve a possibly-relative resource URL against the document being
    /// laid out.
    ///
    /// The load path already resolves and caches under the ABSOLUTE url
    /// (`discover_images`), while layout and paint used the raw attribute —
    /// so `src="portal/img/logo.png"` was cached under
    /// `https://.../portal/img/logo.png` and then looked up under
    /// `portal/img/logo.png`, matching nothing. Paint additionally re-parsed
    /// it and logged `Invalid URL for image` once per image PER FRAME (1120
    /// warnings in one live session). One resolution point, at build, fixes
    /// the cache key, the natural size, and the paint lookup together.
    pub(crate) fn resolve_resource_url(&self, raw: &str) -> Option<Url> {
        self.building.borrow().as_ref()?;
        match self.building_base_url() {
            Some(base) => base.join(raw).ok(),
            None => Url::parse(raw).ok(),
        }
    }
}

impl Engine {

    /// A view's viewport in CSS px, as `relayout` sizes it: the headless
    /// bounds if it has them, otherwise its host surface.
    pub(crate) fn view_viewport(&self, id: EngineViewId) -> Option<(f32, f32)> {
        let view = self.views.get(&id)?;
        let bounds = match view.headless_bounds {
            Some(b) => b,
            None => self
                .presenter
                .as_ref()?
                .host_bounds(view.viewhost_id)
                .ok()?,
        };
        Some((bounds.width as f32, bounds.height as f32))
    }

    /// Same, against a named view. Used where the build scope has already
    /// been cleared (display-list assembly runs after the layout build).
    pub(crate) fn resolve_resource_url_in(&self, id: EngineViewId, raw: &str) -> Option<Url> {
        match self.views.get(&id).and_then(|v| v.base_url()).as_ref() {
            Some(base) => base.join(raw).ok(),
            None => Url::parse(raw).ok(),
        }
    }

    /// Whether a checkbox or radio button in a SPECIFIC view is checked:
    /// what a click or script last set, else its `checked` attribute.
    pub(crate) fn checked_in(&self, id: EngineViewId, node_raw: usize, attributes: &rustkit_dom::AttrMap) -> bool {
        self.views
            .get(&id)
            .and_then(|v| v.lay.checked_states.borrow().get(&node_raw).copied())
            .unwrap_or_else(|| attributes.contains_key("checked"))
    }

}

impl layout_ctx::LayoutCtx {
    /// An element's attributes as the build of the current view reads
    /// them: an `<input>`'s with `checked` present exactly when the control
    /// is checked, and the hovered (pressed) element's and its ancestors'
    /// with [`HOVER_MARK`] ([`ACTIVE_MARK`]). Selector matching (`:checked`,
    /// `:hover` and `:active`, also on an ancestor or a sibling) and the
    /// control's box read the attribute map, so this one substitution is
    /// what makes them follow a click and the pointer.
    pub(crate) fn live_attributes<'a>(
        &self,
        node: &Rc<Node>,
        tag_lower: &str,
        attributes: &'a rustkit_dom::AttrMap,
    ) -> std::borrow::Cow<'a, rustkit_dom::AttrMap> {
        let node_raw = node.id.raw();
        let read = self.with_building_lay(|lay| {
            let checked = match tag_lower {
                "input" | "option" => lay
                    .checked_states.borrow()
                    .get(&node_raw)
                    .copied()
                    .filter(|checked| *checked != attributes.contains_key(checkedness_attribute(tag_lower))),
                _ => None,
            };
            let hovered = lay.hover_chain.borrow().contains(&node_raw);
            let active = lay.active_chain.borrow().contains(&node_raw);
            // CH2.E22: the focused element (`:focus`, `:focus-visible`) and
            // the elements above it (`:focus-within`).
            let focus = {
                let chain = lay.focus_chain.borrow();
                match chain.iter().position(|raw| *raw == node_raw) {
                    None => FocusMarks::default(),
                    Some(at) => FocusMarks {
                        focus: at == 0,
                        within: true,
                        visible: at == 0 && lay.focus_visible.get(),
                    },
                }
            };
            // INDETERMINATE-DEFAULT-PSEUDO: `:indeterminate` and `:default` from the tree and the live state.
            let form_state = form_state_marks(
                node,
                tag_lower,
                attributes,
                &|other, own| {
                    let live = lay.checked_states.borrow().get(&other.id.raw()).copied();
                    live.unwrap_or_else(|| own.contains_key("checked"))
                },
                lay.checked_states.borrow().get(&(node_raw | rustkit_bindings::INDETERMINATE_KEY_BIT)) == Some(&true),
            );
            (checked, hovered, active, focus, form_state)
        });
        let Some((checked, hovered, active, focus, form_state)) = read else {
            return std::borrow::Cow::Borrowed(attributes);
        };
        if checked.is_none() && !hovered && !active && !focus.within && form_state == (false, false) {
            return std::borrow::Cow::Borrowed(attributes);
        }
        let mut attributes = attributes.clone();
        match checked {
            Some(true) => {
                attributes.insert(checkedness_attribute(tag_lower).to_string(), String::new());
            }
            Some(false) => {
                attributes.remove(checkedness_attribute(tag_lower));
            }
            None => {}
        }
        if form_state.0 {
            attributes.insert(INDETERMINATE_MARK.to_string(), String::new());
        }
        if form_state.1 {
            attributes.insert(DEFAULT_MARK.to_string(), String::new());
        }
        if hovered {
            attributes.insert(HOVER_MARK.to_string(), String::new());
        }
        if active {
            attributes.insert(ACTIVE_MARK.to_string(), String::new());
        }
        for (on, mark) in [
            (focus.focus, FOCUS_MARK),
            (focus.within, FOCUS_WITHIN_MARK),
            (focus.visible, FOCUS_VISIBLE_MARK),
        ] {
            if on {
                attributes.insert(mark.to_string(), String::new());
            }
        }
        std::borrow::Cow::Owned(attributes)
    }
}

/// The focus pseudo-classes one element matches (CH2.E22).
#[derive(Default, Clone, Copy)]
pub(crate) struct FocusMarks {
    pub(crate) focus: bool,
    pub(crate) within: bool,
    pub(crate) visible: bool,
}
