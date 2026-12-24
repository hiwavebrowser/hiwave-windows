use super::*;

impl layout_ctx::LayoutCtx {
    /// The computed-value step after the cascade, shared by the build and
    /// `note_hidden_subtree_styles`: font sizes absolutize against the
    /// parent, the bare `monospace` default, and `line-height` inherits.
    pub(crate) fn resolve_computed_values(&self, style: &mut ComputedStyle, parent_style: Option<&ComputedStyle>) {
        // CSS computed-value resolution: font-size absolutizes at
        // style time — em/% against the PARENT's computed font-size,
        // rem against the root (16px). Layout falls back to 16px on
        // any non-Px font-size, so leaving Em here made
        // h1 { font-size: 2em } render at 16px.
        let parent_font_px = parent_style
            .map(|p| match p.font_size {
                rustkit_css::Length::Px(px) => px,
                _ => 16.0,
            })
            .unwrap_or(16.0);
        style.font_size = match std::mem::replace(&mut style.font_size, rustkit_css::Length::Zero) {
            rustkit_css::Length::Em(em) => rustkit_css::Length::Px(em * parent_font_px),
            rustkit_css::Length::Percent(pct) => {
                rustkit_css::Length::Px(pct / 100.0 * parent_font_px)
            }
            rustkit_css::Length::Rem(rem) => rustkit_css::Length::Px(rem * rustkit_css::root_font_px()),
            // `font-size: 0` parses to `Zero`, which is not `Px`:
            // layout read it as 16px. A line holding only a 10px
            // inline-block was 18 tall (Chromium 143: 10) and text
            // meant to be hidden was laid out at full size.
            rustkit_css::Length::Zero => rustkit_css::Length::Px(0.0),
            // Viewport units and math functions (`4.1vw`,
            // `calc(2vw + 4px)`, `clamp(2rem, 5vw, 4rem)`) absolutize
            // here too, against this view's viewport: left alone they
            // hit the same 16px layout fallback. facebook's headline
            // is `font-size: 4.1vw`. With no view (ad-hoc builds) the
            // viewport is unknown, so they stay as they were.
            other @ (rustkit_css::Length::Vw(_)
            | rustkit_css::Length::Vh(_)
            | rustkit_css::Length::Vmin(_)
            | rustkit_css::Length::Vmax(_)
            | rustkit_css::Length::Min(_)
            | rustkit_css::Length::Max(_)
            | rustkit_css::Length::Clamp(_)
            | rustkit_css::Length::Calc(_)) => {
                let viewport = self.building_viewport();
                match viewport {
                    Some((vw, vh)) => rustkit_css::Length::Px(
                        other
                            .to_px_with_viewport(
                                parent_font_px,
                                rustkit_css::root_font_px(),
                                parent_font_px,
                                vw,
                                vh,
                            )
                            .max(0.0),
                    ),
                    None => other,
                }
            }
            other => other,
        };
        // TX2: the bare generic `monospace` takes the 13px fixed-font
        // default where a parent with another family had 16px.
        style.apply_fixed_font_default(parent_style);

        // `line-height` is an inherited property, but rustkit only inherited it into text
        // nodes (see the NodeType::Text arm), never from one element to a descendant
        // element. That dropped cross-element inheritance of the computed value: e.g.
        // `html { line-height: 1.5 }` (as every websuite fixture sets via parity-reset.css)
        // never reached headings/paragraphs, so they fell back to the `Normal` 1.2
        // multiplier while Chrome inherits the 1.5 factor. The vertical drift shifted every
        // block below the first heading.
        //
        // The UA defaults in `compute_style_for_element` never set `line_height`, so a value
        // of `Normal` here reliably means "not specified by UA or author": inherit the
        // parent's computed value. `Number` inherits as a factor (re-resolved against this
        // element's own font-size); `Px` inherits as the absolute length — both match CSS
        // 2.1 §10.8 computed-value inheritance.
        if let Some(parent) = parent_style {
            if matches!(style.line_height, rustkit_css::LineHeight::Normal)
                && !matches!(parent.line_height, rustkit_css::LineHeight::Normal)
            {
                style.line_height = parent.line_height;
            }
        }
    }

