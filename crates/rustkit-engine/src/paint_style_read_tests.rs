//! TREE-REUSE step (2): an inline style write that changes only paint properties (colours,
//! `opacity`) moves no box, so a geometry read after it (`offsetWidth`, `getBoundingClientRect`,
//! `clientWidth`, hit testing) answers from the published layout instead of building the whole
//! document (a forced layout). A read that sees the written value (`getComputedStyle`) still
//! builds, and the engine still lays the write out when script settles. Anything that could move a
//! box keeps the build: a layout property beside the paint one, a custom property, or a page rule
//! that matches on the `style` attribute.

use super::*;

fn engine_with(page: &str) -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 200 })
        .expect("view");
    engine.load_html(view, page).expect("load_html");
    (engine, view)
}

fn read(engine: &mut Engine, view: EngineViewId, expr: &str) -> String {
    let value = engine.execute_script(view, &format!("String({expr})")).unwrap();
    value
        .strip_prefix("String(\"")
        .and_then(|v| v.strip_suffix("\")"))
        .unwrap_or(&value)
        .to_string()
}

fn forced(engine: &Engine, view: EngineViewId) -> u64 {
    engine.relayout_stats(view).unwrap().forced_layouts
}

fn relayouts(engine: &Engine, view: EngineViewId) -> u32 {
    engine.relayout_stats(view).unwrap().relayouts
}

const PAGE: &str = "<html><head><style>body{margin:0}</style></head><body>\
    <div id=a style='width:100px;height:20px'>text</div>\
    <div id=b style='width:50px;height:10px;--w:50px'>b</div></body></html>";

#[test]
fn a_paint_only_style_write_then_a_geometry_read_builds_nothing() {
    let (mut engine, view) = engine_with(PAGE);
    let before = relayouts(&engine, view);
    engine
        .execute_script(
            view,
            "var a = document.getElementById('a'); var w = [];\
             a.style.color = 'red'; w.push(a.offsetWidth);\
             a.style.backgroundColor = 'rgb(0, 0, 255)'; w.push(a.getBoundingClientRect().width);\
             a.style.borderColor = 'green'; a.style.outlineColor = 'blue'; w.push(a.offsetTop);\
             w.push(document.elementFromPoint(5, 5) === a);\
             a.style.opacity = '0.5'; w.push(a.clientHeight);\
             window.__w = w.join();",
        )
        .unwrap();
    assert_eq!(read(&mut engine, view, "window.__w"), "100,100,0,true,20");
    assert_eq!(forced(&engine, view), 0, "no box moved: every read answers from the published layout");
    assert!(relayouts(&engine, view) > before, "the engine still lays the writes out when script settles");
    assert_eq!(
        read(&mut engine, view, "getComputedStyle(document.getElementById('a')).color"),
        "rgb(255, 0, 0)"
    );
}

#[test]
fn a_computed_style_read_after_a_paint_write_still_builds() {
    let (mut engine, view) = engine_with(PAGE);
    engine
        .execute_script(
            view,
            "var a = document.getElementById('a');\
             a.style.color = 'red'; window.__w = a.offsetWidth + ',' + getComputedStyle(a).color;",
        )
        .unwrap();
    assert_eq!(read(&mut engine, view, "window.__w"), "100,rgb(255, 0, 0)");
    // REBUILD-AUDIT-READS: `color` needs style alone, so it reads a style-only build (no
    // layout pass), not a forced layout.
    assert_eq!(forced(&engine, view), 0, "colour is not layout-dependent");
    assert_eq!(engine.relayout_stats(view).unwrap().forced_styles, 1, "the computed style sees the written value");
}

#[test]
fn a_layout_write_beside_a_paint_write_still_builds() {
    let (mut engine, view) = engine_with(PAGE);
    engine
        .execute_script(
            view,
            "var a = document.getElementById('a'); var w = [];\
             a.style.color = 'red'; w.push(a.offsetWidth);\
             a.style.width = '60px'; w.push(a.offsetWidth);\
             window.__w = w.join();",
        )
        .unwrap();
    assert_eq!(read(&mut engine, view, "window.__w"), "100,60");
    assert_eq!(forced(&engine, view), 1, "the width write moves the box");
}

#[test]
fn a_custom_property_write_still_builds() {
    let page = "<html><head><style>body{margin:0} #b{width:var(--w)}</style></head><body>\
        <div id=b style='height:10px;--w:50px'>b</div></body></html>";
    let (mut engine, view) = engine_with(page);
    engine
        .execute_script(
            view,
            "var b = document.getElementById('b');\
             b.style.setProperty('--w', '70px'); window.__w = b.offsetWidth;",
        )
        .unwrap();
    assert_eq!(read(&mut engine, view, "window.__w"), "70");
    assert_eq!(forced(&engine, view), 1, "a custom property can reach any property");
}

