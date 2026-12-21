//! Chrome for Testing 148.0.7778.216 widths from the same documents (the batch lead re-read all 67
//! pinned values on 148: all matched, PR comment 7750343084). Read geometry
//! through script so the tests cover both the cascade and layout.

use super::*;

fn load(page: &str) -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    engine.load_html(view, page).expect("load HTML");
    (engine, view)
}

fn assert_widths(engine: &mut Engine, view: EngineViewId, cases: &[(&str, u32)]) {
    for (id, width) in cases {
        let script = format!("String(document.getElementById('{id}').offsetWidth)");
        let got = engine.execute_script(view, &script).expect("read width");
        assert_eq!(got, format!("String(\"{width}\")"), "#{id}");
    }
}

#[test]
fn css_wide_keywords_replace_earlier_values_and_the_root_has_no_parent() {
    let (mut engine, view) = load(
        r#"<!doctype html><style>
    :root { --root: 64px; --root: inherit }
    body { --x: 45px; --base: 19px; --alias: var(--base) }
    div { width: var(--x, 28px) }
    #inherit { --x: 33px; --x: INHERIT }
    #initial { --x: initial }
    #revert { --x: 31px; --x: revert }
    #root { width: var(--root, 23px) }
    #alias { --base: 88px; width: var(--alias) }
    </style>
    <div id=inherit></div><div id=initial></div><div id=revert></div>
    <div id=unset style="--x:31px;--x:unset"></div>
    <div id=root></div><div id=alias></div>"#,
    );
    assert_widths(
        &mut engine,
        view,
        &[
            ("inherit", 45),
            ("initial", 28),
            ("revert", 45),
            ("unset", 45),
            ("root", 23),
            ("alias", 19),
        ],
    );
}

#[test]
fn revert_layer_removes_the_winning_layer_and_keeps_lower_layers() {
    let (mut engine, view) = load(
        r#"<!doctype html><style>
    @layer base, theme;
    @layer base { div { --x: 22px } }
    @layer theme {
        #normal { --x: 11px; --x: revert-layer }
        #important { --x: 12px; --x: revert-layer !important }
        #later { --x: revert-layer; --x: 33px }
    }
    div { width: var(--x, 44px) }
    </style>
    <div id=normal></div><div id=important></div><div id=later></div>
    <div id=inline style="--x:14px;--x:revert-layer"></div>"#,
    );
    assert_widths(
        &mut engine,
        view,
        &[
            ("normal", 22),
            ("important", 22),
            ("later", 33),
            ("inline", 22),
        ],
    );
}

#[test]
fn aliases_see_registered_defaults_and_invalid_values_before_substitution() {
    let (mut engine, view) = load(
        r#"<!doctype html><style>
    @property --x { syntax: "<length>"; inherits: false; initial-value: 12px }
    body { --x: 45px }
    div { --alias: var(--x, 34px); width: var(--alias, 56px) }
    #invalid { --x: bogus }
    #cycle { --x: var(--x) }
    #inherit { --x: inherit }
    </style>
    <div id=default></div><div id=invalid></div><div id=cycle></div>
    <div id=inherit></div><div id=unset style="--x:unset"></div>"#,
    );
    assert_widths(
        &mut engine,
        view,
        &[
            ("default", 12),
            ("invalid", 12),
            ("cycle", 12),
            ("inherit", 45),
            ("unset", 12),
        ],
    );
}

#[test]
fn only_cycle_members_are_invalid_and_a_script_can_break_the_cycle() {
    let (mut engine, view) = load(
        r#"<!doctype html><style>
    body { --a: 41px }
    div { --alias: var(--a, 27px); width: var(--alias, 28px) }
    #self { --a: var(--a, 12px) }
    #mutual { --a: var(--b); --b: var(--a, 11px) }
    #nested { --a: var(--b); --b: var(--b); --alias: var(--a, var(--b, 39px)) }
    </style>
    <div id=self></div><div id=mutual></div><div id=nested></div>"#,
    );
    assert_widths(
        &mut engine,
        view,
        &[("self", 27), ("mutual", 27), ("nested", 39)],
    );

    let got = engine
        .execute_script(
            view,
            r#"var el = document.getElementById('mutual');
            el.style.setProperty('--b', '52px');
            var resolved = el.offsetWidth;
            el.style.removeProperty('--b');
            [resolved, el.offsetWidth].join('|')"#,
        )
        .expect("break and restore cycle");
    assert_eq!(got, "String(\"52|27\")");
}