    /// Compute a basic style for an element based on its tag and attributes.
    pub(crate) fn compute_style_for_element(
        &self,
        tag_name: &str,
        attributes: &rustkit_dom::AttrMap,
        stylesheets: &[Stylesheet],
        css_vars: &HashMap<String, String>,
        ancestors: &[Ancestor],
        siblings_before: &[SiblingKey],
        sib: SiblingContext,
        parent_style: Option<&ComputedStyle>,
    ) -> ComputedStyle {
        #[cfg(test)]
        CASCADES.with(|c| c.set(c.get() + 1));
        work_counters::count(|c| c.elements_restyled += 1);
        let _ancestor_filter = AncestorFilterScope::install(ancestors);
        let _ua_control_border = UaControlBorderScope::enter(tag_name);
        let _border_style_declared = BorderStyleDeclaredScope::enter(tag_name);
        let mut style = ComputedStyle::new();
        style.color = rustkit_css::Color::BLACK;
        // CSS Display 3: the initial value of `display` is `inline`.
        // `ComputedStyle`'s Rust default is `Block`, which made every
        // unknown and custom element a block box (`shreddit-post-flair`
        // filled the post width). The UA arms below set the elements HTML
        // renders as blocks; everything else stays inline.
        style.display = rustkit_css::Display::Inline;

        // CSS inheritance (CSS 2.1 §6.2): inherited properties default to the
        // PARENT's computed value; UA defaults and author rules below
        // override. Until now only TEXT nodes inherited — an element with no
        // matching font-size rule silently reset to 16px, so
        // `body { font-size: 14px }` never reached any descendant div/span
        // (css-selectors: every unruled row +2px tall, sections drifting
        // +29px by the page bottom). font-size seeds the parent's already-
        // absolutized px; a relative author value (em/%) still resolves
        // against the parent right after cascade in the build walk.
        // line-height is NOT seeded here: it has its own inheritance pass.
        //
        // white-space / word-break / overflow-wrap / line-break /
        // text-transform ARE seeded (css-text-3: all five inherit). Until
        // n36 this comment said white-space was "handled separately" — it
        // was not: only TEXT nodes copied it, from their own element, which
        // had never received it. So `.title { white-space: nowrap }` reached
        // the title's bare text but not `<span>` inside it: the span's text
        // wrapped onto a second (clipped) line, and the run after the span
        // painted on line one where the ellipsis belonged
        // (parity-tests/repro/nowrap-span-probe.html: every span variant
        // wrapped unless it restated nowrap itself).
        //
        // text-align IS seeded (it is a genuinely inherited CSS property).
        // The old "double-shift" fear was a PRE-Slice-A artifact: back then
        // both the leaf AND the parent shifted a centered run. IFC Slice A
        // made the line-owning block the SOLE owner of horizontal alignment
        // (apply_text_align_offset reads the block's own text_align; leaves
        // never self-align). So `<div style="text-align:center"><h1>…</h1>`
        // only centers if the h1 itself carries Center — a block child is
        // never shifted by its parent's line alignment, so there is no
        // double-shift. Without this, about's hero (logo/tagline/version) and
        // any centered-container heading left-aligned.
        if let Some(parent) = parent_style {
            style.copy_font_size_from(parent);
            style.font_family = parent.font_family.clone();
            style.font_weight = parent.font_weight;
            style.font_style = parent.font_style;
            style.font_stretch = parent.font_stretch;
            style.color = parent.color;
            style.letter_spacing = parent.letter_spacing.clone();
            style.word_spacing = parent.word_spacing.clone();
            style.text_align = parent.text_align;
            style.white_space = parent.white_space;
            style.word_break = parent.word_break;
            style.overflow_wrap = parent.overflow_wrap;
            style.line_break = parent.line_break;
            style.text_transform = parent.text_transform;
            style.font_smoothing = parent.font_smoothing;
            style.text_rendering_geometric_precision = parent.text_rendering_geometric_precision;
            style.visibility = parent.visibility;
            style.pointer_events = parent.pointer_events;
            style.cursor = parent.cursor;
            // css-scrollbars-1 §3: `scrollbar-color` inherits.
            style.scrollbar_color = parent.scrollbar_color;
            // css-tables: both inherit.
            style.border_spacing = parent.border_spacing;
            style.border_collapse = parent.border_collapse;
            style.logical_flow = parent.logical_flow;
        }
        // The UA sheet's `[dir=rtl] { direction: rtl }` and `[dir=ltr]`
        // (HTML §15.3.1), for the sides flow-relative properties map to.
        if let Some(direction) = attributes.get("dir").and_then(|d| flow_direction(d)) {
            style.logical_flow.direction = direction;
        }

        // Apply tag-specific default styles (user-agent stylesheet)
        // Apply tag-specific default styles (Chrome UA stylesheet alignment)
        // Reference: https://chromium.googlesource.com/chromium/blink/+/master/Source/core/css/html.css
        match &*lower_tag(tag_name) {
            "html" => {
                style.display = rustkit_css::Display::Block;
            }
            "body" => {
                style.display = rustkit_css::Display::Block;
                style.background_color = rustkit_css::Color::WHITE;
                style.margin_top = rustkit_css::Length::Px(8.0);
                style.margin_right = rustkit_css::Length::Px(8.0);
                style.margin_bottom = rustkit_css::Length::Px(8.0);
                style.margin_left = rustkit_css::Length::Px(8.0);
            }
            // Headings. Chromium's html.css writes the block margins of
            // h1-h6, p, ul/ol/menu/dir, dl, blockquote, figure, pre/listing/
            // xmp/plaintext and hr in `em`, and an em margin resolves against
            // the element's OWN computed font-size — after the author's
            // `font-size` has applied. They were px pre-multiplied at 16px
            // (and at the UA heading size), so `.subtitle { font-size: .9rem }`
            // on a <p> kept 16px margins where Chromium has 14.4px: settings
            // and report shifted 1.6px below their header (chrome board
            // re-rank 2026-11-07, ua_em_margin_tests). The 40px inline
            // margins/paddings are px in html.css and stay px. The heading
            // FONT-SIZES are em of the PARENT's font-size too (CH2.B31): Em
            // here is absolutized against the parent after the cascade, like
            // an author em, so a heading under a 10px parent is 20/15/11.7/
            // 10/8.3/6.7px as in Chromium (ua_heading_font_size_tests). They
            // were px at 16px. Chromium 148 has no sectioning-h1 rule (an h1
            // in section/article/aside computes 2em, not 1.5em).
            "h1" => {
                style.display = rustkit_css::Display::Block;
                style.set_font_size_length(rustkit_css::Length::Em(2.0));
                style.font_weight = rustkit_css::FontWeight::BOLD;
                style.margin_top = rustkit_css::Length::Em(0.67);
                style.margin_bottom = rustkit_css::Length::Em(0.67);
            }
            "h2" => {
                style.display = rustkit_css::Display::Block;
                style.set_font_size_length(rustkit_css::Length::Em(1.5));
                style.font_weight = rustkit_css::FontWeight::BOLD;
                style.margin_top = rustkit_css::Length::Em(0.83);
                style.margin_bottom = rustkit_css::Length::Em(0.83);
            }
            "h3" => {
                style.display = rustkit_css::Display::Block;
                style.set_font_size_length(rustkit_css::Length::Em(1.17));
                style.font_weight = rustkit_css::FontWeight::BOLD;
                style.margin_top = rustkit_css::Length::Em(1.0);
                style.margin_bottom = rustkit_css::Length::Em(1.0);
            }
            "h4" => {
                style.display = rustkit_css::Display::Block;
                style.set_font_size_length(rustkit_css::Length::Em(1.0));
                style.font_weight = rustkit_css::FontWeight::BOLD;
                style.margin_top = rustkit_css::Length::Em(1.33); // 1.33em
                style.margin_bottom = rustkit_css::Length::Em(1.33);
            }
            "h5" => {
                style.display = rustkit_css::Display::Block;
                style.set_font_size_length(rustkit_css::Length::Em(0.83));
                style.font_weight = rustkit_css::FontWeight::BOLD;
                style.margin_top = rustkit_css::Length::Em(1.67); // 1.67em
                style.margin_bottom = rustkit_css::Length::Em(1.67);
            }
            "h6" => {
                style.display = rustkit_css::Display::Block;
                style.set_font_size_length(rustkit_css::Length::Em(0.67));
                style.font_weight = rustkit_css::FontWeight::BOLD;
                style.margin_top = rustkit_css::Length::Em(2.33); // 2.33em
                style.margin_bottom = rustkit_css::Length::Em(2.33);
            }
            // Paragraphs and text blocks
            "p" => {
                style.display = rustkit_css::Display::Block;
                style.margin_top = rustkit_css::Length::Em(1.0); // 1em
                style.margin_bottom = rustkit_css::Length::Em(1.0);
            }
            "div" => {
                style.display = rustkit_css::Display::Block;
            }
            "span" => {
                style.display = rustkit_css::Display::Inline;
            }
            // HTML §15.3.1: `slot { display: contents }`.
            "slot" => {
                style.display = rustkit_css::Display::Contents;
            }
            // Links
            "a" => {
                style.display = rustkit_css::Display::Inline;
                style.color = rustkit_css::Color::new(0, 0, 238, 1.0); // #0000EE
                style.text_decoration_line = rustkit_css::TextDecorationLine::UNDERLINE;
                // Chromium's UA sheet: `a:-webkit-any-link { cursor: pointer }`.
                if attributes.contains_key("href") {
                    style.cursor = rustkit_css::Cursor::Pointer;
                }
            }
            // Text formatting
            "strong" | "b" => {
                style.display = rustkit_css::Display::Inline;
                style.font_weight = rustkit_css::FontWeight::BOLD;
            }
            "em" | "i" => {
                style.display = rustkit_css::Display::Inline;
                style.font_style = rustkit_css::FontStyle::Italic;
            }
            "u" => {
                style.display = rustkit_css::Display::Inline;
                style.text_decoration_line = rustkit_css::TextDecorationLine::UNDERLINE;
            }
            "s" | "strike" | "del" => {
                style.display = rustkit_css::Display::Inline;
                style.text_decoration_line = rustkit_css::TextDecorationLine::LINE_THROUGH;
            }
            // Ruby: Chrome's UA sheet computes display:ruby (inline-level).
            // RustKit has no ruby layout, and css-ruby-1 §2.1 requires
            // engines without it to treat the ruby display values as inline
            // — falling through to the Block default laid a bare <ruby> out
            // full-width (WPT css-inline/empty-span-size-002).
            "ruby" | "rb" | "rt" | "rtc" => {
                style.display = rustkit_css::Display::Inline;
            }
            // Chrome hides rp (the fallback parentheses) entirely.
            "rp" => {
                style.display = rustkit_css::Display::None;
            }
            // Form controls do NOT inherit the document font in Chrome's UA
            // sheet — they get the system control font at 13.333px unless
            // the author sets one (css-selectors buttons: Chrome labels
            // measured ~11% narrower than our inherited 14px serif-stack
            // labels; every composed control width ran wide).
            "button" | "input" | "select" | "textarea" => {
                // Chrome's UA sheet computes inline-block for form controls.
                // Without this the Display default (Block) sends every
                // control down the block path: css-selectors §6 stacked its
                // three buttons vertically (h=124.6 vs Chrome 39) with the
                // interstitial whitespace text runs each taking a line.
                style.display = rustkit_css::Display::InlineBlock;
                style.set_font_size_length(rustkit_css::Length::Px(13.333));
                // The pinned oracle (Chrome CfT-148 on this seat) computes
                // `font-family: Arial` for every unstyled control on every
                // board case (n53 census over baselines/chrome-148); its
                // labels measure as Arial to the tenth ("Submit" 41.5px).
                // system-ui (SF) ran every control label 5–8% wide.
                style.font_family = "Arial".to_string();
                // UA default background lives HERE, not in the painter: paint
                // used to substitute WHITE whenever computed alpha was 0,
                // which cannot tell "author said nothing" from "author said
                // transparent" (#83). #83 put this in four per-tag arms
                // further down the match — arms this grouped one had shadowed
                // since before that merge, so the engine half of #83 was
                // unreachable from the day it landed. The compiler said so on
                // every build ("unreachable pattern"); nobody read it until
                // The owner asked what the warnings meant.
                // Buttons (and input type=button/submit/reset, which lay out
                // as buttons) get ButtonFace, Chrome's rgb(239, 239, 239);
                // input/select/textarea get the white field. Both live here
                // so an author `background: transparent` overrides them
                // (CH2.B3: the painter used to put ButtonFace back under
                // every alpha-0 button, so chrome.html's transparent
                // expanders and lock buttons painted as white blocks).
                let button_like = tag_name == "button"
                    || (tag_name == "input"
                        && attributes.get("type").is_some_and(|t| {
                            matches!(t.to_ascii_lowercase().as_str(), "button" | "submit" | "reset")
                        }));
                style.background_color = if button_like {
                    rustkit_css::Color::new(239, 239, 239, 1.0)
                } else {
                    rustkit_css::Color::WHITE
                };
                if tag_name == "textarea" {
                    style.font_family = "monospace".to_string();
                }
                // html.css: `input[type=checkbox] { margin: 3px 3px 3px 4px }`,
                // `input[type=radio] { margin: 3px 3px 0px 5px }` (Chromium
                // 148 computes exactly these; ua_control_margin_tests).
                if tag_name == "input" {
                    let margins = match attributes.get("type").map(|t| t.to_ascii_lowercase()) {
                        Some(t) if t == "checkbox" => Some((3.0, 3.0, 3.0, 4.0)),
                        Some(t) if t == "radio" => Some((3.0, 3.0, 0.0, 5.0)),
                        _ => None,
                    };
                    if let Some((t, r, b, l)) = margins {
                        style.margin_top = rustkit_css::Length::Px(t);
                        style.margin_right = rustkit_css::Length::Px(r);
                        style.margin_bottom = rustkit_css::Length::Px(b);
                        style.margin_left = rustkit_css::Length::Px(l);
                    }
                }
            }
            "small" => {
                style.display = rustkit_css::Display::Inline;
                // `font-size: smaller` (Chrome UA): x 1/1.2 of the parent.
                style.set_font_size_length(rustkit_css::Length::Em(1.0 / 1.2));
            }
            "big" => {
                style.display = rustkit_css::Display::Inline;
                // `font-size: larger` (Chrome UA): x 1.2 of the parent.
                style.set_font_size_length(rustkit_css::Length::Em(1.2));
            }
            "sub" => {
                style.display = rustkit_css::Display::Inline;
                // `font-size: smaller` (Chrome UA): x 1/1.2 of the parent.
                style.set_font_size_length(rustkit_css::Length::Em(1.0 / 1.2));
                                                                 // vertical-align: sub (not implemented)
            }
            "sup" => {
                style.display = rustkit_css::Display::Inline;
                // `font-size: smaller` (Chrome UA): x 1/1.2 of the parent.
                style.set_font_size_length(rustkit_css::Length::Em(1.0 / 1.2));
                                                                 // vertical-align: super (not implemented)
            }
            // Code and preformatted
            "pre" => {
                style.display = rustkit_css::Display::Block;
                style.font_family = "monospace".to_string();
                style.margin_top = rustkit_css::Length::Em(1.0); // 1em
                style.margin_bottom = rustkit_css::Length::Em(1.0);
                // HTML §15.3.9 UA sheet: `pre { white-space: pre }`. This
                // was "(not implemented)" — every `<pre>` block without an
                // author white-space rule collapsed its newlines and
                // indentation and wrapped like a paragraph (a six-line code
                // block on article-typography laid out as one wrapped run).
                style.white_space = rustkit_css::WhiteSpace::Pre;
            }
            "listing" | "xmp" | "plaintext" => {
                style.display = rustkit_css::Display::Block;
                style.font_family = "monospace".to_string();
                style.margin_top = rustkit_css::Length::Em(1.0);
                style.margin_bottom = rustkit_css::Length::Em(1.0);
                style.white_space = rustkit_css::WhiteSpace::Pre;
            }
            "code" | "kbd" | "samp" | "tt" => {
                style.display = rustkit_css::Display::Inline;
                style.font_family = "monospace".to_string();
            }
            // Lists
            "ul" | "ol" | "menu" | "dir" => {
                style.display = rustkit_css::Display::Block;
                style.margin_top = rustkit_css::Length::Em(1.0); // 1em
                style.margin_bottom = rustkit_css::Length::Em(1.0);
                style.padding_left = rustkit_css::Length::Px(40.0);
            }
            "li" => {
                // `list-item`: lays out as a block (no marker yet); the
                // computed style reads `list-item`.
                style.display = rustkit_css::Display::Block;
                style.display_modifier = rustkit_css::DisplayModifier::ListItem;
            }
            "dl" => {
                style.display = rustkit_css::Display::Block;
                style.margin_top = rustkit_css::Length::Em(1.0);
                style.margin_bottom = rustkit_css::Length::Em(1.0);
            }
            "dt" => {
                style.display = rustkit_css::Display::Block;
            }
            "dd" => {
                style.display = rustkit_css::Display::Block;
                style.margin_left = rustkit_css::Length::Px(40.0);
            }
            // Quotes
            "blockquote" => {
                style.display = rustkit_css::Display::Block;
                style.margin_top = rustkit_css::Length::Em(1.0); // 1em
                style.margin_bottom = rustkit_css::Length::Em(1.0);
                style.margin_left = rustkit_css::Length::Px(40.0);
                style.margin_right = rustkit_css::Length::Px(40.0);
            }
            "q" => {
                style.display = rustkit_css::Display::Inline;
                // quotes: auto (not implemented)
            }
            // Horizontal rule
            "hr" => {
                // Chromium's UA `hr { border-style: inset; border-width: 1px;
                // color: gray }`: 1px on EVERY side (a bare hr is 2px tall in
                // Chromium 143). Only the top was set, so the other sides were
                // unset and `hr { border-style: solid }` took medium there
                // (CH2.B18 R1: 1/3/3/3, height 4). Inset paints as solid here.
                style.display = rustkit_css::Display::Block;
                let one = rustkit_css::Length::Px(1.0);
                let gray = rustkit_css::Color::new(128, 128, 128, 1.0);
                style.border_top_width = one.clone();
                style.border_right_width = one.clone();
                style.border_bottom_width = one.clone();
                style.border_left_width = one;
                style.border_top_color = gray;
                style.border_right_color = gray;
                style.border_bottom_color = gray;
                style.border_left_color = gray;
                style.margin_top = rustkit_css::Length::Em(0.5);
                style.margin_bottom = rustkit_css::Length::Em(0.5);
            }
            // Sections
            "article" | "aside" | "footer" | "header" | "hgroup" | "main" | "nav" | "search"
            | "section" => {
                style.display = rustkit_css::Display::Block;
            }
            // Figure
            "figure" => {
                style.display = rustkit_css::Display::Block;
                style.margin_top = rustkit_css::Length::Em(1.0); // 1em
                style.margin_bottom = rustkit_css::Length::Em(1.0);
                style.margin_left = rustkit_css::Length::Px(40.0);
                style.margin_right = rustkit_css::Length::Px(40.0);
            }
            "figcaption" => {
                style.display = rustkit_css::Display::Block;
            }
            // Address
            "address" => {
                style.display = rustkit_css::Display::Block;
                style.font_style = rustkit_css::FontStyle::Italic;
            }
            // Form elements
            "form" => {
                style.display = rustkit_css::Display::Block;
            }
            "fieldset" => {
                style.display = rustkit_css::Display::Block;
                style.margin_left = rustkit_css::Length::Px(2.0);
                style.margin_right = rustkit_css::Length::Px(2.0);
                // Chrome's html.css: 0.35em 0.75em 0.625em, of the fieldset's own
                // font size (5.6px, not 8, at 16px: row FORM-CONTROL-FLOAT-AVOID's
                // UA-style case).
                style.padding_top = rustkit_css::Length::Em(0.35);
                style.padding_bottom = rustkit_css::Length::Em(0.625);
                style.padding_left = rustkit_css::Length::Em(0.75);
                style.padding_right = rustkit_css::Length::Em(0.75);
                style.border_top_width = rustkit_css::Length::Px(2.0);
                style.border_right_width = rustkit_css::Length::Px(2.0);
                style.border_bottom_width = rustkit_css::Length::Px(2.0);
                style.border_left_width = rustkit_css::Length::Px(2.0);
                style.border_top_color = rustkit_css::Color::new(192, 192, 192, 1.0);
                style.border_right_color = rustkit_css::Color::new(192, 192, 192, 1.0);
                style.border_bottom_color = rustkit_css::Color::new(192, 192, 192, 1.0);
                style.border_left_color = rustkit_css::Color::new(192, 192, 192, 1.0);
            }
            "legend" => {
                style.display = rustkit_css::Display::Block;
                style.padding_left = rustkit_css::Length::Px(2.0);
                style.padding_right = rustkit_css::Length::Px(2.0);
            }
            "label" => {
                style.display = rustkit_css::Display::Inline;
            }
            // Table elements (HTML §15.3.8, Chrome's html.css). Layout is
            // rustkit-layout's table.rs (CSS 2.1 chapter 17, first slice).
            "table" => {
                style.display = rustkit_css::Display::Table;
                style.border_collapse = rustkit_css::BorderCollapse::Separate;
                style.border_spacing = (2.0, 2.0);
                // A table's `width` is its border-box width in every browser.
                style.box_sizing = rustkit_css::BoxSizing::BorderBox;
                style.text_indent = rustkit_css::Length::Zero;
            }
            "caption" => {
                style.display = rustkit_css::Display::TableCaption;
                style.text_align = rustkit_css::TextAlign::Center;
            }
            "thead" | "tbody" | "tfoot" => {
                style.display = match &*lower_tag(tag_name) {
                    "thead" => rustkit_css::Display::TableHeaderGroup,
                    "tfoot" => rustkit_css::Display::TableFooterGroup,
                    _ => rustkit_css::Display::TableRowGroup,
                };
                style.vertical_align = rustkit_css::VerticalAlign::Middle;
            }
            "tr" | "td" | "th" => {
                style.display = if &*lower_tag(tag_name) == "tr" {
                    rustkit_css::Display::TableRow
                } else {
                    rustkit_css::Display::TableCell
                };
                // `vertical-align: inherit`: a cell aligns as its row and
                // row group say (middle unless an author says otherwise).
                if let Some(parent) = parent_style {
                    style.vertical_align = parent.vertical_align;
                }
                if &*lower_tag(tag_name) != "tr" {
                    let one = rustkit_css::Length::Px(1.0);
                    style.padding_top = one.clone();
                    style.padding_right = one.clone();
                    style.padding_bottom = one.clone();
                    style.padding_left = one;
                }
                if &*lower_tag(tag_name) == "th" {
                    style.font_weight = rustkit_css::FontWeight::BOLD;
                    style.text_align = rustkit_css::TextAlign::Center;
                }
            }
            "col" => {
                style.display = rustkit_css::Display::TableColumn;
            }
            "colgroup" => {
                style.display = rustkit_css::Display::TableColumnGroup;
            }
            // Media
            "img" => {
                style.display = rustkit_css::Display::Inline;
            }
            // MEDIA-AVF M1.1 (Chrome 148's UA sheet): `video { object-fit: contain }`,
            // and an `<audio>` without `controls` is not displayed.
            "video" => {
                style.display = rustkit_css::Display::Inline;
                style.object_fit = "contain".to_string();
            }
            "audio" => {
                style.display = if attributes.contains_key("controls") {
                    rustkit_css::Display::Inline
                } else {
                    rustkit_css::Display::None
                };
            }
            "canvas" => {
                style.display = rustkit_css::Display::Inline;
            }
            // Chrome's UA sheet has no display rule for <svg>: an inline
            // svg is an inline-level replaced element. The `_ => {}`
            // fallback below leaves ComputedStyle's default (Block), which
            // made every inline svg a block — and, being childless with no
            // visible styling, a dropped one.
            "svg" => {
                style.display = rustkit_css::Display::Inline;
            }
            "iframe" => {
                style.display = rustkit_css::Display::Inline;
                // `iframe { border: 2px inset }` (Chrome 148: 2px inset,
                // currentColor), with nested browsing contexts on only.
                // The paint styles have no `inset` (rustkit-css
                // BorderStyle): it paints solid until they do.
                if self.nested_contexts.get() {
                    style.border_top_width = rustkit_css::Length::Px(2.0);
                    style.border_right_width = rustkit_css::Length::Px(2.0);
                    style.border_bottom_width = rustkit_css::Length::Px(2.0);
                    style.border_left_width = rustkit_css::Length::Px(2.0);
                    style.border_top_style = rustkit_css::BorderStyle::Solid;
                    style.border_right_style = rustkit_css::BorderStyle::Solid;
                    style.border_bottom_style = rustkit_css::BorderStyle::Solid;
                    style.border_left_style = rustkit_css::BorderStyle::Solid;
                    style.border_top_color = style.color;
                    style.border_right_color = style.color;
                    style.border_bottom_color = style.color;
                    style.border_left_color = style.color;
                }
            }
            // Misc
            "br" => {
                style.display = rustkit_css::Display::Inline;
            }
            "mark" => {
                style.display = rustkit_css::Display::Inline;
                style.background_color = rustkit_css::Color::new(255, 255, 0, 1.0);
                // yellow
            }
            "abbr" | "acronym" => {
                style.display = rustkit_css::Display::Inline;
            }
            "cite" | "dfn" | "var" => {
                style.display = rustkit_css::Display::Inline;
                style.font_style = rustkit_css::FontStyle::Italic;
            }
            "ins" => {
                style.display = rustkit_css::Display::Inline;
                style.text_decoration_line = rustkit_css::TextDecorationLine::UNDERLINE;
            }
            // HTML elements the UA sheet renders as blocks and that the
            // arms above don't name. Without these, the inline initial
            // value would shrink-wrap them.
            "details" | "summary" | "optgroup" | "option" | "frameset" | "frame" => {
                style.display = rustkit_css::Display::Block;
            }
            "center" => {
                style.display = rustkit_css::Display::Block;
                style.text_align = rustkit_css::TextAlign::Center;
            }
            "meter" | "progress" => {
                style.display = rustkit_css::Display::InlineBlock;
            }
            // Chromium html.css: these generate no box.
            "datalist" | "param" | "base" | "basefont" | "noembed" | "noframes" => {
                style.display = rustkit_css::Display::None;
            }
            _ => {}
        }

        // Chromium html.css: `:focus-visible { outline: auto 1px
        // -webkit-focus-ring-color }`, a link's 1px out (CH2.E22; the
        // oracle's colour, `tools/parity_oracle/focus_pseudo_log.mjs`). The
        // focused control's ring was the renderer's own until then.
        if attributes.contains_key(FOCUS_VISIBLE_MARK) {
            let link = matches!(&*lower_tag(tag_name), "a" | "area") && attributes.contains_key("href");
            style.outline = rustkit_css::Outline {
                style: rustkit_css::OutlineStyle::Auto,
                width: Some(rustkit_css::Length::Px(1.0)),
                color: Some(rustkit_css::Color::new(0, 95, 204, 1.0)),
                offset: if link { rustkit_css::Length::Px(1.0) } else { rustkit_css::Length::Zero },
            };
        }

        // HTML rendering section / Chromium html.css, applied before the
        // author cascade so an author `display` still wins (the same origin
        // as Chrome: the popover `display: none` rule is not `!important`).
        //
        // `dialog` is `position: absolute` with `inset-inline: 0`,
        // `width`/`height: fit-content` and `margin: auto`, and
        // `display: none` until `[open]`. `[popover]` is `position: fixed`
        // with `inset: 0`, the same fit-content size and auto margins.
        // Without the box (and with only `display: none`), an author rule
        // that shows the popover — Reddit's header search does — laid it
        // out as an in-flow block the width of the page, and the ~200px
        // "Search" label covered the feed. `hidden=until-found` is
        // `content-visibility: hidden`, not `display: none`, and is left
        // alone. Nothing here opens a popover; `:popover-open` matches
        // nothing until script shows one.
        let tag_is = |t: &str| tag_name.eq_ignore_ascii_case(t);
        let hidden_attr = attributes
            .get("hidden")
            .is_some_and(|v| !v.eq_ignore_ascii_case("until-found"));
        let open_dialog = tag_is("dialog") && attributes.contains_key("open");
        if tag_is("dialog") {
            style.position = rustkit_css::Position::Absolute;
            style.left = Some(rustkit_css::Length::Zero);
            style.right = Some(rustkit_css::Length::Zero);
            style.width = rustkit_css::Length::FitContent;
            style.height = rustkit_css::Length::FitContent;
            style.margin_top = rustkit_css::Length::Auto;
            style.margin_right = rustkit_css::Length::Auto;
            style.margin_bottom = rustkit_css::Length::Auto;
            style.margin_left = rustkit_css::Length::Auto;
            style.padding_top = rustkit_css::Length::Em(1.0);
            style.padding_right = rustkit_css::Length::Em(1.0);
            style.padding_bottom = rustkit_css::Length::Em(1.0);
            style.padding_left = rustkit_css::Length::Em(1.0);
            let edge = rustkit_css::Length::Px(3.0);
            style.border_top_width = edge.clone();
            style.border_right_width = edge.clone();
            style.border_bottom_width = edge.clone();
            style.border_left_width = edge;
            if open_dialog {
                style.display = rustkit_css::Display::Block;
            }
        }
        if attributes.contains_key("popover") {
            style.position = rustkit_css::Position::Fixed;
            style.top = Some(rustkit_css::Length::Zero);
            style.right = Some(rustkit_css::Length::Zero);
            style.bottom = Some(rustkit_css::Length::Zero);
            style.left = Some(rustkit_css::Length::Zero);
            style.width = rustkit_css::Length::FitContent;
            style.height = rustkit_css::Length::FitContent;
            style.margin_top = rustkit_css::Length::Auto;
            style.margin_right = rustkit_css::Length::Auto;
            style.margin_bottom = rustkit_css::Length::Auto;
            style.margin_left = rustkit_css::Length::Auto;
            style.padding_top = rustkit_css::Length::Em(0.25);
            style.padding_right = rustkit_css::Length::Em(0.25);
            style.padding_bottom = rustkit_css::Length::Em(0.25);
            style.padding_left = rustkit_css::Length::Em(0.25);
            let edge = rustkit_css::Length::Px(3.0);
            style.border_top_width = edge.clone();
            style.border_right_width = edge.clone();
            style.border_bottom_width = edge.clone();
            style.border_left_width = edge;
            style.overflow_x = rustkit_css::Overflow::Auto;
            style.overflow_y = rustkit_css::Overflow::Auto;
        }
        if hidden_attr
            || (tag_is("dialog") && !open_dialog)
            || (attributes.contains_key("popover") && !open_dialog)
            || tag_is("template")
        {
            style.display = rustkit_css::Display::None;
        }

        // Collect matching rules with specificity for ordering
        let mut matching_rules: Vec<(&Rule, (usize, usize, usize), usize)> = Vec::new();
        // With a rule index installed, only the rules filed under this
        // element's id, classes, tag or the universal bucket can pass
        // `rule_may_match`; the rest are never visited.
        let index = active_rule_index(stylesheets);
        if index.is_none() {
            UNINDEXED_CASCADES.with(|c| c.set(c.get() + 1));
        }
        // Match sharing: a selector with no sibling combinator and no
        // positional pseudo-class reads only the element's tag and
        // attributes and its ancestors' tags, classes and ids. An earlier
        // element equal in all of those already has the answer for every
        // such rule; the rest are matched afresh.
        let match_share = match index.as_ref() {
            Some(ix) => match_share_lookup(ix, tag_name, attributes, ancestors),
            None => MatchShared::Untracked,
        };
        let shared_matches = match (&match_share, index.as_ref()) {
            (MatchShared::Hit(entry), Some(ix)) => Some((entry.clone(), ix)),
            _ => None,
        };
        let records_matches = matches!(match_share, MatchShared::Miss(_) | MatchShared::Check(..));
        let mut fresh_matches = MatchShareEntry::default();
        let rules: Box<dyn Iterator<Item = (usize, &Rule)>> = match (index.as_ref(), &shared_matches) {
            (_, Some((entry, ix))) => {
                matching_rules.extend(
                    entry
                        .matched
                        .iter()
                        .map(|&(g, specificity)| (ix.rule(stylesheets, g), specificity, g as usize)),
                );
                Box::new(
                    entry
                        .positional
                        .clone()
                        .into_iter()
                        .map(|g| (g as usize, ix.rule(stylesheets, g))),
                )
            }
            (Some(ix), None) => Box::new(
                ix.candidates(tag_name, attributes)
                    .into_iter()
                    .map(|g| (g as usize, ix.rule(stylesheets, g))),
            ),
            (None, None) => Box::new(stylesheets.iter().flat_map(|s| s.rules.iter()).enumerate()),
        };

        for (rule_index, rule) in rules {
            // With an index, `rule_index` is the global index `g`.
            let matched = match index.as_ref() {
                // No subject prefilter here: a candidate is already filed
                // under one of this element's own keys, so the prefilter
                // passed 95-99.6% of them (wikipedia, cnn, github) and cost
                // 7-8% of github's and cnn's cascade to say so. The matcher
                // tests the same subject compound first. Debug builds hold
                // the prefilter to its contract instead.
                Some(ix) => {
                    #[cfg(test)]
                    CANDIDATE_VISITS.with(|n| n.set(n.get() + 1));
                    let matched = SelectorMatcher.matched_specificity(
                        &ix.prepared[rule_index],
                        &ix.member_specificity[rule_index],
                        ix.specificity[rule_index],
                        tag_name,
                        attributes,
                        ancestors,
                        siblings_before,
                        sib,
                    );
                    debug_assert!(
                        matched.is_none()
                            || Engine::keys_may_match(&ix.keys[rule_index], tag_name, attributes),
                        "the subject prefilter rejects {:?}, which matches <{tag_name}>",
                        rule.selector
                    );
                    if records_matches {
                        if ix.reads.positional[rule_index] {
                            fresh_matches.positional.push(rule_index as u32);
                        } else if let Some(specificity) = matched {
                            fresh_matches.matched.push((rule_index as u32, specificity));
                        }
                    }
                    matched
                }
                None => {
                    if !self.rule_may_match(&rule.selector, tag_name, attributes) {
                        continue;
                    }
                    let selector = rule.selector.trim();
                    SelectorMatcher.matched_specificity(
                        &SelectorMatcher.prepared_selector(selector),
                        &SelectorMatcher.list_member_specificity(selector),
                        SelectorMatcher.selector_specificity(&rule.selector),
                        tag_name,
                        attributes,
                        ancestors,
                        siblings_before,
                        sib,
                    )
                }
            };
            if let Some(specificity) = matched {
                matching_rules.push((rule, specificity, rule_index));
            }
        }
        match_share_store(match_share, fresh_matches);
        // `@container` rules hold only where their query container answers
        // (`container_query`); filtered after the match share, which keeps
        // selector matches only.
        matching_rules.retain(|(rule, _, _)| container_query::applies(&rule.container));

        // Sort by cascade layer, then specificity, then source order (lower
        // first, so they get overwritten by higher). CSS Cascade 5 §6.4:
        // among normal declarations a later layer beats an earlier one and
        // unlayered rules beat every layer, whatever the specificity.
        matching_rules.sort_by(|a, b| {
            // Compare specificity: (ids, classes, tags)
            (a.0.layer_order, a.1, a.2).cmp(&(b.0.layer_order, b.1, b.2))
        });
        // `!important` reverses the layer order: an earlier layer's
        // important declaration beats a later one's, and any layer's beats
        // an unlayered one's. Without layers the two orders are the same.
        let important_rules = layered_important_order(&matching_rules);
        // Rules of other trees that matched this element: its shadow tree's
        // `:host` rules, its slot's `::slotted` rules (`shadow_tree`). CSS
        // Cascade 4 §6.1 orders by context before specificity: the outer
        // tree's normal declarations win, the inner tree's `!important`
        // ones do. So the inner rules go first in the normal order and last
        // in the important one.
        let mut extras = match shadow_tree::active() {
            true => shadow_tree::take_extras(),
            false => Vec::new(),
        };
        extras.retain(|e| container_query::applies(&e.rule().container));
        let (matching_rules, important_rules) = match extras.is_empty() {
            true => (matching_rules, important_rules),
            false => {
                let mut inner: Vec<(&Rule, (usize, usize, usize), usize)> = extras
                    .iter()
                    .enumerate()
                    .map(|(i, e)| (e.rule(), e.specificity(), usize::MAX - extras.len() + i))
                    .collect();
                inner.sort_by(|a, b| (a.0.layer_order, a.1, a.2).cmp(&(b.0.layer_order, b.1, b.2)));
                let inner_important = layered_important_order(&inner).unwrap_or_else(|| inner.clone());
                let mut important = important_rules.unwrap_or_else(|| matching_rules.clone());
                important.extend(inner_important);
                inner.extend(matching_rules);
                (inner, Some(important))
            }
        };
        let rules_for = |important_pass: bool| match (&important_rules, important_pass) {
            (Some(rules), true) => rules.as_slice(),
            _ => matching_rules.as_slice(),
        };

        // Every UA border width above comes with a UA border style
        // (hr inset, fieldset groove, dialog/popover solid).
        note_ua_border_sides(&style);

        // HTML presentational hints for tables (HTML §15.3.8): declarations
        // that sit above the UA defaults and below every author rule.
        let hints = table_presentational_hints(&lower_tag(tag_name), attributes);
        for (property, value) in &hints {
            self.apply_style_property(&mut style, property, value);
        }

        // Style sharing: everything below reads only the parent's style, the
        // tag, the matched rules in this order, the inline style, the
        // presentational hints and whether a UA rule hid the element. An
        // earlier element with the same six already has this style. Only
        // under a rule index, whose rule numbers the key holds with the
        // index's source. Rules from other trees are not in the key (extras):
        // no sharing with them.
        let share = match (
            index.is_some() && extras.is_empty() && !registered_props::override_active(),
            parent_style,
        ) {
            (true, Some(parent)) => style_share_lookup(parent, || StyleShareKey {
                parent: 0,
                source: index.as_ref().map_or((0, 0, 0), |ix| ix.source),
                tag: tag_name.to_string(),
                rules: matching_rules.iter().map(|r| (r.2, r.1)).collect(),
                inline: attributes.get("style").cloned(),
                // The UA defaults above read an <input>'s `type` (checkbox
                // and radio margins, the button-like background), so two
                // inputs of different types never share a style.
                hints: {
                    let mut h = hints.clone();
                    if lower_tag(tag_name) == "input" {
                        h.push((
                            "ua-input-type",
                            attributes.get("type").map(|t| t.to_ascii_lowercase()).unwrap_or_default(),
                        ));
                    }
                    // The other attributes the UA defaults above read, present or not: an
                    // `<a href>`'s `cursor: pointer` and a focus-visible link's outline offset,
                    // `<audio controls>`, `[popover]` (fixed and inset; `ua_hidden` alone matches
                    // a `[hidden]` look-alike) and `<dialog open>` (#2944: a skip link with no
                    // `href` shared an `href="#"` one's pointer).
                    let ua_attrs: String = ["href", "controls", "popover", "open", FOCUS_VISIBLE_MARK]
                        .iter()
                        .map(|name| if attributes.contains_key(*name) { '1' } else { '0' })
                        .collect();
                    if ua_attrs.contains('1') {
                        h.push(("ua-attributes", ua_attrs));
                    }
                    // `dir` sets `logical_flow` above: a `dir="rtl"` row must not take
                    // an identical ltr row's style (its children then mapped
                    // `margin-inline-start` to the left).
                    if let Some(dir) = attributes.get("dir") {
                        h.push(("dir", dir.trim().to_ascii_lowercase()));
                    }
                    h
                },
                ua_hidden: style.display == rustkit_css::Display::None,
            }),
            _ => StyleShared::Untracked,
        };
        let share = match share {
            StyleShared::Hit(shared) => return *shared,
            other => other,
        };

        // Custom properties first: every `var()` below resolves against THIS
        // element's map. Winners come from the same matched, sorted rules as
        // everything else, in the same importance order as the loop below,
        // so the cost is the element's own `--*` declarations. A parentless
        // element (html, ad-hoc builds) starts from the document's root
        // custom properties.
        let inherited_vars = match parent_style {
            Some(p) => p.custom_properties.clone(),
            None => Arc::new(CustomProperties::from_map(css_vars.clone())),
        };
        // A `style` attribute is a declaration list: split it once, by the
        // CSS tokenizer's rules, not at every `;` (CH2.E27).
        let inline_decls: Vec<String> = attributes
            .get("style")
            .map(|s| rustkit_css::split_declaration_list(s))
            .unwrap_or_default();
        // TRANS-F: a moving registered value is the element's last
        // declaration of it, so the element's other custom properties
        // that read it (`--tw-gradient-stops`) take the moving value too.
        let overridden = registered_props::override_values();
        let mut declared_vars = custom_properties::declarations(
            rules_for(false).iter().map(|r| r.0),
            rules_for(true).iter().map(|r| r.0),
            &inline_decls,
        );
        declared_vars.extend(overridden.iter().map(|(k, v)| (k.as_str(), Some(v.as_str()))));
        let registry = registered_props::current();
        let vars = custom_properties::resolve(&inherited_vars, &declared_vars, registry.as_deref());
        let css_vars: &CustomProperties = &vars;

        // Provenance is recorded from INSIDE this loop rather than by a
        // separate pass, so "which rule won" is answered by the same code
        // that decided it. A recorder that walked the rules again could
        // disagree with the cascade, and a diagnostic tool that disagrees
        // with the engine is worse than no tool.
        let recording = self.style_trace.borrow().is_some();
        let mut records: Vec<DeclarationRecord> = Vec::new();
        let mut order = 0usize;
        // Only an element using `ch` needs a look ahead at its final font.
        let mut ch = ChMetrics {
            rules: [rules_for(false), rules_for(true)],
            inline: &inline_decls,
            advance: None,
        };

        // `direction` and `writing-mode` decide which physical side a flow-relative
        // box property (`margin-inline-end`) lands on, by their cascaded values:
        // Blink resolves them before the other properties. Set `logical_flow` from
        // them here, in cascade order with `var()` resolved and revert-layer
        // honoured; the main pass below does not touch it. Only an element whose
        // matched rules (`Rule::declares_flow`, set at parse) or inline style
        // name one of them pays for the walk.
        let parent_flow = parent_style.map(|p| p.logical_flow).unwrap_or_default();
        let inline_flow = inline_decls.iter().any(|d| {
            d.split_once(':').is_some_and(|(p, _)| is_flow_property(&p.trim().to_ascii_lowercase()))
        });
        if inline_flow
            || rules_for(false).iter().chain(rules_for(true).iter()).any(|(rule, _, _)| rule.declares_flow)
        {
            for important_pass in [false, true] {
                let reverted = reverted_layer_properties(
                    rules_for(important_pass).iter().map(|r| r.0),
                    important_pass,
                );
                for (rule, _, _) in rules_for(important_pass) {
                    if !rule.declares_flow {
                        continue;
                    }
                    for decl in &rule.declarations {
                        if decl.important != important_pass
                            || !is_flow_property(&decl.property)
                            || (!reverted.is_empty()
                                && reverted.contains(&(rule.layer_order, decl.property.as_str())))
                        {
                            continue;
                        }
                        if let rustkit_css::PropertyValue::Specified(v) = &decl.value {
                            let value = self.resolve_css_variables_or_invalid(v, css_vars);
                            seed_logical_flow(&mut style, parent_flow, &decl.property, value.as_deref());
                        }
                    }
                }
                if !inline_flow {
                    continue;
                }
                for declaration in &inline_decls {
                    if let Some((property, value)) = declaration.split_once(':') {
                        let property = property.trim().to_ascii_lowercase();
                        let (value, important) = split_important(value.trim());
                        if important == important_pass && is_flow_property(&property) {
                            let value = self.resolve_css_variables_or_invalid(value, css_vars);
                            seed_logical_flow(&mut style, parent_flow, &property, value.as_deref());
                        }
                    }
                }
            }
        }

        // CSS Cascade 4 §6.1: importance outranks specificity. Author normal
        // rules, then the inline style's normal declarations, then author
        // `!important` rules (same specificity order among themselves), then
        // inline `!important`. Until n64 this loop ordered by specificity
        // alone: `.test5 { background: red !important }` lost to
        // `#test5 { background: green }` (specificity box 5), and an inline
        // `style="color: red !important"` handed "red !important" to the
        // value parser, which dropped the declaration.
        for important_pass in [false, true] {
            let reverted = reverted_layer_properties(
                rules_for(important_pass).iter().map(|r| r.0),
                important_pass,
            );
            for (rule, specificity, _) in rules_for(important_pass) {
                for decl in &rule.declarations {
                    if decl.important != important_pass {
                        continue;
                    }
                    if !reverted.is_empty()
                        && reverted.contains(&(rule.layer_order, decl.property.as_str()))
                    {
                        continue;
                    }
                    // Extract string value from PropertyValue
                    let value_str = match &decl.value {
                        rustkit_css::PropertyValue::Specified(s) => s.clone(),
                        rustkit_css::PropertyValue::Inherit => continue, // Skip inherit for now
                        rustkit_css::PropertyValue::Initial => continue, // Skip initial for now
                    };
                    if decl.property.starts_with("--") {
                        // Already applied to `vars` above.
                        continue;
                    }
                    // A `var()` with no value and no fallback: the declaration
                    // still wins, as `unset` (CSS Variables 1 §3), so an
                    // earlier `width: 50px` does not survive it (CH2.E14b).
                    let Some(resolved_value) =
                        self.resolve_declaration(&decl.property, &value_str, css_vars)
                    else {
                        self.apply_invalid_at_computed_value_time(
                            &mut style,
                            parent_style,
                            &decl.property,
                        );
                        continue;
                    };
                    if value_str != resolved_value {
                        trace!(
                            property = decl.property.as_str(),
                            original = value_str.as_str(),
                            resolved = resolved_value.as_str(),
                            "Resolved CSS variable"
                        );
                    }
                    // What the author's `!important` rules set of the border:
                    // an important `revert-layer` in the style attribute
                    // rolls back to these (`revert_border`).
                    if important_pass {
                        if let Some((sides, parts)) = border_property_parts(&decl.property) {
                            AUTHOR_IMPORTANT_BORDER_MASK.with(|m| m.set(m.get() | border_longhand_mask(sides, parts)));
                        }
                    }
                    self.apply_with_ch(
                        &mut style, parent_style, &decl.property, &resolved_value, css_vars, &mut ch,
                    );
                    if recording {
                        records.push(DeclarationRecord {
                            property: decl.property.clone(),
                            value: resolved_value,
                            selector: rule.selector.clone(),
                            specificity: *specificity,
                            origin: "author",
                            important: decl.important,
                            order,
                        });
                        order += 1;
                    }
                }
            }

            // Inline style attribute: above every selector within its
            // importance level.
            if let Some(style_attr) = attributes.get("style") {
                self.apply_inline_style(
                    &mut style,
                    parent_style,
                    style_attr,
                    css_vars,
                    &mut ch,
                    important_pass,
                );
                if recording {
                    self.record_inline_style(
                        style_attr,
                        css_vars,
                        &mut records,
                        &mut order,
                        important_pass,
                    );
                }
            }
        }

        // MEDIA-AVF (#1332 R1): Chrome's UA sheet has `audio:not([controls]) { display:
        // none !important }`, which no author declaration beats (an `!important` UA
        // declaration outranks author ones). The plain UA default above is not enough.
        if tag_name.eq_ignore_ascii_case("audio") && !attributes.contains_key("controls") {
            style.display = rustkit_css::Display::None;
        }

        // A `none`/`hidden` side has a zero used width, whichever of width
        // and style was declared last (`border: 5px solid; border-style: none`
        // used to keep the 5px frame). A side nothing gave a style is `none`
        // too, whatever width was declared (`border-width: thick` alone).
        zero_width_of_styleless_sides(&mut style);
        zero_width_of_borderless_sides(&mut style);

        // Needs all three line-clamp properties, whatever their order.
        style.apply_line_clamp_display();

        style.settle_animation_opacity(stylesheets);

        // Registered values computed against the element's font size.
        let vars = match registry.as_deref() {
            Some(registry) => {
                let parent_px = parent_style
                    .map(|p| registered_props::font_px(&p.font_size, 16.0))
                    .unwrap_or(16.0);
                registered_props::compute_own(
                    Some(registry),
                    vars,
                    &declared_vars,
                    registered_props::font_px(&style.font_size, parent_px),
                    self.building_viewport(),
                )
            }
            None => vars,
        };
        style.custom_properties = vars;

        style_share_store(share, &style);

        if recording {
            let id = attributes.get("id").cloned();
            let classes = attributes
                .get("class")
                .map(|c| c.split_whitespace().map(str::to_string).collect())
                .unwrap_or_default();
            // The full supported set, not just the declared properties: the
            // fixture sets padding via the `padding` shorthand, and an agent
            // asking for the computed `padding-left` should get 16px rather
            // than a hole because no rule spelled that longhand.
            let computed = Engine::COMPUTED_PROPERTIES
                .iter()
                .filter_map(|p| {
                    Engine::computed_value_of(&style, p).map(|v| (p.to_string(), v))
                })
                .collect();
            if let Some(trace) = self.style_trace.borrow_mut().as_mut() {
                trace.push(StyleRecord {
                    tag: tag_name.to_lowercase(),
                    id,
                    classes,
                    declarations: records,
                    computed,
                });
            }
        }

        style
    }