#[test]
fn a_rule_on_the_style_attribute_keeps_the_build() {
    let page = "<html><head><style>body{margin:0} [style*=red]{width:30px !important}</style></head><body>\
        <div id=a style='width:100px;height:20px'>text</div></body></html>";
    let (mut engine, view) = engine_with(page);
    engine
        .execute_script(
            view,
            "var a = document.getElementById('a');\
             a.style.color = 'red'; window.__w = a.offsetWidth;",
        )
        .unwrap();
    assert_eq!(read(&mut engine, view, "window.__w"), "30");
    assert_eq!(forced(&engine, view), 1, "the page matches on the style attribute");
}

#[test]
fn removing_a_style_with_layout_properties_still_builds() {
    let (mut engine, view) = engine_with(PAGE);
    engine
        .execute_script(
            view,
            "var a = document.getElementById('a');\
             a.removeAttribute('style'); window.__w = a.offsetWidth;",
        )
        .unwrap();
    assert_eq!(read(&mut engine, view, "window.__w"), "400");
    assert_eq!(forced(&engine, view), 1);
}

#[test]
fn a_paint_write_then_a_layout_write_then_a_read_builds_once() {
    let (mut engine, view) = engine_with(PAGE);
    engine
        .execute_script(
            view,
            "var a = document.getElementById('a'); var w = [];\
             a.style.color = 'red'; w.push(a.offsetWidth);\
             a.textContent = 'a much longer text that wraps onto more lines than one'; w.push(a.scrollHeight > 20);\
             a.style.color = 'blue'; w.push(a.offsetWidth);\
             window.__w = w.join();",
        )
        .unwrap();
    assert_eq!(read(&mut engine, view, "window.__w"), "100,true,100");
    assert_eq!(forced(&engine, view), 1, "only the text write moved a box");
}

#[test]
fn a_hit_test_after_an_opacity_write_still_builds() {
    // Below 1, opacity makes a stacking context, which can change what paints on top.
    let (mut engine, view) = engine_with(PAGE);
    engine
        .execute_script(
            view,
            "var a = document.getElementById('a'); var w = [];\
             a.style.opacity = '0.5'; w.push(a.offsetWidth);\
             w.push(document.elementFromPoint(5, 5) === a);\
             window.__w = w.join();",
        )
        .unwrap();
    assert_eq!(read(&mut engine, view, "window.__w"), "100,true");
    assert_eq!(forced(&engine, view), 1, "the offset read is a lookup, the hit test builds");
}

#[test]
fn a_rule_under_has_keeps_the_build() {
    let page = "<html><head><style>body{margin:0} body:has([style*=red]) #a{width:30px}</style></head><body>\
        <div id=a style='height:20px'>text</div><p id=p>p</p></body></html>";
    let (mut engine, view) = engine_with(page);
    engine
        .execute_script(
            view,
            "document.getElementById('p').style.color = 'red';\
             window.__w = document.getElementById('a').offsetWidth;",
        )
        .unwrap();
    assert_eq!(read(&mut engine, view, "window.__w"), "30");
    assert_eq!(forced(&engine, view), 1, "a :has() rule can match on what the write changed");
}

// STYLE-PAINT-CHECK (IDLE-RELAYOUT-FULL-REBUILD; atlas-impl's SLOTCHANGE forced-read path builds
// on it): which inline style writes move no box, so a geometry read after one answers from the
// published layout.

fn forced_after(page: &str, script: &str) -> (String, u64) {
    let (mut engine, view) = engine_with(page);
    let before = forced(&engine, view);
    engine.execute_script(view, script).unwrap();
    (read(&mut engine, view, "window.__w"), forced(&engine, view) - before)
}

/// workspace.google.com: `.button[style*=--material-icon]`. A colour write that leaves the test
/// as it was cannot change which rules match.
#[test]
fn a_style_attribute_rule_the_write_cannot_flip_answers_from_the_layout() {
    let page = "<html><head><style>body{margin:0} [style*=--icon] b{display:block;width:30px}</style></head><body>\
        <div id=a style='width:100px;height:20px'><b>x</b></div></body></html>";
    let (w, n) = forced_after(page, "var a = document.getElementById('a'); a.style.color = 'red'; window.__w = a.offsetWidth;");
    assert_eq!((w.as_str(), n), ("100", 0), "the [style*=--icon] test passes on neither side");
    let (w, n) = forced_after(
        page,
        "var a = document.getElementById('a'); a.style.setProperty('--icon', '1'); window.__w = a.firstChild.offsetWidth;",
    );
    assert_eq!((w.as_str(), n), ("30", 1), "the write makes the test pass");
}