#[test]
fn changing_color_with_an_uppercase_variable_still_invalidates_width() {
    // The lower-case declaration used to hide the first change. Color then
    // kept the entire mutation on the paint-only path, leaving width at 20.
    let (mut engine, view) = load(
        r#"<!doctype html><style>#t { width:var(--A) }</style>
        <div id=t style="--A:20px;--a:10px;color:red"></div>"#,
    );
    assert_widths(&mut engine, view, &[("t", 20)]);
    let got = engine
        .execute_script(
            view,
            r#"var el = document.getElementById("t");
            el.setAttribute("style", "--A:60px;--a:10px;color:blue");
            String(el.offsetWidth)"#,
        )
        .expect("synchronous geometry after a mixed edit");
    assert_eq!(got, "String(\"60\")");
}

#[test]
fn invalid_sizes_after_substitution_reset_an_earlier_size() {
    let (mut engine, view) = load(
        r#"<!doctype html><style>
        body{width:500px}
        div{width:35px;width:var(--a,28px)}
        #bad{--a:bogus} #empty{--a: }
        #inline{width:35px}
        </style><div id=bad></div><div id=empty></div>
        <div id=inline style="--a:bogus;width:var(--a)"></div>"#,
    );
    assert_widths(
        &mut engine,
        view,
        &[("bad", 500), ("empty", 500), ("inline", 500)],
    );
}

#[test]
fn var_functions_ignore_strings_and_only_visit_a_selected_fallback() {
    let (mut engine, view) = load(
        r#"<!doctype html><style>
        body{width:500px;--b:64px} div{width:var(--a,28px)}
        #quoted{--x:"var(--x)";--a:var(--x,27px)}
        #upper{--a:VAR(--b)}
        #conditional{--a:var(--b,var(--a))}
        #required{--a:var(--absent,var(--a))}
        </style><div id=quoted></div><div id=upper></div>
        <div id=conditional></div><div id=required></div>"#,
    );
    assert_widths(
        &mut engine,
        view,
        &[
            ("quoted", 500),
            ("upper", 64),
            ("conditional", 64),
            ("required", 28),
        ],
    );
}

#[test]
fn important_revert_layer_does_not_select_a_later_important_layer() {
    let (mut engine, view) = load(
        r#"<!doctype html><style>body{--x:45px}div{width:var(--x,28px)}
        @layer first{div{--x:54px!important;--x:revert-layer!important}}
        @layer last{div{--x:31px!important}}</style><div id=test></div>"#,
    );
    assert_widths(&mut engine, view, &[("test", 45)]);
}

// Chrome for Testing 148.0.7778.216 gives the same widths for all six orders.
// A cycle may close through a dependency whose own frame already returned.
// Only a selected fallback can introduce a new edge.
#[test]
fn overlapping_cycles_are_independent_of_declaration_order() {
    for (a, b, c, expected) in [
        ("var(--b) var(--c)", "var(--a)", "var(--b,27px)", "28px"),
        ("var(--a) var(--c)", "var(--a)", "var(--b,27px)", "28px"),
        ("var(--b,var(--c))", "var(--a)", "var(--a,27px)", "27px"),
        ("var(--b,var(--c))", "var(--b)", "var(--a,27px)", "28px"),
        (
            "var(--missing,var(--b)) var(--c)",
            "var(--a)",
            "var(--b,27px)",
            "28px",
        ),
    ] {
        let a = ("--a", Some(a));
        let b = ("--b", Some(b));
        let c = ("--c", Some(c));
        for order in [
            [a, b, c],
            [a, c, b],
            [b, a, c],
            [b, c, a],
            [c, a, b],
            [c, b, a],
        ] {
            let mut declarations = Vec::from(order);
            declarations.push(("--width", Some("var(--c,28px)")));
            let values = Engine::element_custom_properties(&Arc::default(), &declarations);
            assert_eq!(values.get("--width"), Some(expected), "{order:?}");
        }
    }
}

#[test]
fn a_deep_local_chain_does_not_poison_independent_reads_of_its_tail() {
    let n = VAR_MAX_NESTING + 2;
    let chain: Vec<_> = (0..n)
        .map(|i| (format!("--x{i}"), format!("var(--x{})", i + 1)))
        .collect();
    let end = format!("--x{n}");
    let mut refs: Vec<_> = chain
        .iter()
        .map(|(k, v)| (k.as_str(), Some(v.as_str())))
        .collect();
    refs.push((&end, Some("42px")));
    let values = Engine::element_custom_properties(&Arc::default(), &refs);
    assert_eq!(values.get(&format!("--x{VAR_MAX_NESTING}")), Some("42px"));
    assert_eq!(values.get("--x0"), Some("42px"));
}