    /// Record the inline `style=` declarations that `apply_inline_style` just
    /// applied. Split out rather than folded into that function so the
    /// applying path stays byte-identical when recording is off.
    pub(crate) fn record_inline_style(
        &self,
        style_attr: &str,
        css_vars: &dyn VarSource,
        records: &mut Vec<DeclarationRecord>,
        order: &mut usize,
        important_pass: bool,
    ) {
        for declaration in rustkit_css::split_declaration_list(style_attr) {
            if let Some((property, value)) = declaration.split_once(':') {
                let (value, important) = split_important(value.trim());
                if important != important_pass {
                    continue;
                }
                records.push(DeclarationRecord {
                    property: property.trim().to_lowercase(),
                    value: self.resolve_css_variables(value, css_vars),
                    selector: "style=".to_string(),
                    // An inline declaration outranks any selector; CSS gives
                    // it a specificity above (1,0,0) rather than a tuple.
                    specificity: (usize::MAX, 0, 0),
                    origin: "author-inline",
                    important,
                    order: *order,
                });
                *order += 1;
            }
        }
    }
}

impl Engine {

    /// Read one computed property back off the style the cascade produced.
    ///
    /// Deliberately a SUBSET. Every arm here is a property whose computed
    /// form is unambiguous to serialize; anything not listed returns `None`
    /// and the exporter reports it as unsupported rather than guessing. A
    /// wrong computed value in a tool built to adjudicate computed values
    /// would be the worst possible failure, so the honest gap is the safer
    /// default.
    pub(crate) const COMPUTED_PROPERTIES: &'static [&'static str] = &[
        "width",
        "height",
        "padding-top",
        "padding-right",
        "padding-bottom",
        "padding-left",
        "margin-top",
        "margin-right",
        "margin-bottom",
        "margin-left",
        "font-size",
        "font-weight",
        "color",
        "background-color",
        "display",
    ];

    pub(crate) fn computed_value_of(style: &ComputedStyle, property: &str) -> Option<String> {
        fn len(l: &rustkit_css::Length) -> String {
            match l {
                rustkit_css::Length::Px(v) => format!("{v}px"),
                other => format!("{other:?}"),
            }
        }
        fn color(c: &rustkit_css::Color) -> String {
            format!("rgba({}, {}, {}, {})", c.r, c.g, c.b, c.a)
        }
        Some(match property {
            "width" => len(&style.width),
            "height" => len(&style.height),
            "padding-top" => len(&style.padding_top),
            "padding-right" => len(&style.padding_right),
            "padding-bottom" => len(&style.padding_bottom),
            "padding-left" => len(&style.padding_left),
            "margin-top" => len(&style.margin_top),
            "margin-right" => len(&style.margin_right),
            "margin-bottom" => len(&style.margin_bottom),
            "margin-left" => len(&style.margin_left),
            "font-size" => len(&style.font_size),
            "font-weight" => style.font_weight.0.to_string(),
            "color" => color(&style.color),
            "background-color" => color(&style.background_color),
            "display" => format!("{:?}", style.display).to_lowercase(),
            _ => return None,
        })
    }

}