/// A custom property every use of which paints (a gradient stop, a colour) moves no box; the
/// computed style still sees the written value.
#[test]
fn a_custom_property_write_whose_uses_paint_answers_from_the_layout() {
    let page = "<html><head><style>body{margin:0} #a{width:100px;height:20px;\
        background-image:linear-gradient(rgba(0,0,0,var(--o)),red);color:var(--c,blue)}</style></head><body>\
        <div id=a style='--o:0.5'>text</div></body></html>";
    let (mut engine, view) = engine_with(page);
    engine
        .execute_script(
            view,
            "var a = document.getElementById('a'); a.style.setProperty('--o', '0.7'); a.style.setProperty('--c', 'green');\
             window.__w = a.offsetWidth + ',' + a.getBoundingClientRect().height;",
        )
        .unwrap();
    assert_eq!(read(&mut engine, view, "window.__w"), "100,20");
    assert_eq!(forced(&engine, view), 0, "every use paints");
    assert_eq!(read(&mut engine, view, "getComputedStyle(document.getElementById('a')).color"), "rgb(0, 128, 0)");
}

/// The use reaches a layout property through another custom property: the read builds.
#[test]
fn a_custom_property_that_feeds_a_layout_property_through_another_still_builds() {
    let page = "<html><head><style>body{margin:0} #a{--w2:var(--w);width:var(--w2);height:10px}</style></head><body>\
        <div id=a style='--w:50px'>a</div></body></html>";
    let (w, n) = forced_after(page, "var a = document.getElementById('a'); a.style.setProperty('--w', '70px'); window.__w = a.offsetWidth;");
    assert_eq!((w.as_str(), n), ("70", 1));
}

/// A use in a property the table does not know, beside paint uses, keeps the build.
#[test]
fn a_custom_property_with_one_layout_use_among_paint_uses_still_builds() {
    let page = "<html><head><style>body{margin:0} #a{color:var(--s)} #a b{display:block;padding-left:var(--s, 0px)}</style></head><body>\
        <div id=a style='--s:0px'><b>x</b></div></body></html>";
    let (w, n) = forced_after(
        page,
        "var a = document.getElementById('a'); a.style.setProperty('--s', '9px'); window.__w = a.firstChild.clientWidth;",
    );
    assert_eq!(n, 1, "padding-left lays out ({w})");
}

/// A custom property a container query names keeps the build.
#[test]
fn a_custom_property_a_container_query_names_still_builds() {
    let page = "<html><head><style>body{margin:0} #a{container-type:inline-size;color:var(--t)} \
        @container style(--t: red) { b{display:block;width:40px} }</style></head><body>\
        <div id=a style='--t:blue'><b>x</b></div></body></html>";
    let (_, n) = forced_after(page, "var a = document.getElementById('a'); a.style.setProperty('--t', 'red'); window.__w = a.firstChild.offsetWidth;");
    assert_eq!(n, 1);
}

fn shadow_page(shadow_css: &str) -> String {
    format!(
        "<html><head><style>body{{margin:0}}</style></head><body><x-h id=h style='--p:10'></x-h>\
         <script>customElements.define('x-h', class extends HTMLElement {{ constructor() {{ super(); \
         this.attachShadow({{mode:'open'}}).innerHTML = '<style>:host{{display:block;width:100px}} {shadow_css}</style><div class=bar></div>'; }} }});</script></body></html>"
    )
}

/// The shadow tree under the host uses the property in a layout property: the read builds.
#[test]
fn a_custom_property_a_shadow_tree_uses_for_layout_still_builds() {
    let (w, n) = forced_after(
        &shadow_page(".bar{height:calc(var(--p) * 1px)}"),
        "var h = document.getElementById('h'); h.offsetWidth; h.style.setProperty('--p', '30'); window.__w = h.offsetHeight;",
    );
    assert_eq!((w.as_str(), n), ("30", 1));
}