#[test]
fn the_output_limit_is_inclusive_and_counts_token_separators() {
    let full = "x".repeat(VAR_EXPANSION_BUDGET);
    let almost = "x".repeat(VAR_EXPANSION_BUDGET - 1);
    let props = Engine::element_custom_properties(
        &Arc::default(),
        &[
            ("--full", Some(&full)),
            ("--almost", Some(&almost)),
            ("--at", Some("var(--full)")),
            ("--over", Some("var(--almost)x")),
            ("--missing", Some("var(--over,32px)")),
        ],
    );
    assert_eq!(props.get("--at").map(str::len), Some(VAR_EXPANSION_BUDGET));
    assert_eq!(props.get("--missing"), Some("32px"));
    let vars = HashMap::from([("--x".to_string(), full)]);
    let mut invalid = false;
    let _ = substitute_css_vars("var(--x)é", &vars, None, &mut invalid);
    assert!(invalid);
}

#[test]
fn raw_expansion_bounds_work_even_for_empty_values() {
    let mut vars = HashMap::from([("--x0".to_string(), String::new())]);
    for i in 0..17 {
        vars.insert(format!("--x{}", i + 1), format!("var(--x{i})var(--x{i})"));
    }
    let mut invalid = false;
    let _ = substitute_css_vars("var(--x17)", &vars, None, &mut invalid);
    assert!(invalid);
}

/// Blink's substitution limit counts tokens (65,536), not bytes: a `url()` or a string is one token however long.
/// A data URI in a variable is valid in Chrome 148 at any size a page can send; only the output's memory is
/// bounded, by a much larger byte ceiling.
#[test]
fn a_url_or_string_token_over_the_byte_budget_stays_valid() {
    let data = "A".repeat(VAR_EXPANSION_BUDGET + 4096);
    let url = format!("url(data:image/png;base64,{data})");
    let quoted = format!("url(\"data:image/png;base64,{data}\")");
    let string = format!("\"{data}\"");
    let props = Engine::element_custom_properties(
        &Arc::default(),
        &[
            ("--url", Some(&url)),
            ("--quoted", Some(&quoted)),
            ("--string", Some(&string)),
            ("--use-url", Some("var(--url)")),
            ("--use-quoted", Some("var(--quoted)")),
            ("--use-string", Some("var(--string)")),
        ],
    );
    assert_eq!(props.get("--use-url"), Some(url.as_str()));
    assert_eq!(props.get("--use-quoted"), Some(quoted.as_str()));
    assert_eq!(props.get("--use-string"), Some(string.as_str()));
}

/// The ceiling that replaces the byte budget for those tokens still stops fan-out: each level doubles a 2 KB url.
#[test]
fn fan_out_of_a_long_url_token_is_still_bounded() {
    let url = format!("url(data:image/png;base64,{})", "A".repeat(2_000));
    let mut vars = HashMap::from([("--v0".to_string(), url)]);
    for i in 1..40 {
        vars.insert(format!("--v{i}"), format!("var(--v{p}) var(--v{p})", p = i - 1));
    }
    let mut invalid = false;
    let out = substitute_css_vars("var(--v39)", &vars, None, &mut invalid);
    assert!(invalid, "2^39 copies of a 2 KB token must be invalid");
    assert!(out.len() <= 4 * 1024 * 1024, "len {}", out.len());
}

/// `next_var` finds a `var(` in any case and outside strings, comments and names, and skips the tokenizer for values
/// that cannot contain one (the byte prefilter).
#[test]
fn next_var_finds_only_real_var_calls() {
    assert_eq!(next_var("rgb(1, 2, 3)"), None);
    assert_eq!(next_var("calc(1px + 2px)"), None);
    assert_eq!(next_var("var(--a)"), Some(0));
    assert_eq!(next_var("1px VAR(--a)"), Some(4));
    assert_eq!(next_var("\"var(--a)\""), None);
    assert_eq!(next_var("/* var(--a) */ 1px"), None);
    assert_eq!(next_var("my-var(--a)"), None);
    assert_eq!(next_var("calc(1px + var(--a))"), Some(11));
}