impl layout_ctx::LayoutCtx {
    /// Apply inline style attribute to computed style.
    pub(crate) fn apply_inline_style(
        &self,
        style: &mut ComputedStyle,
        parent_style: Option<&ComputedStyle>,
        style_attr: &str,
        css_vars: &dyn VarSource,
        ch: &mut ChMetrics<'_>,
        important_pass: bool,
    ) {
        // The author stylesheets have applied: `revert-layer` in the
        // attribute rolls a border back to this (`revert_border`): the
        // normal rules' state before the normal pass, the important rules'
        // before the `!important` pass.
        if important_pass {
            AUTHOR_IMPORTANT_BORDER.with(|c| *c.borrow_mut() = Some(BorderSnapshot::take(style)));
        } else {
            AUTHOR_BORDER.with(|c| *c.borrow_mut() = Some(BorderSnapshot::take(style)));
        }
        let was_inline = INLINE_STYLE_PASS.with(|c| c.replace(true));
        let was_important = INLINE_IMPORTANT_PASS.with(|c| c.replace(important_pass));
        self.apply_inline_declarations(style, parent_style, style_attr, css_vars, ch, important_pass);
        INLINE_STYLE_PASS.with(|c| c.set(was_inline));
        INLINE_IMPORTANT_PASS.with(|c| c.set(was_important));
    }