/// workspace's progress bar: the shadow tree uses the property only in a transform. An offset
/// read answers from the layout; a rect read sees the transform and lays out.
#[test]
fn a_custom_property_a_shadow_tree_uses_in_a_transform_lays_out_only_for_rects() {
    let page = shadow_page(".bar{height:50px;transform:scaleY(calc(var(--p) / 100));transform-origin:0 0}");
    let (w, n) = forced_after(
        &page,
        "var h = document.getElementById('h'); h.offsetWidth; h.style.setProperty('--p', '40'); window.__w = h.offsetHeight;",
    );
    assert_eq!((w.as_str(), n), ("50", 0), "an offset read sees no transform");
    let (w, n) = forced_after(
        &page,
        "var h = document.getElementById('h'); var bar = h.shadowRoot.querySelector('.bar'); h.offsetWidth; \
         h.style.setProperty('--p', '40'); window.__w = bar.getBoundingClientRect().height;",
    );
    assert_eq!((w.as_str(), n), ("20", 1), "a rect read sees the transform");
}

/// A shadow sheet that reads the host's `style` attribute: the write can change which rules match.
#[test]
fn a_paint_write_on_a_host_whose_shadow_sheet_reads_its_style_still_builds() {
    let (w, n) = forced_after(
        &shadow_page(":host([style*=red]){width:30px}"),
        "var h = document.getElementById('h'); h.offsetWidth; h.style.color = 'red'; window.__w = h.offsetWidth;",
    );
    assert_eq!((w.as_str(), n), ("30", 1));
}

/// A change between two transforms moves no box: offsets answer from the layout; a rect and a
/// text rect see the new transform.
#[test]
fn a_change_between_two_transforms_lays_out_only_for_what_sees_it() {
    let page = "<html><head><style>body{margin:0} #a{width:100px;height:20px}</style></head><body>\
        <div id=a style='transform:translateX(1px)'>text</div></body></html>";
    let (w, n) = forced_after(
        page,
        "var a = document.getElementById('a'); a.style.transform = 'translateX(5px)'; window.__w = a.offsetLeft + ',' + a.offsetWidth;",
    );
    assert_eq!((w.as_str(), n), ("0,100", 0));
    let (w, n) = forced_after(
        page,
        "var a = document.getElementById('a'); a.style.transform = 'translateX(5px)'; window.__w = a.getBoundingClientRect().left;",
    );
    assert_eq!((w.as_str(), n), ("5", 1));
    let (w, n) = forced_after(
        page,
        "var a = document.getElementById('a'); a.style.transform = 'translateX(7px)'; var r = document.createRange(); \
         r.selectNodeContents(a.firstChild); window.__w = Math.round(r.getClientRects()[0].left);",
    );
    // The text rects themselves leave transforms out here (a separate gap: Chrome maps them):
    // what this asserts is that the read lays out first, as before the write was taken.
    assert_eq!(n, 1, "a text rect read lays out after a transform write ({w})");
}

/// A transform that comes makes the box a containing block for its fixed descendants: it builds.
#[test]
fn a_transform_that_comes_still_builds() {
    let page = "<html><head><style>body{margin:0} #a{margin-left:50px;width:100px;height:20px} #f{position:fixed;left:0;top:0}</style></head><body>\
        <div id=a><span id=f>f</span></div></body></html>";
    let (w, n) = forced_after(
        page,
        "var a = document.getElementById('a'); a.style.transform = 'translateX(0px)'; window.__w = document.getElementById('f').offsetLeft;",
    );
    assert_eq!(n, 1, "the fixed child's containing block changed ({w})");
}

/// A background image that must be fetched is not taken.
#[test]
fn a_background_image_url_write_still_builds() {
    let (_, n) = forced_after(PAGE, "var a = document.getElementById('a'); a.style.backgroundImage = 'url(data:image/gif;base64,R0lGODlhAQABAAAAACw=)'; window.__w = a.offsetWidth;");
    assert_eq!(n, 1);
}