/// R1 on #1929: a size keyword substituted by `var()` takes the same size as the keyword written directly.
/// The size gate in `resolve_declaration` made any substituted value `parse_size_length` cannot read invalid
/// at computed-value time, which dropped `max-content` before the `width` arm (which records the keyword
/// for layout) saw it. Chrome for Testing 148.0.7778.216, 800px wide page, each box holds an 88px child:
/// direct and `var()` forms agree for every keyword; `-moz-max-content`, `bogus` and `AUTO` size to the
/// available 800, an uppercase `MAX-CONTENT` is the keyword.
/// Left out because this PR does not touch them (they are the same on develop): `min-content` (this engine
/// gives 800 direct and through `var()`; Chrome 88), a direct `-moz-max-content` (88 here, 800 in Chrome) and
/// `max-width: var(--w)` (the gate covers width, height, inline-size and block-size only).
#[test]
fn a_size_keyword_through_var_sizes_like_the_keyword_written_directly() {
    let boxes = |n: u32| {
        format!(
            "<div id=d{n}><div class=k style='width:88px'></div></div>\
             <div id=v{n}><div class=k style='width:88px'></div></div>"
        )
    };
    let body: String = (1..=12).map(boxes).collect();
    let (mut engine, view) = load(&format!(
        r#"<!doctype html><style>
    body {{ margin: 0 }} .k {{ height: 10px }}
    #d1 {{ width: max-content }} #v1 {{ --w: max-content; width: var(--w) }}
    #d2 {{ width: min-content }} #v2 {{ --w: min-content; width: var(--w) }}
    #d3 {{ width: fit-content }} #v3 {{ --w: fit-content; width: var(--w) }}
    #d4 {{ width: -webkit-max-content }} #v4 {{ --w: -webkit-max-content; width: var(--w) }}
    #d5 {{ width: -moz-max-content }} #v5 {{ --w: -moz-max-content; width: var(--w) }}
    #v6 {{ --w: bogus; width: var(--w) }}
    #v7 {{ --w: AUTO; width: var(--w) }}
    #v8 {{ --w: MAX-CONTENT; width: var(--w) }}
    #v10 {{ --w: max-content; inline-size: var(--w) }}
    #v11 {{ --w: max-content; min-width: var(--w) }}
    #v12 {{ --w: max-content; max-width: var(--w) }}
    </style>{body}"#
    ));
    let cases = [
        ("d1", 88), ("v1", 88), ("d3", 88), ("v3", 88), ("d4", 88), ("v4", 88), ("v5", 800), ("v6", 800),
        ("v7", 800), ("v8", 88), ("v10", 88), ("v11", 800),
    ];
    let mut wrong = Vec::new();
    for (id, want) in cases {
        let script = format!("String(document.getElementById('{id}').offsetWidth)");
        let got = engine.execute_script(view, &script).expect("read width");
        if got != format!("String(\"{want}\")") {
            wrong.push(format!("#{id}: want {want}, got {got}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("; "));
}

/// R2 on #1929: a sizing keyword through `var()` over an EARLIER declaration of the same property. Chrome for
/// Testing 148.0.7778.216, 800px page, an 88x10 child in each box: `height`/`block-size` with `max-content` or
/// `min-content` is unset (auto, content height 10) so the earlier 50px does not survive; `fit-content(10px)`
/// and `stretch` are invalid for `width` and compute as unset (800). Not asserted, same on develop and a
/// separate row: a LATER width keyword over an EARLIER width length, direct or through `var()` (Chrome 88, here
/// the earlier 300px survives), and `min-content` on `width`.
#[test]
fn a_sizing_keyword_through_var_replaces_an_earlier_declaration_as_chrome_does() {
    let boxes: String = ["h1", "h2", "h3", "h4", "w2", "w3"]
        .iter()
        .map(|i| format!("<div id={i}><div class=k></div></div>"))
        .collect();
    let (mut engine, view) = load(&format!(
        r#"<!doctype html><style>
    body {{ margin: 0 }} .k {{ width: 88px; height: 10px }}
    #h1 {{ height: 50px }}
    #h2 {{ height: 50px; --h: max-content; height: var(--h) }}
    #h3 {{ height: 50px; --h: min-content; height: var(--h) }}
    #h4 {{ block-size: 50px; --h: max-content; block-size: var(--h) }}
    #w2 {{ width: 300px; --w: fit-content(10px); width: var(--w) }}
    #w3 {{ width: 300px; --w: stretch; width: var(--w) }}
    </style>{boxes}"#
    ));
    let cases = [("h1", 50), ("h2", 10), ("h3", 10), ("h4", 10)];
    let mut wrong = Vec::new();
    for (id, want) in cases {
        let script = format!("String(document.getElementById('{id}').offsetHeight)");
        let got = engine.execute_script(view, &script).expect("read height");
        if got != format!("String(\"{want}\")") {
            wrong.push(format!("#{id} height: want {want}, got {got}"));
        }
    }
    for (id, want) in [("w2", 800), ("w3", 800)] {
        let script = format!("String(document.getElementById('{id}').offsetWidth)");
        let got = engine.execute_script(view, &script).expect("read width");
        if got != format!("String(\"{want}\")") {
            wrong.push(format!("#{id} width: want {want}, got {got}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("; "));
}