    /// [`Self::apply_inline_style`]'s declarations, one importance level.
    pub(crate) fn apply_inline_declarations(
        &self,
        style: &mut ComputedStyle,
        parent_style: Option<&ComputedStyle>,
        style_attr: &str,
        css_vars: &dyn VarSource,
        ch: &mut ChMetrics<'_>,
        important_pass: bool,
    ) {
        for declaration in rustkit_css::split_declaration_list(style_attr) {
            if let Some((property, value)) = declaration.split_once(':') {
                let property = property.trim().to_lowercase();
                let (value, important) = split_important(value.trim());
                if important != important_pass || property.starts_with("--") {
                    // `--*` are already in `css_vars` (the cascade's first pass).
                    continue;
                }
                // Resolve CSS variables in the value; an unresolvable `var()`
                // makes the declaration `unset` (CSS Variables 1 §3).
                let Some(resolved_value) = self.resolve_declaration(&property, value, css_vars)
                else {
                    self.apply_invalid_at_computed_value_time(style, parent_style, &property);
                    continue;
                };
                self.apply_with_ch(style, parent_style, &property, &resolved_value, css_vars, ch);
            }
        }
    }

    /// One cascaded declaration: `inherit` copies the parent's computed
    /// value where `inherit_property` knows the property; everything else
    /// goes through `apply_style_property`.
    pub(crate) fn apply_cascaded(
        &self,
        style: &mut ComputedStyle,
        parent_style: Option<&ComputedStyle>,
        property: &str,
        value: &str,
    ) {
        if value.trim().eq_ignore_ascii_case("inherit") {
            // A flow-relative size inherits as its physical property (LOGICAL-SIZE):
            // `inline-size: inherit` is `width: inherit`.
            let property = match (property, logical_to_physical(property)) {
                (
                    "inline-size" | "block-size" | "min-inline-size" | "min-block-size" | "max-inline-size"
                    | "max-block-size",
                    Some(LogicalMapping::Side(physical)),
                ) => physical,
                _ => property,
            };
            if let Some(parent) = parent_style {
                if Engine::inherit_property(style, parent, property) {
                    return;
                }
            }
        }
        // Relative font weights (including those inside `font`) depend on
        // the parent, even after a UA default or a lower-priority declaration.
        let inherited = parent_style.map_or(rustkit_css::FontWeight::NORMAL, |p| p.font_weight);
        self.apply_style_property_with_weight(style, property, value, inherited);
    }