/// R1 1 (#1779): a custom property written inside a shadow tree reaches the host's light
/// children through a `<slot>` (they inherit along the flat tree). One of them reads it in a
/// layout property, by its inline style or by a sheet of the tree its host is in: the write moves
/// a box and the read lays out.
#[test]
fn a_custom_property_reaching_a_slotted_child_that_lays_out_with_it_builds() {
    let inline = "<html><head><style>body{margin:0} x-card{display:block}</style></head><body>\
        <x-card id=card><p id=p style='width:var(--w);height:10px;margin:0'>text</p></x-card>\
        <script>document.getElementById('card').attachShadow({mode:'open'}).innerHTML = \
        '<div id=wrap style=\"--w:100px\"><slot></slot></div>';</script></body></html>";
    let write = "var w = document.getElementById('card').shadowRoot.getElementById('wrap'); \
        w.style.setProperty('--w', '300px'); window.__w = document.getElementById('p').offsetWidth;";
    let (w, n) = forced_after(inline, write);
    assert_eq!((w.as_str(), n), ("300", 1), "the slotted child's inline width reads --w");
    // The host sits in an outer shadow tree, whose sheet gives the slotted child its width.
    let nested = "<html><head><style>body{margin:0}</style></head><body><div id=outer></div>\
        <script>var o = document.getElementById('outer').attachShadow({mode:'open'}); \
        o.innerHTML = '<style>x-card{display:block} p{width:var(--w);height:10px;margin:0}</style><x-card id=card><p id=p>text</p></x-card>'; \
        o.getElementById('card').attachShadow({mode:'open'}).innerHTML = '<div id=wrap style=\"--w:100px\"><slot></slot></div>';</script></body></html>";
    let write = "var o = document.getElementById('outer').shadowRoot; \
        o.getElementById('card').shadowRoot.getElementById('wrap').style.setProperty('--w', '300px'); \
        window.__w = o.getElementById('p').offsetWidth;";
    let (w, n) = forced_after(nested, write);
    assert_eq!((w.as_str(), n), ("300", 1), "the outer tree's sheet reads --w on the slotted child");
}

/// R1 2 (#1779): a custom property that feeds `transform` going from `none` (or a value invalid
/// for it, which computes as `none`) to a real transform makes the box a containing block for its
/// fixed descendant: the read lays out, and the fixed box sits and sizes under it. Chrome 148
/// (`docs/diagnostics/2026-12-09/style_write_paint_check_cft148.json`): the rect's left is 50 and
/// the `width: 100%` box is 100 wide (the box's width, not the viewport's 400).
#[test]
fn a_custom_property_that_makes_a_transform_come_builds() {
    for start in ["none", "10px"] {
        for (read, chrome) in [("getBoundingClientRect().left", "50"), ("offsetWidth", "100")] {
            let page = format!(
                "<html><head><style>body{{margin:0}} #a{{margin-left:50px;width:100px;height:20px;transform:var(--t)}} \
                 #f{{position:fixed;left:0;top:0;width:100%}}</style></head><body>\
                 <div id=a style='--t:{start}'><span id=f>f</span></div></body></html>"
            );
            // Before the write Chrome 148 sizes the fixed box by the viewport (400); here it is
            // already 100 (a separate gap: `transform: var(--t)` that computes `none` still makes
            // a containing block), so this asserts the build, and the value after it.
            let (w, n) = forced_after(
                &page,
                &format!(
                    "var a = document.getElementById('a'); a.style.setProperty('--t', 'translateX(0px)'); \
                     window.__w = document.getElementById('f').{read};"
                ),
            );
            assert_eq!((w.as_str(), n), (chrome, 1), "--t from {start}, {read}: the fixed child's containing block changed");
        }
    }
}

/// R2 (#1779): a sheet edit that keeps every selector but changes a declaration reuses the rule
/// index (it is keyed on the selectors); what each custom property's uses read must follow the
/// declarations. `.a{color:var(--x)}` becomes `.a{width:var(--x)}`; a later `--x` write moves a
/// box, and the read lays out.
#[test]
fn a_declaration_edit_under_the_same_selectors_reclasses_a_custom_property_write() {
    let page = "<html><head><style id=s>body{margin:0} .a{color:var(--x)}</style></head><body>\
        <div class=a id=a style='--x:100px;height:10px'>text</div></body></html>";
    for edit in [
        "document.getElementById('s').textContent = 'body{margin:0} .a{width:var(--x)}';",
        "document.getElementById('s').sheet.cssRules[1].style.setProperty('width', 'var(--x)');",
    ] {
        let (mut engine, view) = engine_with(page);
        engine.execute_script(view, &format!("{edit} window.__w = document.getElementById('a').offsetWidth;")).unwrap();
        assert_eq!(read(&mut engine, view, "window.__w"), "100", "{edit}: the edit applied");
        let before = forced(&engine, view);
        engine
            .execute_script(view, "var a = document.getElementById('a'); a.style.setProperty('--x', '300px'); window.__w = a.offsetWidth;")
            .unwrap();
        let (w, n) = (read(&mut engine, view, "window.__w"), forced(&engine, view) - before);
        assert_eq!((w.as_str(), n), ("300", 1), "{edit}: --x now feeds a width");
    }
}