    /// Resolve `ch` in place. Replaying declarations by name after the cascade
    /// let `margin: 1ch` overwrite a later `margin-left`, and `width: 1ch`
    /// overwrite `inline-size` or an invalid-at-computed-value-time winner.
    pub(crate) fn apply_with_ch(
        &self,
        style: &mut ComputedStyle,
        parent_style: Option<&ComputedStyle>,
        property: &str,
        value: &str,
        css_vars: &dyn VarSource,
        ch: &mut ChMetrics<'_>,
    ) {
        if !has_ch_unit(value) {
            return self.apply_cascaded(style, parent_style, property, value);
        }
        let size_resolved;
        let value = if matches!(property, "font-size" | "font") {
            size_resolved = resolve_font_size_ch(property, value, parent_style);
            if !has_ch_unit(&size_resolved) {
                return self.apply_cascaded(style, parent_style, property, &size_resolved);
            }
            &size_resolved
        } else {
            value
        };
        let advance = ch.advance.get_or_insert_with(|| {
            // CSS Values §5.1.1: the element's own final "0" advance.
            // Only font declarations affect the measurement. The normal
            // cascade remains the sole writer of the actual style.
            let mut font = ComputedStyle::new();
            font.copy_font_size_from(style);
            font.font_family = style.font_family.clone();
            font.font_style = style.font_style;
            font.font_weight = style.font_weight;
            let mut apply = |property: &str, value: &str| {
                if !matches!(property, "font" | "font-size" | "font-family" | "font-style" | "font-weight") {
                    return;
                }
                let Some(mut resolved) = self.resolve_css_variables_or_invalid(value, css_vars) else {
                    return self.apply_invalid_at_computed_value_time(&mut font, parent_style, property);
                };
                if matches!(property, "font-size" | "font") && has_ch_unit(&resolved) {
                    resolved = resolve_font_size_ch(property, &resolved, parent_style);
                }
                self.apply_cascaded(&mut font, parent_style, property, &resolved);
            };
            for (important, rules) in [(false, ch.rules[0]), (true, ch.rules[1])] {
                let reverted = reverted_layer_properties(rules.iter().map(|r| r.0), important);
                for (rule, _, _) in rules {
                    for decl in &rule.declarations {
                        if decl.important == important
                            && !reverted.contains(&(rule.layer_order, decl.property.as_str()))
                        {
                            if let rustkit_css::PropertyValue::Specified(v) = &decl.value {
                                apply(&decl.property, v);
                            }
                        }
                    }
                }
                for declaration in ch.inline {
                    if let Some((property, value)) = declaration.split_once(':') {
                        let (value, is_important) = split_important(value.trim());
                        if is_important == important {
                            apply(&property.trim().to_ascii_lowercase(), value);
                        }
                    }
                }
            }
            // Use the same relative sizes, viewport and fixed-font defaults
            // that the layout walk will use for the real element.
            self.resolve_computed_values(&mut font, parent_style);
            ch_advance_px(&font)
        });
        self.apply_cascaded(style, parent_style, property, &substitute_ch_units(value, *advance));
    }
}

/// A size the child inherits: the parent's computed value. An `em` length
/// computes to pixels in the parent's font (CSS Values 4 §6.1.1), so it is
/// handed down as pixels; everything else is handed down as written.
pub(crate) fn inherited_size(length: &rustkit_css::Length, parent: &ComputedStyle) -> rustkit_css::Length {
    match (length, &parent.font_size) {
        (rustkit_css::Length::Em(n), rustkit_css::Length::Px(font)) => rustkit_css::Length::Px(n * font),
        _ => length.clone(),
    }
}

impl Engine {

    /// Apply a single CSS property to a computed style.
    /// `property: inherit` — copy the parent's computed value (CSS Cascade 4
    /// §7.3.1). Returns false for a property this does not know, which then
    /// falls through to `apply_style_property`'s old keep-what-you-have
    /// behaviour.
    ///
    /// Keeping what you have was only right when nothing had overwritten the
    /// parent seed. The UA arm overwrites it for links (`a { color: inherit }`
    /// stayed #0000EE) and form controls (`input { font-family: inherit }`
    /// stayed Arial), and a lower-specificity author value survived too.
    pub(crate) fn inherit_property(
        style: &mut ComputedStyle,
        parent: &ComputedStyle,
        property: &str,
    ) -> bool {
        match property {
            // The parent's list, recorded and written to the layers (#1813 R1).
            _ if rustkit_css::background::BackgroundLonghands::records(property) => {
                style.background_longhands.inherit(property, parent);
                style.background_longhands.apply(&mut style.background_layers);
            }
            "color" => style.color = parent.color,
            "opacity" => style.opacity = parent.opacity,
            "font-family" => style.font_family = parent.font_family.clone(),
            "font-size" => {
                style.copy_font_size_from(parent);
            }
            "font-weight" => style.font_weight = parent.font_weight,
            "font-style" => style.font_style = parent.font_style,
            "font-stretch" => style.font_stretch = parent.font_stretch,
            "line-height" => style.line_height = parent.line_height,
            "font" => {
                style.font_family = parent.font_family.clone();
                style.copy_font_size_from(parent);
                style.font_weight = parent.font_weight;
                style.font_style = parent.font_style;
                style.font_stretch = parent.font_stretch;
                style.line_height = parent.line_height;
            }
            "letter-spacing" => style.letter_spacing = parent.letter_spacing.clone(),
            "word-spacing" => style.word_spacing = parent.word_spacing.clone(),
            "text-align" => style.text_align = parent.text_align,
            "text-transform" => style.text_transform = parent.text_transform,
            "-webkit-font-smoothing" | "font-smooth" => style.font_smoothing = parent.font_smoothing,
            "text-rendering" => {
                style.text_rendering_geometric_precision = parent.text_rendering_geometric_precision
            }
            "white-space" => style.white_space = parent.white_space,
            "word-break" => style.word_break = parent.word_break,
            "overflow-wrap" | "word-wrap" => style.overflow_wrap = parent.overflow_wrap,
            "line-break" => style.line_break = parent.line_break,
            "visibility" => style.visibility = parent.visibility,
            // The parent's whole list (R1 on #1290).
            "box-shadow" => style.box_shadows = parent.box_shadows.clone(),
            // Not inherited by default, and asked for by name on nearly
            // every page: `*, :before, :after { box-sizing: inherit }`
            // under `html { box-sizing: border-box }`.
            "box-sizing" => style.box_sizing = parent.box_sizing,
            // The box's sizes (LAY1): the parent's COMPUTED value, so a
            // percentage stays a percentage and resolves against this box's
            // own containing block, and an `em` length is the parent's
            // (computed in the parent's font). A recorded search page's
            // result cards are `a { width: inherit; height: inherit }` under
            // a `width: 100%; height: 100%` box; the keyword used to leave the
            // child at `auto`.
            "width" => {
                style.width = inherited_size(&parent.width, parent);
                style.size_declared[0] = true;
            }
            "height" => {
                style.height = inherited_size(&parent.height, parent);
                style.size_declared[1] = true;
            }
            "min-width" => style.min_width = inherited_size(&parent.min_width, parent),
            "min-height" => style.min_height = inherited_size(&parent.min_height, parent),
            "max-width" => style.max_width = inherited_size(&parent.max_width, parent),
            "max-height" => style.max_height = inherited_size(&parent.max_height, parent),
            "transform" => style.transform = parent.transform.clone(),
            "pointer-events" => style.pointer_events = parent.pointer_events,
            "cursor" => style.cursor = parent.cursor,
            "scrollbar-color" => style.scrollbar_color = parent.scrollbar_color,
            "scrollbar-width" => style.scrollbar_width = parent.scrollbar_width,
            "border-spacing" => style.border_spacing = parent.border_spacing,
            "border-collapse" => style.border_collapse = parent.border_collapse,
            "vertical-align" => style.vertical_align = parent.vertical_align,
            "background-color" => style.background_color = parent.background_color,
            "border-color" => {
                style.border_top_color = parent.border_top_color;
                style.border_right_color = parent.border_right_color;
                style.border_bottom_color = parent.border_bottom_color;
                style.border_left_color = parent.border_left_color;
            }
            "border-top-color" => style.border_top_color = parent.border_top_color,
            "border-style" => {
                for side in ["border-top-style", "border-right-style", "border-bottom-style", "border-left-style"] {
                    Engine::inherit_property(style, parent, side);
                }
            }
            "border-top-style" | "border-right-style" | "border-bottom-style"
            | "border-left-style" => {
                let (side_style, parent_style, parent_width) = match property {
                    "border-top-style" => (&mut style.border_top_style, parent.border_top_style, &parent.border_top_width),
                    "border-right-style" => (&mut style.border_right_style, parent.border_right_style, &parent.border_right_width),
                    "border-bottom-style" => (&mut style.border_bottom_style, parent.border_bottom_style, &parent.border_bottom_width),
                    _ => (&mut style.border_left_style, parent.border_left_style, &parent.border_left_width),
                };
                *side_style = parent_style;
                // A parent side that had no style ends with the initial
                // `Solid` and an unset (`Length::Zero`) width: it is `none`,
                // so the child's side stays undeclared too.
                if !(parent_style == rustkit_css::BorderStyle::Solid
                    && *parent_width == rustkit_css::Length::Zero)
                {
                    note_border_style(border_side_bit(property));
                }
            }
            // The shorthand leaves `outline-offset` alone.
            "outline" => {
                style.outline.style = parent.outline.style;
                style.outline.width = parent.outline.width.clone();
                style.outline.color = parent.outline.color;
            }
            "outline-style" => style.outline.style = parent.outline.style,
            "outline-width" => style.outline.width = parent.outline.width.clone(),
            "outline-color" => style.outline.color = parent.outline.color,
            "outline-offset" => style.outline.offset = parent.outline.offset.clone(),
            "border-right-color" => style.border_right_color = parent.border_right_color,
            "border-bottom-color" => style.border_bottom_color = parent.border_bottom_color,
            "border-left-color" => style.border_left_color = parent.border_left_color,
            // apple's nav: `display: inherit` wrappers under a `contents`
            // item. The legacy `-webkit-box` and the declared-contents flag
            // that `@container` reads come along with the keyword.
            "display" => {
                // A `contents` box hands its children a parent style whose
                // `display` is the grandparent's, for blockification; the
                // declared flag still says what the parent computed to.
                style.display = if parent.display_contents_declared {
                    rustkit_css::Display::Contents
                } else {
                    parent.display
                };
                style.webkit_box = parent.webkit_box;
                style.display_modifier = parent.display_modifier;
                style.display_contents_declared = parent.display_contents_declared;
            }
            _ => return false,
        }
        true
    }

}
