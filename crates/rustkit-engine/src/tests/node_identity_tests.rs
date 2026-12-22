use super::*;

// ---- click-to-focus: closing the "requires node_id tracking" TODO ----
//
// Layout boxes carried no DOM identity, so a hit test could locate a
// rectangle but never the element it came from. That single gap is what
// the mouse/keyboard handlers cite as the reason focus and event
// dispatch were left unimplemented. These pin the plumbing.

#[test]
fn hit_test_reports_the_node_of_the_box_actually_under_the_cursor() {
    // A box with a node reports its own node, not an ancestor's: the
    // caller wants the element under the cursor. (A box with NO node
    // reports its nearest ancestor's, below.)
    let mut parent = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    parent.dimensions.content = rustkit_layout::Rect::new(0.0, 0.0, 200.0, 100.0);
    parent.node_id = Some(1);

    let mut child = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    child.dimensions.content = rustkit_layout::Rect::new(10.0, 10.0, 50.0, 50.0);
    child.node_id = Some(2);
    parent.children.push(child);

    assert_eq!(parent.hit_test(20.0, 20.0).unwrap().node_id, Some(2), "child wins");
    assert_eq!(parent.hit_test(150.0, 80.0).unwrap().node_id, Some(1), "parent when child missed");
}

#[test]
fn an_anonymous_box_reports_no_node() {
    // Text and anonymous boxes have no element; they must stay None
    // rather than borrowing a neighbour's identity.
    let mut b = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    b.dimensions.content = rustkit_layout::Rect::new(0.0, 0.0, 50.0, 50.0);
    assert_eq!(b.hit_test(10.0, 10.0).unwrap().node_id, None);
}

#[test]
fn an_anonymous_box_is_hit_on_behalf_of_its_nearest_element() {
    // Z lane I0: a click on `<a style="display:block">go</a>` landed on
    // the anchor's anonymous line box, which has no node, so the click
    // reached no element and its listeners never ran. The element under
    // the cursor is the box's nearest ancestor with a node, as in a
    // browser, where a click on text targets the text's element.
    let mut a = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    a.dimensions.content = rustkit_layout::Rect::new(0.0, 0.0, 200.0, 40.0);
    a.node_id = Some(4);
    let mut line = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    line.dimensions.content = rustkit_layout::Rect::new(0.0, 0.0, 200.0, 20.0);
    a.children.push(line);

    assert_eq!(a.hit_test(5.0, 10.0).unwrap().node_id, Some(4));
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn clicking_a_form_control_focuses_it_and_clicking_away_clears_focus() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");

    let html = r#"<html><body><input type="text" id="a"><div id="plain">x</div></body></html>"#;
    let doc = std::rc::Rc::new(
        rustkit_dom::Document::parse_html(html).expect("parse"),
    );
    // Find the input's real NodeId by walking the parsed document, so the
    // test cannot pass against a hand-invented id.
    fn find<'a>(n: &std::rc::Rc<Node>, tag: &str) -> Option<std::rc::Rc<Node>> {
        if let NodeType::Element { tag_name, .. } = &n.node_type {
            if tag_name.eq_ignore_ascii_case(tag) {
                return Some(n.clone());
            }
        }
        n.children().iter().find_map(|c| find(c, tag))
    }
    let root = doc.root();
    let input = find(&root, "input").expect("input node");
    let div = find(&root, "div").expect("div node");

    let mut layout = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    layout.dimensions.content = rustkit_layout::Rect::new(0.0, 0.0, 800.0, 600.0);
    let mut input_box = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    input_box.dimensions.content = rustkit_layout::Rect::new(0.0, 0.0, 100.0, 20.0);
    input_box.node_id = Some(input.id.raw());
    let mut div_box = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    div_box.dimensions.content = rustkit_layout::Rect::new(0.0, 100.0, 100.0, 20.0);
    div_box.node_id = Some(div.id.raw());
    layout.children.push(input_box);
    layout.children.push(div_box);

    {
        let view = engine.views.get_mut(&id).expect("view");
        view.document = Some(doc);
        view.layout = Some(Rc::new(layout));
    }

    assert_eq!(engine.focus_at_point(id, 10.0, 10.0).as_deref(), Some("input"));
    assert_eq!(engine.focused_node(id), Some(input.id));

    // Clicking a non-focusable element clears focus, like clicking page
    // background — NOT "keeps the previous focus", which would leave keys
    // going to an element the user visibly clicked away from.
    assert_eq!(engine.focus_at_point(id, 10.0, 110.0), None);
    assert_eq!(engine.focused_node(id), None);
}

// ---- live clicks reach the page (Z lane I0, 2026-10-03) ----
//
// The owner's live testing: clicks were logged and nothing changed. The live
// click path only hit-tested for focus and links; no mousedown, mouseup
// or click ever reached a listener, so every script-driven control was
// dead, and a link whose listener cancels the click navigated anyway.

fn js(engine: &mut Engine, id: EngineViewId, script: &str) -> String {
    engine.execute_script(id, script).expect("script")
}

// A press on one element released on another sent `click` to the
// release's element and followed the link there. Chrome sends it to
// the nearest element both are in (`click:BODY` in the two oracle
// logs), so a press on one link dragged onto another follows neither,
// nor does a press on one part of a link released on another part.

const DRAG_CLICK_PAGE: &str = concat!(
    r#"<html><body style="margin:0">"#,
    r#"<a id="one" href="https://example.test/one" style="display:block">"#,
    r#"<div id="s1" style="height:20px">first</div><div id="s2" style="height:20px">second</div></a>"#,
    r#"<a id="two" href="https://example.test/two" style="display:block;height:40px">two</a>"#,
    r#"</body></html>"#,
);

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_press_and_a_release_on_different_elements_click_their_common_ancestor() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    engine.load_html(id, DRAG_CLICK_PAGE).expect("load_html");
    js(
        &mut engine,
        id,
        "window.log = []; \
         ['mouseup', 'click'].forEach(function (t) { \
           document.addEventListener(t, function (e) { \
             log.push(t + ':' + (e.target.id || e.target.nodeName) + ':' + e.offsetY); }); });",
    );
    let drag = |engine: &mut Engine, from: f32, to: f32| -> (String, Option<String>) {
        engine.mouse_down_at_point(id, 12.0, from);
        engine.mouse_move_at_point(id, 12.0, to);
        let outcome = engine.click_at_point(id, 12.0, to);
        (js(engine, id, "var out = log.join(' '); log.length = 0; out"), outcome.navigate)
    };

    // On one element: its click, and its link.
    assert_eq!(
        drag(&mut engine, 10.0, 12.0),
        (js_string("mouseup:s1:12 click:s1:12"), Some("https://example.test/one".to_string()))
    );
    // Past the drag threshold a link is dragged (drag_drop.rs): as in
    // Chrome, the release ends the drag, with no `mouseup` and no
    // `click`, and no link is followed, within one link or onto another.
    assert_eq!(drag(&mut engine, 10.0, 30.0), (js_string(""), None));
    assert_eq!(drag(&mut engine, 10.0, 60.0), (js_string(""), None));
    // A release with no press before it is a click where it lands.
    let outcome = engine.click_at_point(id, 12.0, 60.0);
    assert_eq!(outcome.navigate.as_deref(), Some("https://example.test/two"));
    assert_eq!(js(&mut engine, id, "log.join(' ')"), js_string("mouseup:two:20 click:two:20"));
}

// The focus moved at the release, whatever the page did with the
// press: a list of options under a field cancels `mousedown` so the
// field keeps its focus while an option is clicked, and here the field
// was blurred (and its list closed) before the `click` arrived. The
// expected lines are the oracle Chrome's log for the same page and the
// same presses (tools/parity_oracle/focus_press_log.mjs), capturing
// listeners on the document:
// type:target:relatedTarget:document.activeElement.

const FOCUS_PRESS_PAGE: &str = concat!(
    r#"<html><body style="margin:0">"#,
    r#"<input id="f" style="display:block;height:30px;margin:0;box-sizing:border-box">"#,
    r#"<input id="g" style="display:block;height:30px;margin:0;box-sizing:border-box">"#,
    r#"<div id="opt" style="height:40px">an option that keeps the field's focus</div>"#,
    r#"<div id="d" style="height:40px">plain text</div>"#,
    r#"<div id="drag" style="height:40px">release target</div>"#,
    r#"<div id="pd" style="height:40px">its pointerdown is cancelled</div>"#,
    r#"</body></html>"#
);

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn the_focus_moves_at_the_press() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    engine.load_html(id, FOCUS_PRESS_PAGE).expect("load_html");
    js(
        &mut engine,
        id,
        "window.log = []; \
         function nm(n) { return n ? (n.id || n.nodeName) : 'null'; } \
         ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click', 'focus', 'blur', 'focusin', 'focusout', \
          'change'].forEach(function (t) { \
           document.addEventListener(t, function (e) { \
             log.push([e.type, nm(e.target), nm(e.relatedTarget), nm(document.activeElement)].join(':')); \
           }, true); }); \
         document.getElementById('opt').addEventListener('mousedown', function (e) { e.preventDefault(); }); \
         document.getElementById('pd').addEventListener('pointerdown', function (e) { e.preventDefault(); });",
    );
    fn taken(engine: &mut Engine, id: EngineViewId) -> String {
        js(engine, id, "var out = log.join(' '); log.length = 0; out")
    }
    // In #f: the focus arrives at the press, after `mousedown`.
    engine.mouse_down_at_point(id, 12.0, 15.0);
    assert_eq!(
        taken(&mut engine, id),
        js_string(concat!(
            "pointerdown:f:null:BODY ",
            "mousedown:f:null:BODY ",
            "focus:f:null:f ",
            "focusin:f:null:f"
        ))
    );
    engine.click_at_point(id, 12.0, 15.0);
    assert_eq!(
        taken(&mut engine, id),
        js_string(concat!(
            "pointerup:f:null:f ",
            "mouseup:f:null:f ",
            "click:f:null:f"
        ))
    );
    // In #g: #f hears `blur` with nothing focused, then #g `focus`.
    engine.mouse_down_at_point(id, 12.0, 45.0);
    assert_eq!(
        taken(&mut engine, id),
        js_string(concat!(
            "pointerdown:g:null:f ",
            "mousedown:g:null:f ",
            "blur:f:g:BODY ",
            "focusout:f:g:BODY ",
            "focus:g:f:g ",
            "focusin:g:f:g"
        ))
    );
    engine.click_at_point(id, 12.0, 45.0);
    assert_eq!(
        taken(&mut engine, id),
        js_string(concat!(
            "pointerup:g:null:g ",
            "mouseup:g:null:g ",
            "click:g:null:g"
        ))
    );
    // A cancelled `mousedown` moves no focus: an option list under a
    // field keeps the field focused while the option is clicked.
    engine.mouse_down_at_point(id, 12.0, 80.0);
    assert_eq!(
        taken(&mut engine, id),
        js_string(concat!(
            "pointerdown:opt:null:g ",
            "mousedown:opt:null:g"
        ))
    );
    engine.click_at_point(id, 12.0, 80.0);
    assert_eq!(
        taken(&mut engine, id),
        js_string(concat!(
            "pointerup:opt:null:g ",
            "mouseup:opt:null:g ",
            "click:opt:null:g"
        ))
    );
    // Plain text: the field is blurred at the press.
    engine.mouse_down_at_point(id, 12.0, 120.0);
    assert_eq!(
        taken(&mut engine, id),
        js_string(concat!(
            "pointerdown:d:null:g ",
            "mousedown:d:null:g ",
            "blur:g:null:BODY ",
            "focusout:g:null:BODY"
        ))
    );
    engine.click_at_point(id, 12.0, 120.0);
    assert_eq!(
        taken(&mut engine, id),
        js_string(concat!(
            "pointerup:d:null:BODY ",
            "mouseup:d:null:BODY ",
            "click:d:null:BODY"
        ))
    );
    // A press in #f released somewhere else: #f keeps the focus.
    engine.mouse_down_at_point(id, 12.0, 15.0);
    assert_eq!(
        taken(&mut engine, id),
        js_string(concat!(
            "pointerdown:f:null:BODY ",
            "mousedown:f:null:BODY ",
            "focus:f:null:f ",
            "focusin:f:null:f"
        ))
    );
    engine.mouse_move_at_point(id, 12.0, 160.0);
    engine.click_at_point(id, 12.0, 160.0);
    assert_eq!(
        taken(&mut engine, id),
        js_string(concat!(
            "pointerup:drag:null:f ",
            "mouseup:drag:null:f ",
            "click:BODY:null:f"
        ))
    );
    // A cancelled `pointerdown`: no `mousedown`, and no focus move.
    engine.mouse_down_at_point(id, 12.0, 200.0);
    assert_eq!(
        taken(&mut engine, id),
        js_string(concat!(
            "pointerdown:pd:null:f"
        ))
    );
    engine.click_at_point(id, 12.0, 200.0);
    assert_eq!(
        taken(&mut engine, id),
        js_string(concat!(
            "pointerup:pd:null:f ",
            "click:pd:null:f"
        ))
    );
    // The engine's own focus (where typing goes) is where the page's is.
    assert_eq!(engine.focused_tag(id).as_deref(), Some("input"));
}

// Nothing told the page where the mouse was: no `mousemove`, no
// `mouseover` or `mouseenter`, so a menu that opens on hover never
// opened and a drag never moved. The expected lines below are what the
// oracle's Chrome logged for the same page and the same moves
// (tools/parity_oracle, Playwright `mouse.move`), at-target listeners on
// the elements with an id:
// type:target:relatedTarget:bubbles:cancelable:composed:button:buttons:
// which:detail:is a PointerEvent:clientX:clientY:offsetX:offsetY:
// movementX:isTrusted.

const HOVER_PAGE: &str = concat!(
    r#"<html><body style="margin:0">"#,
    r#"<div id="a" style="height:50px">a</div>"#,
    r#"<div id="o" style="height:100px"><div id="i" style="height:50px">inner</div></div>"#,
    r#"<div id="tall" style="height:3000px"></div>"#,
    r#"</body></html>"#,
);

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_mouse_move_reaches_the_page_as_chrome_sends_it() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    engine.load_html(id, HOVER_PAGE).expect("load_html");
    js(
        &mut engine,
        id,
        "window.log = []; \
         function nm(n) { return n ? (n.id || n.nodeName || 'window') : 'null'; } \
         ['pointerover', 'pointerenter', 'pointerout', 'pointerleave', 'pointermove', \
          'mouseover', 'mouseenter', 'mouseout', 'mouseleave', 'mousemove', \
          'pointerdown', 'mousedown', 'pointerup', 'mouseup'].forEach(function (t) { \
           document.querySelectorAll('[id]').forEach(function (el) { \
             el.addEventListener(t, function (e) { \
               if (e.eventPhase !== 2) return; \
               log.push([e.type, nm(e.target), nm(e.relatedTarget), e.bubbles, e.cancelable, e.composed, \
                 e.button, e.buttons, e.which, e.detail, e instanceof PointerEvent, e.clientX, e.clientY, \
                 e.offsetX, e.offsetY, e.movementX, e.isTrusted].join(':')); }); }); }); \
         window.heard = []; \
         document.addEventListener('mouseover', function (e) { heard.push('over:' + e.target.id); }); \
         document.addEventListener('mouseenter', function (e) { heard.push('enter:' + e.target.id); }); \
         document.addEventListener('mouseenter', function (e) { heard.push('enter-capture:' + e.target.id); }, true);",
    );
    fn taken(engine: &mut Engine, id: EngineViewId) -> String {
        js(engine, id, "var out = log.join(' '); log.length = 0; out")
    }

    // Onto #a from nowhere.
    engine.mouse_move_at_point(id, 12.0, 20.0);
    assert_eq!(
        taken(&mut engine, id),
        js_string(concat!(
            "pointerover:a:null:true:true:true:-1:0:0:0:true:12:20:12:20:0:true ",
            "pointerenter:a:null:false:false:false:-1:0:0:0:true:12:20:12:20:0:true ",
            "mouseover:a:null:true:true:true:0:0:0:0:false:12:20:12:20:0:true ",
            "mouseenter:a:null:false:false:false:0:0:0:0:false:12:20:12:20:0:true ",
            "pointermove:a:null:true:true:true:-1:0:0:0:true:12:20:12:20:0:true ",
            "mousemove:a:null:true:true:true:0:0:0:0:false:12:20:12:20:0:true"
        ))
    );
    // `mouseover` bubbles to the document; `mouseenter` does not, but a
    // capturing listener above still hears it, once per element entered
    // (html and body have no id).
    assert_eq!(
        js(&mut engine, id, "heard.join(' ')"),
        js_string("over:a enter-capture: enter-capture: enter-capture:a")
    );
    // Within #a: moves only.
    engine.mouse_move_at_point(id, 30.0, 25.0);
    assert_eq!(
        taken(&mut engine, id),
        js_string(concat!(
            "pointermove:a:null:true:true:true:-1:0:0:0:true:30:25:30:25:18:true ",
            "mousemove:a:null:true:true:true:0:0:0:0:false:30:25:30:25:18:true"
        ))
    );
    // #a to #i, which is inside #o: both are entered, the outer first.
    engine.mouse_move_at_point(id, 12.0, 70.0);
    assert_eq!(
        taken(&mut engine, id),
        js_string(concat!(
            "pointerout:a:i:true:true:true:-1:0:0:0:true:12:70:12:70:0:true ",
            "pointerleave:a:i:false:false:false:-1:0:0:0:true:12:70:12:70:0:true ",
            "pointerover:i:a:true:true:true:-1:0:0:0:true:12:70:12:20:0:true ",
            "pointerenter:o:a:false:false:false:-1:0:0:0:true:12:70:12:20:0:true ",
            "pointerenter:i:a:false:false:false:-1:0:0:0:true:12:70:12:20:0:true ",
            "mouseout:a:i:true:true:true:0:0:0:0:false:12:70:12:70:0:true ",
            "mouseleave:a:i:false:false:false:0:0:0:0:false:12:70:12:70:0:true ",
            "mouseover:i:a:true:true:true:0:0:0:0:false:12:70:12:20:0:true ",
            "mouseenter:o:a:false:false:false:0:0:0:0:false:12:70:12:20:0:true ",
            "mouseenter:i:a:false:false:false:0:0:0:0:false:12:70:12:20:0:true ",
            "pointermove:i:null:true:true:true:-1:0:0:0:true:12:70:12:20:-18:true ",
            "mousemove:i:null:true:true:true:0:0:0:0:false:12:70:12:20:-18:true"
        ))
    );
    // #i to its parent #o: #i is left, #o is not entered again.
    engine.mouse_move_at_point(id, 12.0, 120.0);
    assert_eq!(
        taken(&mut engine, id),
        js_string(concat!(
            "pointerout:i:o:true:true:true:-1:0:0:0:true:12:120:12:70:0:true ",
            "pointerleave:i:o:false:false:false:-1:0:0:0:true:12:120:12:70:0:true ",
            "pointerover:o:i:true:true:true:-1:0:0:0:true:12:120:12:70:0:true ",
            "mouseout:i:o:true:true:true:0:0:0:0:false:12:120:12:70:0:true ",
            "mouseleave:i:o:false:false:false:0:0:0:0:false:12:120:12:70:0:true ",
            "mouseover:o:i:true:true:true:0:0:0:0:false:12:120:12:70:0:true ",
            "pointermove:o:null:true:true:true:-1:0:0:0:true:12:120:12:70:0:true ",
            "mousemove:o:null:true:true:true:0:0:0:0:false:12:120:12:70:0:true"
        ))
    );
    // #o back to #a.
    engine.mouse_move_at_point(id, 12.0, 20.0);
    assert_eq!(
        taken(&mut engine, id),
        js_string(concat!(
            "pointerout:o:a:true:true:true:-1:0:0:0:true:12:20:12:-30:0:true ",
            "pointerleave:o:a:false:false:false:-1:0:0:0:true:12:20:12:-30:0:true ",
            "pointerover:a:o:true:true:true:-1:0:0:0:true:12:20:12:20:0:true ",
            "pointerenter:a:o:false:false:false:-1:0:0:0:true:12:20:12:20:0:true ",
            "mouseout:o:a:true:true:true:0:0:0:0:false:12:20:12:-30:0:true ",
            "mouseleave:o:a:false:false:false:0:0:0:0:false:12:20:12:-30:0:true ",
            "mouseover:a:o:true:true:true:0:0:0:0:false:12:20:12:20:0:true ",
            "mouseenter:a:o:false:false:false:0:0:0:0:false:12:20:12:20:0:true ",
            "pointermove:a:null:true:true:true:-1:0:0:0:true:12:20:12:20:0:true ",
            "mousemove:a:null:true:true:true:0:0:0:0:false:12:20:12:20:0:true"
        ))
    );
    // A press, then a drag onto #i: the button is held in `buttons`,
    // and in `which` on the mouse events.
    engine.mouse_down_at_point(id, 12.0, 20.0);
    assert_eq!(
        taken(&mut engine, id),
        js_string(concat!(
            "pointerdown:a:null:true:true:true:0:1:1:0:true:12:20:12:20:0:true ",
            "mousedown:a:null:true:true:true:0:1:1:1:false:12:20:12:20:0:true"
        ))
    );
    engine.mouse_move_at_point(id, 12.0, 70.0);
    assert_eq!(
        taken(&mut engine, id),
        js_string(concat!(
            "pointerout:a:i:true:true:true:-1:1:0:0:true:12:70:12:70:0:true ",
            "pointerleave:a:i:false:false:false:-1:1:0:0:true:12:70:12:70:0:true ",
            "pointerover:i:a:true:true:true:-1:1:0:0:true:12:70:12:20:0:true ",
            "pointerenter:o:a:false:false:false:-1:1:0:0:true:12:70:12:20:0:true ",
            "pointerenter:i:a:false:false:false:-1:1:0:0:true:12:70:12:20:0:true ",
            "mouseout:a:i:true:true:true:0:1:1:0:false:12:70:12:70:0:true ",
            "mouseleave:a:i:false:false:false:0:1:1:0:false:12:70:12:70:0:true ",
            "mouseover:i:a:true:true:true:0:1:1:0:false:12:70:12:20:0:true ",
            "mouseenter:o:a:false:false:false:0:1:1:0:false:12:70:12:20:0:true ",
            "mouseenter:i:a:false:false:false:0:1:1:0:false:12:70:12:20:0:true ",
            "pointermove:i:null:true:true:true:-1:1:0:0:true:12:70:12:20:0:true ",
            "mousemove:i:null:true:true:true:0:1:1:0:false:12:70:12:20:0:true"
        ))
    );
    engine.click_at_point(id, 12.0, 70.0);
    assert_eq!(
        taken(&mut engine, id),
        js_string(concat!(
            "pointerup:i:null:true:true:true:0:0:1:0:true:12:70:12:20:0:true ",
            "mouseup:i:null:true:true:true:0:0:1:1:false:12:70:12:20:0:true"
        ))
    );
    // The button is up again.
    engine.mouse_move_at_point(id, 13.0, 70.0);
    assert_eq!(
        js(&mut engine, id, "log.map(function (l) { var f = l.split(':'); return f[0] + ':' + f[7] + ':' + f[15]; }).join(' ')"),
        js_string("pointermove:0:1 mousemove:0:1")
    );
}

// Node ids restart with each document, so the element hovered in the
// last page is some other node of the next one: a new document starts
// with nothing hovered and no button held.
#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_new_document_starts_with_nothing_hovered() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    engine.load_html(id, HOVER_PAGE).expect("load_html");
    engine.mouse_move_at_point(id, 12.0, 20.0);
    engine.mouse_down_at_point(id, 12.0, 20.0);

    engine.load_html(id, HOVER_PAGE).expect("load_html");
    js(
        &mut engine,
        id,
        "window.log = []; \
         ['mouseout', 'mouseover', 'mousemove'].forEach(function (t) { \
           document.addEventListener(t, function (e) { \
             log.push([t, e.target.id, e.relatedTarget, e.buttons, e.movementX].join(':')); }); });",
    );
    engine.mouse_move_at_point(id, 30.0, 20.0);
    assert_eq!(
        js(&mut engine, id, "log.join(' ')"),
        js_string("mouseover:a::0:0 mousemove:a::0:0")
    );
}

// `:hover` was false for every element, always: a rule that restyles
// what the pointer is over, or opens a menu under it, never applied, so
// a page gave no sign the pointer was on anything. It matches the
// element under the pointer and every element above it, as the subject
// of a rule, as an ancestor and as an earlier sibling, and stops
// matching when the pointer moves on or leaves the view.
#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn css_hover_follows_the_pointer() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    // Rows of 40px: #b, #c, then #a holding #t and #sub. Only widths
    // change, so nothing moves under the pointer.
    engine
        .load_html(
            id,
            concat!(
                r#"<html><head><style>"#,
                r#"body { margin: 0 } div { width: 400px; height: 40px } #a { height: auto }"#,
                r#"#b:hover { width: 300px } #b:hover + #c { width: 200px }"#,
                r#".menu:hover .sub { width: 100px } #c:not(:hover) { margin-left: 5px }"#,
                r#"</style></head><body>"#,
                r#"<div id="b">b</div><div id="c">c</div>"#,
                r#"<div id="a" class="menu"><div id="t">t</div><div id="sub" class="sub">sub</div></div>"#,
                r#"</body></html>"#,
            ),
        )
        .expect("load_html");
    let read = "['b', 'c', 'sub'].map(function (i) { \
                  var r = document.getElementById(i).getBoundingClientRect(); \
                  return r.width + '@' + r.left; }).join(' ')";
    assert_eq!(js(&mut engine, id, read), js_string("400@0 400@5 400@0"));

    engine.mouse_move_at_point(id, 12.0, 20.0);
    assert_eq!(js(&mut engine, id, read), js_string("300@0 200@5 400@0"), "over #b");

    engine.mouse_move_at_point(id, 12.0, 60.0);
    assert_eq!(js(&mut engine, id, read), js_string("400@0 400@0 400@0"), "over #c");

    engine.mouse_move_at_point(id, 12.0, 100.0);
    assert_eq!(js(&mut engine, id, read), js_string("400@0 400@5 100@0"), "over #t, inside .menu");

    engine.mouse_leave(id);
    assert_eq!(js(&mut engine, id, read), js_string("400@0 400@5 400@0"), "outside the view");

}

// A hover restyle is a whole cascade and layout (0.1 s on wikipedia's
// front page, 0.4 s on github's), so it runs only when an element that
// gained or lost the pointer is one a `:hover` compound can match. The
// matcher's own counter says whether a move ran the cascade.
#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_move_no_hover_rule_can_see_does_not_restyle() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    // Rows of 40px: #b, then .menu holding #t and #sub, then #c.
    engine
        .load_html(
            id,
            concat!(
                r#"<html><head><style>"#,
                r#"body { margin: 0 } div { width: 400px; height: 40px } .menu { height: auto }"#,
                r#"#b:hover { width: 300px } .menu:hover .sub { width: 100px }"#,
                r#"#c:active { width: 310px } p:hover::after { content: "x" }"#,
                r#"</style></head><body>"#,
                r#"<div id="b">b</div>"#,
                r#"<div class="menu"><div id="t">t</div><div id="sub" class="sub">sub</div></div>"#,
                r#"<div id="c">c</div>"#,
                r#"</body></html>"#,
            ),
        )
        .expect("load_html");
    let cascades = |engine: &mut Engine, act: &dyn Fn(&mut Engine)| {
        FULL_SELECTOR_MATCHES.with(|n| n.set(0));
        act(engine);
        FULL_SELECTOR_MATCHES.with(|n| n.get()) > 0
    };
    assert!(cascades(&mut engine, &|e| e.mouse_move_at_point(id, 12.0, 60.0)), "onto #t: .menu gains the pointer");
    assert!(!cascades(&mut engine, &|e| e.mouse_move_at_point(id, 12.0, 100.0)), "#t to #sub, inside .menu");
    assert!(cascades(&mut engine, &|e| e.mouse_move_at_point(id, 12.0, 140.0)), "onto #c: .menu loses it");
    assert!(!cascades(&mut engine, &|e| e.mouse_leave(id)), "off #c, which no :hover rule names");
    assert!(cascades(&mut engine, &|e| e.mouse_move_at_point(id, 12.0, 20.0)), "onto #b");
    // A press restyles only where an `:active` compound can match.
    assert!(!cascades(&mut engine, &|e| { e.mouse_down_at_point(id, 12.0, 20.0); }), "press on #b");
    assert!(!cascades(&mut engine, &|e| { e.click_at_point(id, 12.0, 20.0); }), "release on #b");
    assert!(cascades(&mut engine, &|e| { e.mouse_down_at_point(id, 12.0, 140.0); }), "press on #c");
    assert!(cascades(&mut engine, &|e| { e.click_at_point(id, 12.0, 140.0); }), "release on #c");

    // `:hover` inside `:not()`: the compound around it is what can
    // flip (S22: before, every change counted).
    engine
        .load_html(
            id,
            concat!(
                r#"<html><head><style>body { margin: 0 } div { height: 40px } "#,
                r#"#b:not(:hover) { width: 300px }</style></head><body>"#,
                r#"<div id="b">b</div><div id="t">t</div><div id="c">c</div></body></html>"#,
            ),
        )
        .expect("load_html");
    assert!(!cascades(&mut engine, &|e| e.mouse_move_at_point(id, 12.0, 60.0)), "onto #t: #b:not(:hover) cannot flip");
    assert!(cascades(&mut engine, &|e| e.mouse_move_at_point(id, 12.0, 20.0)), "onto #b");
    assert!(cascades(&mut engine, &|e| e.mouse_move_at_point(id, 12.0, 100.0)), "#b to #c");

    // `:hover` where the compounds cannot show it (`:has()`): every
    // change counts.
    engine
        .load_html(
            id,
            concat!(
                r#"<html><head><style>body { margin: 0 } div { height: 40px } "#,
                r#"#b:has(:hover) { width: 300px }</style></head><body>"#,
                r#"<div id="b">b</div><div id="t">t</div><div id="c">c</div></body></html>"#,
            ),
        )
        .expect("load_html");
    assert!(cascades(&mut engine, &|e| e.mouse_move_at_point(id, 12.0, 60.0)), "onto #t");
    assert!(cascades(&mut engine, &|e| e.mouse_move_at_point(id, 12.0, 100.0)), "#t to #c");

    // No sheet names `:hover`: no move restyles.
    engine.load_html(id, HOVER_PAGE).expect("load_html");
    assert!(!cascades(&mut engine, &|e| e.mouse_move_at_point(id, 12.0, 20.0)), "a page with no :hover rule");
}

// `:active` was false for every element too, so a press showed nothing.
// It matches the element pressed and the elements above it from the
// press to the release, wherever the pointer goes in between, while
// `:hover` goes on following the pointer. The page is
// tools/parity_oracle/css_hover_page.html and every expected line is
// what the oracle's Chrome measured for the same step
// (tools/parity_oracle/css_hover_log.mjs).
#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn css_active_holds_from_the_press_to_the_release() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    engine
        .load_html(
            id,
            concat!(
                r#"<html><head><style>"#,
                r#"body { margin: 0 } div { width: 400px; height: 40px } #a { height: auto }"#,
                r#"#b:hover { width: 300px } #b:hover + #c { width: 200px }"#,
                r#".menu:hover .sub { width: 100px } #c:not(:hover) { margin-left: 5px }"#,
                r#"#b:active { width: 310px } #b:active + #c { width: 210px }"#,
                r#".menu:active .sub { width: 110px }"#,
                r#"</style></head><body>"#,
                r#"<div id="b">b</div><div id="c">c</div>"#,
                r#"<div id="a" class="menu"><div id="t">t</div><div id="sub" class="sub">sub</div></div>"#,
                r#"</body></html>"#,
            ),
        )
        .expect("load_html");
    let read = "['b', 'c', 'sub'].map(function (i) { \
                  var r = document.getElementById(i).getBoundingClientRect(); \
                  return r.width + '@' + r.left; }).join(' ')";

    engine.mouse_move_at_point(id, 12.0, 20.0);
    assert_eq!(js(&mut engine, id, read), js_string("300@0 200@5 400@0"), "over #b");
    engine.mouse_down_at_point(id, 12.0, 20.0);
    assert_eq!(js(&mut engine, id, read), js_string("310@0 210@5 400@0"), "press on #b");
    engine.mouse_move_at_point(id, 12.0, 60.0);
    assert_eq!(js(&mut engine, id, read), js_string("310@0 210@0 400@0"), "held, over #c");
    engine.mouse_move_at_point(id, 12.0, 20.0);
    assert_eq!(js(&mut engine, id, read), js_string("310@0 210@5 400@0"), "held, back over #b");
    engine.mouse_move_at_point(id, 12.0, 60.0);
    engine.click_at_point(id, 12.0, 60.0);
    assert_eq!(js(&mut engine, id, read), js_string("400@0 400@0 400@0"), "released over #c");

    engine.mouse_move_at_point(id, 12.0, 100.0);
    assert_eq!(js(&mut engine, id, read), js_string("400@0 400@5 100@0"), "over #t");
    engine.mouse_down_at_point(id, 12.0, 100.0);
    assert_eq!(js(&mut engine, id, read), js_string("400@0 400@5 110@0"), "press on #t, inside .menu");
    engine.click_at_point(id, 12.0, 100.0);
    assert_eq!(js(&mut engine, id, read), js_string("400@0 400@5 100@0"), "released on #t");
}

// A cancelled `pointerdown` stops the `mousemove`s of that press, not
// the boundary events (Pointer Events §11.3). A move writes to the DOM
// like any other listener: the layout follows before the call returns.
#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_hover_listener_changes_the_page() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    engine.load_html(id, HOVER_PAGE).expect("load_html");
    js(
        &mut engine,
        id,
        "window.log = []; \
         var o = document.getElementById('o'); \
         o.addEventListener('mouseenter', function () { o.style.height = '400px'; }); \
         o.addEventListener('mouseleave', function () { o.style.height = '100px'; }); \
         document.getElementById('a').addEventListener('pointerdown', function (e) { e.preventDefault(); }); \
         ['mousemove', 'pointermove', 'mouseover'].forEach(function (t) { \
           document.addEventListener(t, function (e) { log.push(t + ':' + e.target.id); }); });",
    );
    // #o is 50..150; hovering it opens it to 50..450, leaving closes it.
    engine.mouse_move_at_point(id, 12.0, 120.0);
    engine.mouse_move_at_point(id, 12.0, 300.0);
    assert_eq!(js(&mut engine, id, "log[log.length - 1]"), js_string("mousemove:o"));
    engine.mouse_move_at_point(id, 12.0, 20.0);
    engine.mouse_move_at_point(id, 12.0, 300.0);
    assert_eq!(js(&mut engine, id, "log[log.length - 1]"), js_string("mousemove:tall"));

    js(&mut engine, id, "log.length = 0");
    engine.mouse_move_at_point(id, 12.0, 20.0);
    js(&mut engine, id, "log.length = 0");
    engine.mouse_down_at_point(id, 12.0, 20.0);
    engine.mouse_move_at_point(id, 12.0, 30.0);
    engine.mouse_move_at_point(id, 12.0, 300.0);
    assert_eq!(
        js(&mut engine, id, "log.join(' ')"),
        js_string("pointermove:a mouseover:tall pointermove:tall")
    );
    engine.click_at_point(id, 12.0, 300.0);
    js(&mut engine, id, "log.length = 0");
    engine.mouse_move_at_point(id, 12.0, 310.0);
    assert_eq!(js(&mut engine, id, "log.join(' ')"), js_string("pointermove:tall mousemove:tall"));

    // The pointer leaves the view from inside #i: everything it was
    // over is left, toward nothing; coming back enters it all again.
    js(
        &mut engine,
        id,
        "log.length = 0; \
         ['mouseout', 'mouseleave', 'mouseenter'].forEach(function (t) { \
           document.addEventListener(t, function (e) { \
             log.push(t + ':' + (e.target.id || e.target.nodeName) + ':' + e.relatedTarget); }, true); });",
    );
    engine.mouse_move_at_point(id, 12.0, 70.0);
    js(&mut engine, id, "log.length = 0");
    engine.mouse_leave(id);
    assert_eq!(
        js(&mut engine, id, "log.join(' ')"),
        js_string("mouseout:i:null mouseleave:i:null mouseleave:o:null mouseleave:BODY:null mouseleave:HTML:null")
    );
    js(&mut engine, id, "log.length = 0");
    engine.mouse_leave(id);
    assert_eq!(js(&mut engine, id, "log.join(' ')"), js_string(""));
    engine.mouse_move_at_point(id, 12.0, 70.0);
    assert_eq!(
        js(&mut engine, id, "log.join(' ')"),
        js_string(
            "mouseover:i mouseenter:HTML:null mouseenter:BODY:null mouseenter:o:null mouseenter:i:null \
             pointermove:i mousemove:i"
        )
    );
}

// weather.com's drawer and yahoo's More menu (Pollux, 2026-10-04): the
// click was dispatched, nothing threw, and the page did not react. A
// press and release in Chrome is pointerdown, mousedown, pointerup,
// mouseup, click, the click being a PointerEvent; here it was three
// MouseEvents with `detail` 0 and no `which`, so a listener on
// `pointerdown`, or one that asks for `which === 1` or a click count,
// never ran.

const POINTER_PAGE: &str = concat!(
    r#"<html><body style="margin:0">"#,
    r#"<div id="b" style="height:50px">press</div>"#,
    r#"<div id="p" style="height:50px">no compatibility mouse events</div>"#,
    r#"<div id="tall" style="height:3000px"></div>"#,
    r#"</body></html>"#,
);

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_click_is_the_full_pointer_and_mouse_sequence() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    engine.load_html(id, POINTER_PAGE).expect("load_html");
    js(
        &mut engine,
        id,
        "window.log = []; window.where = []; window.delegated = 0; \
         ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click'].forEach(function (t) { \
           document.addEventListener(t, function (e) { \
             log.push([e.type, e.target.id, e.button, e.buttons, e.which, e.detail, e.isTrusted, e.bubbles, \
                       e.composed, e instanceof PointerEvent, e.pointerType, e.pointerId].join(':')); \
             where.push([e.clientY, e.pageY, e.offsetX, e.offsetY].join(':')); }); }); \
         window.addEventListener('click', function (e) { \
           if (e.button === 0 && e.which === 1 && e.detail === 1) delegated++; }, true); \
         document.getElementById('p').addEventListener('pointerdown', function (e) { e.preventDefault(); });",
    );

    assert!(engine.mouse_down_at_point(id, 12.0, 20.0));
    engine.click_at_point(id, 12.0, 20.0);
    assert_eq!(
        js(&mut engine, id, "log.join(' ')"),
        js_string(concat!(
            "pointerdown:b:0:1:1:0:true:true:true:true:mouse:1 ",
            "mousedown:b:0:1:1:1:true:true:true:false:: ",
            "pointerup:b:0:0:1:0:true:true:true:true:mouse:1 ",
            "mouseup:b:0:0:1:1:true:true:true:false:: ",
            "click:b:0:0:1:1:true:true:true:true:mouse:1"
        ))
    );
    assert_eq!(js(&mut engine, id, "String(delegated)"), js_string("1"));

    // A cancelled pointerdown stops the compatibility mouse events of
    // that press (Pointer Events §11.3); the click still fires.
    js(&mut engine, id, "log.length = 0");
    engine.mouse_down_at_point(id, 12.0, 70.0);
    engine.click_at_point(id, 12.0, 70.0);
    assert_eq!(
        js(&mut engine, id, "log.map(function (l) { return l.split(':')[0]; }).join(' ')"),
        js_string("pointerdown pointerup click")
    );
    // The next press is a new one.
    js(&mut engine, id, "log.length = 0");
    engine.mouse_down_at_point(id, 12.0, 20.0);
    engine.click_at_point(id, 12.0, 20.0);
    assert_eq!(
        js(&mut engine, id, "log.map(function (l) { return l.split(':')[0]; }).join(' ')"),
        js_string("pointerdown mousedown pointerup mouseup click")
    );

    // On a scrolled page: client is the viewport, page is the document,
    // offset is from the target's own box (#tall starts at 100).
    js(&mut engine, id, "window.scrollTo(0, 150); where.length = 0");
    assert_eq!(engine.views[&id].scroll_offset.1, 150.0, "precondition: the view scrolled");
    engine.click_at_point(id, 12.0, 20.0);
    assert_eq!(js(&mut engine, id, "where[where.length - 1]"), js_string("20:170:12:70"));
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_click_reaches_the_pages_listeners_in_order() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    engine
        .load_html(
            id,
            r#"<html><body style="margin:0"><div id="b" style="height:50px">press</div></body></html>"#,
        )
        .expect("load_html");
    js(
        &mut engine,
        id,
        "window.log = []; ['mousedown', 'mouseup', 'click'].forEach(function (t) { \
         document.body.addEventListener(t, function (e) { \
         log.push([e.type, e.target.id, e.clientX, e.clientY, e.button, e.isTrusted, e instanceof MouseEvent].join(':')); }); });",
    );

    assert!(engine.mouse_down_at_point(id, 12.0, 20.0));
    let outcome = engine.click_at_point(id, 12.0, 20.0);
    assert_eq!(outcome.navigate, None);

    // The text run is hit, but the target is its element (as in Chrome),
    // and the events bubble to body.
    assert_eq!(
        js(&mut engine, id, "log.join(' ')"),
        format!(
            "{:?}",
            rustkit_js::JsValue::String(
                "mousedown:b:12:20:0:true:true mouseup:b:12:20:0:true:true click:b:12:20:0:true:true"
                    .into()
            )
        )
    );
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn prevent_default_on_click_cancels_the_link_and_only_then() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    let html = r#"<html><body style="margin:0"><a id="a" href="https://example.com/x" style="display:block;height:40px">go</a></body></html>"#;
    engine.load_html(id, html).expect("load_html");

    // No listener: the link is followed.
    assert_eq!(
        engine.click_at_point(id, 5.0, 10.0).navigate.as_deref(),
        Some("https://example.com/x")
    );

    // A listener that cancels the click keeps the page where it is.
    js(
        &mut engine,
        id,
        "document.getElementById('a').addEventListener('click', function (e) { e.preventDefault(); });",
    );
    assert_eq!(engine.click_at_point(id, 5.0, 10.0).navigate, None);
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn what_a_click_listener_writes_is_laid_out_before_the_default_action() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    engine
        .load_html(
            id,
            r#"<html><body style="margin:0"><div id="menu" style="height:40px">menu</div></body></html>"#,
        )
        .expect("load_html");
    // A disclosure control: clicking it adds a link below it.
    js(
        &mut engine,
        id,
        "document.getElementById('menu').addEventListener('click', function () { \
         var a = document.createElement('a'); a.setAttribute('href', 'https://example.com/opened'); \
         a.style.display = 'block'; a.style.height = '40px'; a.textContent = 'opened'; \
         document.body.appendChild(a); });",
    );
    assert_eq!(engine.link_at_point(id, 5.0, 60.0), None, "precondition: nothing below the menu");

    engine.click_at_point(id, 5.0, 10.0);

    assert_eq!(
        engine.link_at_point(id, 5.0, 60.0).as_deref(),
        Some("https://example.com/opened"),
        "the listener's new element must be in the layout the next click hits"
    );
}


// The owner's live testing, continued: a click on a plain <button> was
// delivered to the button's PARENT, so a listener on the button never
// ran. The box builder returns early for the leaf boxes (a text-only
// button, an image, an inline svg) and did not record their DOM node;
// the hit test then answered with the nearest ancestor that had one.

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_click_on_a_button_an_image_or_an_svg_targets_that_element() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    let html = concat!(
        r#"<html><body style="margin:0">"#,
        r#"<div style="height:40px;overflow:hidden"><button id="b">press</button></div>"#,
        r#"<div style="height:40px;overflow:hidden"><img id="i" width="40" height="30" alt=""></div>"#,
        r#"<div style="height:40px;overflow:hidden"><svg id="s" width="40" height="30">"#,
        r#"<rect width="40" height="30"></rect></svg></div>"#,
        r#"</body></html>"#,
    );
    engine.load_html(id, html).expect("load_html");
    js(
        &mut engine,
        id,
        "window.own = []; window.seen = []; ['b', 'i', 's'].forEach(function (k) { \
         document.getElementById(k).addEventListener('click', function () { own.push(k); }); }); \
         document.addEventListener('click', function (e) { seen.push(e.target.id || e.target.localName); });",
    );

    for row in 0..3 {
        engine.click_at_point(id, 12.0, 40.0 * row as f32 + 12.0);
    }

    assert_eq!(
        js(&mut engine, id, "seen.join(',') + ' | ' + own.join(',')"),
        // SVG2: the click on the svg lands on the rect in it, as in
        // Chrome, and reaches the svg's own listener by bubbling.
        format!("{:?}", rustkit_js::JsValue::String("b,i,rect | b,i,s".into())),
        "each click's target is the element under it, and that element's own listener runs"
    );
}

// The owner's live testing, continued: a control wired with an `onclick="..."`
// attribute did nothing. Dispatch looked up the `onclick` PROPERTY only;
// the attribute's text was never compiled into a handler.

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_click_runs_an_onclick_attribute_and_lays_out_what_it_wrote() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    let html = r#"<html><body style="margin:0"><div id="menu" style="height:40px" onclick="var a = document.createElement('a'); a.setAttribute('href', 'https://example.com/' + this.id + '-' + event.type); a.style.display = 'block'; a.style.height = '40px'; a.textContent = 'opened'; document.body.appendChild(a);">menu</div></body></html>"#;
    engine.load_html(id, html).expect("load_html");
    assert_eq!(engine.link_at_point(id, 5.0, 60.0), None, "precondition: nothing below the menu");

    engine.click_at_point(id, 5.0, 10.0);

    assert_eq!(
        engine.link_at_point(id, 5.0, 60.0).as_deref(),
        Some("https://example.com/menu-click"),
        "the attribute's handler must run with `this` and `event`, and its writes must be laid out"
    );
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn an_onclick_attribute_that_returns_false_cancels_the_link() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    let html = r#"<html><body style="margin:0"><a href="https://example.com/x" style="display:block;height:40px" onclick="return false">stay</a><a href="https://example.com/y" style="display:block;height:40px" onclick="window.seen = 1">go</a></body></html>"#;
    engine.load_html(id, html).expect("load_html");

    assert_eq!(engine.click_at_point(id, 5.0, 10.0).navigate, None);
    // A handler that returns nothing leaves the default action alone.
    assert_eq!(
        engine.click_at_point(id, 5.0, 50.0).navigate.as_deref(),
        Some("https://example.com/y")
    );
}

// The owner's live testing, continued: a click on a checkbox did not check
// it, a radio button did not take over its group, and a click on a
// <label> did nothing to its control. The click was dispatched and that
// was all: nothing ran the element's activation behaviour (HTML
// §4.10.5.1.15, §4.10.5.1.16, §4.10.4), and the box builder painted a
// control from its `checked` ATTRIBUTE, which a click never changes.

/// Checkedness of every checkbox and radio box in the layout, in tree
/// order: what paint draws.
fn painted_checks(b: &LayoutBox, out: &mut Vec<bool>) {
    match &b.box_type {
        BoxType::FormControl(rustkit_layout::FormControlType::Checkbox { checked })
        | BoxType::FormControl(rustkit_layout::FormControlType::Radio { checked, .. }) => {
            out.push(*checked)
        }
        _ => {}
    }
    for c in &b.children {
        painted_checks(c, out);
    }
}

const ACTIVATION_PAGE: &str = concat!(
    r#"<html><head><style>a { display: none } input:checked + a { display: block; height: 40px }</style></head>"#,
    r#"<body style="margin:0">"#,
    r#"<div style="height:40px;overflow:hidden"><input id="c" type="checkbox" style="display:block;width:30px;height:30px;margin:0"></div>"#,
    r#"<div style="height:40px;overflow:hidden"><input id="no" type="checkbox" style="display:block;width:30px;height:30px;margin:0"></div>"#,
    r#"<div style="height:40px;overflow:hidden"><input id="r1" type="radio" name="g" checked style="display:block;width:30px;height:30px;margin:0"></div>"#,
    r#"<div style="height:40px;overflow:hidden"><input id="r2" type="radio" name="g" style="display:block;width:30px;height:30px;margin:0"></div>"#,
    r#"<div style="height:40px;overflow:hidden"><label id="l" for="t" style="display:block;height:40px">label</label></div>"#,
    r#"<div style="height:40px;overflow:hidden"><input id="t" type="checkbox" style="display:block;width:30px;height:30px;margin:0"></div>"#,
    r#"<div><input id="s" type="checkbox" style="display:block;width:30px;height:30px;margin:0">"#,
    r#"<a href="https://example.com/shown">shown</a></div>"#,
    r#"</body></html>"#,
);

fn activation_page() -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    engine.load_html(id, ACTIVATION_PAGE).expect("load_html");
    js(
        &mut engine,
        id,
        "window.log = []; var $ = function (i) { return document.getElementById(i); }; \
         $('c').addEventListener('click', function () { log.push('click:' + $('c').checked); }); \
         $('c').addEventListener('input', function (e) { log.push('input:' + e.bubbles); }); \
         $('c').addEventListener('change', function (e) { log.push('change:' + $('c').checked + ':' + e.bubbles); }); \
         $('no').addEventListener('click', function (e) { log.push('no:' + $('no').checked); e.preventDefault(); }); \
         $('no').addEventListener('change', function () { log.push('no-change'); }); \
         $('r1').addEventListener('change', function () { log.push('r1-change'); }); \
         $('r2').addEventListener('change', function () { log.push('r2-change'); }); \
         $('t').addEventListener('click', function (e) { log.push('t-click:' + e.target.id); });",
    );
    (engine, id)
}

fn js_string(s: &str) -> String {
    format!("{:?}", rustkit_js::JsValue::String(s.into()))
}

fn painted(engine: &Engine, id: EngineViewId) -> Vec<bool> {
    let mut out = Vec::new();
    painted_checks(engine.views[&id].layout.as_ref().expect("layout"), &mut out);
    out
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_click_checks_a_checkbox_and_a_radio_and_fires_input_and_change() {
    let (mut engine, id) = activation_page();
    // c, no, r1, r2, t, s
    assert_eq!(painted(&engine, id), [false, false, true, false, false, false]);

    // The checkbox is already checked when its click listeners run, and
    // input then change follow the click.
    engine.click_at_point(id, 8.0, 10.0);
    assert_eq!(
        js(&mut engine, id, "log.join(' ') + ' | ' + $('c').checked + ' ' + $('c').hasAttribute('checked')"),
        js_string("click:true input:true change:true:true | true false")
    );
    assert_eq!(painted(&engine, id), [true, false, true, false, false, false]);

    // A cancelled click puts the checkbox back, with no change event.
    js(&mut engine, id, "log.length = 0");
    engine.click_at_point(id, 8.0, 50.0);
    assert_eq!(
        js(&mut engine, id, "log.join(' ') + ' | ' + $('no').checked"),
        js_string("no:true | false")
    );
    assert_eq!(painted(&engine, id), [true, false, true, false, false, false]);

    // A radio button takes over its group; only it gets the change.
    js(&mut engine, id, "log.length = 0");
    engine.click_at_point(id, 8.0, 130.0);
    assert_eq!(
        js(&mut engine, id, "log.join(' ') + ' | ' + $('r1').checked + ' ' + $('r2').checked"),
        js_string("r2-change | false true")
    );
    assert_eq!(painted(&engine, id), [true, false, false, true, false, false]);
    // Clicking the checked radio again changes nothing.
    js(&mut engine, id, "log.length = 0");
    engine.click_at_point(id, 8.0, 130.0);
    assert_eq!(js(&mut engine, id, "log.join(' ') + ' | ' + $('r2').checked"), js_string(" | true"));

    // A second click unchecks the checkbox.
    engine.click_at_point(id, 8.0, 10.0);
    assert_eq!(js(&mut engine, id, "$('c').checked"), "Boolean(false)");
    assert_eq!(painted(&engine, id), [false, false, false, true, false, false]);
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_click_on_a_label_clicks_its_control() {
    let (mut engine, id) = activation_page();
    engine.click_at_point(id, 8.0, 180.0);
    assert_eq!(
        js(&mut engine, id, "log.join(' ') + ' | ' + $('t').checked"),
        js_string("t-click:t | true")
    );
    assert_eq!(painted(&engine, id), [false, false, true, false, true, false]);
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn checked_styles_follow_a_click() {
    let (mut engine, id) = activation_page();
    assert_eq!(engine.link_at_point(id, 8.0, 285.0), None, "precondition: the link is display:none");
    engine.click_at_point(id, 8.0, 250.0);
    assert_eq!(
        engine.link_at_point(id, 8.0, 285.0).as_deref(),
        Some("https://example.com/shown"),
        "`input:checked + a` must match once the click has checked the box"
    );
    // Script setting it back is styled and painted too.
    js(&mut engine, id, "$('s').checked = false");
    assert_eq!(engine.link_at_point(id, 8.0, 285.0), None);
    assert_eq!(painted(&engine, id), [false, false, true, false, false, false]);
}

// `matches(':checked')`, `closest` and `querySelector[All]` read the
// `checked` attribute, so after a click or `input.checked = ...` script
// was told the opposite of what the page painted (the usual
// `form.querySelector('input[name=x]:checked')` returned the default
// choice). They read the same live checkedness as the cascade.
#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn script_queries_read_live_checkedness() {
    let (mut engine, id) = activation_page();
    let checked = "Array.prototype.map.call(document.querySelectorAll('input:checked'), \
                   function (e) { return e.id; }).join(',')";
    assert_eq!(js(&mut engine, id, checked), js_string("r1"), "precondition: the attribute");

    // The user checks the box and picks the other radio button.
    engine.click_at_point(id, 8.0, 10.0);
    engine.click_at_point(id, 8.0, 130.0);
    assert_eq!(js(&mut engine, id, checked), js_string("c,r2"));
    assert_eq!(
        js(
            &mut engine,
            id,
            "[$('c').matches(':checked'), $('r1').matches(':checked'), $('r2').matches('input:checked'), \
             $('r2').closest(':checked') === $('r2'), \
             document.querySelector('input[name=g]:checked').id].join('|')"
        ),
        js_string("true|false|true|true|r2")
    );

    // Script's own writes, and `:checked` left of a sibling combinator.
    assert_eq!(js(&mut engine, id, "String(document.querySelector('input:checked + a'))"), js_string("null"));
    assert_eq!(
        js(
            &mut engine,
            id,
            "$('s').checked = true; $('c').checked = false; \
             [document.querySelector('input:checked + a') !== null, $('c').matches(':checked'), \
              $('c').matches(':not(:checked)')].join('|')"
        ),
        js_string("true|false|true")
    );
    assert_eq!(js(&mut engine, id, checked), js_string("r2,s"));
}

// The owner's live testing, continued: a link to a place in the same page
// (`href="#id"`) loaded the page again from the top, and a
// `javascript:` link did nothing. A URL that differs from the
// document's only in its fragment is a navigation inside the document
// (HTML §7.4.2.3.3): scroll to the element, change the URL, fire
// `hashchange`, load nothing. A `javascript:` URL runs its script
// (§7.4.2.3.2).

const FRAGMENT_PAGE: &str = concat!(
    r#"<html><body style="margin:0">"#,
    r##"<a href="#target" style="display:block;height:40px">jump</a>"##,
    r##"<a href="#missing" style="display:block;height:40px">nowhere</a>"##,
    r##"<a id="no" href="#target" style="display:block;height:40px">cancelled</a>"##,
    r#"<a href="javascript:window.ran = (window.ran || 0) + 1; document.getElementById('gone').remove()" style="display:block;height:40px">run</a>"#,
    r#"<a id="gone" href="https://example.com/gone" style="display:block;height:40px">gone</a>"#,
    r#"<a href="/page?q=1" style="display:block;height:40px">same page, no fragment</a>"#,
    r#"<div style="height:2000px"></div>"#,
    r#"<div id="target" style="height:40px">here</div>"#,
    r#"<div style="height:2000px"></div>"#,
    r#"</body></html>"#,
);

fn fragment_page() -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    engine.load_html(id, FRAGMENT_PAGE).expect("load_html");
    let url = Url::parse("https://example.com/page?q=1").unwrap();
    let view = engine.views.get_mut(&id).expect("view");
    view.live_bindings().expect("bindings").set_location(&url).expect("location");
    view.url = Some(url);
    js(
        &mut engine,
        id,
        "window.log = []; \
         document.getElementById('no').addEventListener('click', function (e) { e.preventDefault(); }); \
         window.addEventListener('hashchange', function (e) { \
         log.push(e.oldURL.split('/').pop() + '>' + e.newURL.split('/').pop()); });",
    );
    (engine, id)
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_click_on_a_fragment_link_scrolls_to_its_target_and_loads_nothing() {
    let (mut engine, id) = fragment_page();

    let outcome = click_row(&mut engine, id, 0);
    assert_eq!(outcome.navigate, None, "a fragment of this document is not a load");
    // Six 40px links and the 2000px spacer sit above the target.
    assert_eq!(engine.get_scroll_offset(id).unwrap(), (0.0, 2240.0));
    assert_eq!(
        engine.get_url(id).map(|u| u.to_string()).as_deref(),
        Some("https://example.com/page?q=1#target")
    );
    assert_eq!(
        js(&mut engine, id, "log.join(' ') + ' | ' + location.hash + ' ' + history.length"),
        js_string("page?q=1>page?q=1#target | #target 2")
    );

    // No element has the id: the URL changes, the page stays where it is.
    engine.set_scroll_offset(id, 0.0, 0.0).unwrap();
    js(&mut engine, id, "log.length = 0");
    let outcome = click_row(&mut engine, id, 1);
    assert_eq!(outcome.navigate, None);
    assert_eq!(engine.get_scroll_offset(id).unwrap(), (0.0, 0.0));
    assert_eq!(
        js(&mut engine, id, "log.join(' ') + ' | ' + location.hash"),
        js_string("page?q=1#target>page?q=1#missing | #missing")
    );

    // A cancelled click goes nowhere.
    js(&mut engine, id, "log.length = 0");
    let outcome = click_row(&mut engine, id, 2);
    assert_eq!(outcome.navigate, None);
    assert_eq!(engine.get_scroll_offset(id).unwrap(), (0.0, 0.0));
    assert_eq!(js(&mut engine, id, "log.join(' ') + ' | ' + location.hash"), js_string(" | #missing"));

    // The same page without a fragment is still a load.
    let outcome = click_row(&mut engine, id, 5);
    assert_eq!(outcome.navigate.as_deref(), Some("https://example.com/page?q=1"));
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_click_on_a_javascript_link_runs_its_script() {
    let (mut engine, id) = fragment_page();
    assert_eq!(
        engine.link_at_point(id, 12.0, 172.0).as_deref(),
        Some("https://example.com/gone"),
        "precondition: the link the script removes is in row 4"
    );

    let outcome = click_row(&mut engine, id, 3);
    assert_eq!(outcome.navigate, None);
    assert_eq!(js(&mut engine, id, "String(window.ran)"), js_string("1"));
    // What the script wrote to the DOM is laid out.
    assert_eq!(
        engine.link_at_point(id, 12.0, 172.0).as_deref(),
        Some("https://example.com/page?q=1")
    );

    // A cancelled click does not run it.
    js(
        &mut engine,
        id,
        "document.addEventListener('click', function (e) { e.preventDefault(); })",
    );
    click_row(&mut engine, id, 3);
    assert_eq!(js(&mut engine, id, "String(window.ran)"), js_string("1"));
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_fragment_jump_is_a_scroll_the_page_sees() {
    let (mut engine, id) = fragment_page();
    js(
        &mut engine,
        id,
        "window.scrolls = []; window.addEventListener('scroll', function () { scrolls.push(window.scrollY); });",
    );
    // `scroll` comes from a timer, as for any scroll script asks for.
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let settle = |engine: &mut Engine| {
        for _ in 0..5 {
            rt.block_on(engine.pump_live(id, 16));
        }
    };
    click_row(&mut engine, id, 0);
    settle(&mut engine);
    assert_eq!(
        js(&mut engine, id, "window.scrollY + ' | ' + scrolls.join()"),
        js_string("2240 | 2240"),
        "script reads the new offset and hears one `scroll`"
    );
    // A fragment with no target moves nothing, so no `scroll`.
    engine.execute_script(id, "window.scrollTo(0, 0)").unwrap();
    settle(&mut engine);
    js(&mut engine, id, "scrolls.length = 0");
    click_row(&mut engine, id, 1);
    settle(&mut engine);
    assert_eq!(js(&mut engine, id, "window.scrollY + ' | ' + scrolls.join()"), js_string("0 | "));
}

// The owner's live testing, continued: a click on a form's submit button did
// nothing. Only Enter in a focused field submitted, and that path fires
// no `submit` event. A click on a submit button is the form's
// activation (HTML §4.10.21.3): validate, fire `submit`, and unless a
// listener cancels it, navigate with the form's data and the button's.

const SUBMIT_PAGE: &str = concat!(
    r#"<html><body style="margin:0"><form id="f" action="/search">"#,
    r#"<div style="height:40px;overflow:hidden"><input id="q" name="q" value="rust"></div>"#,
    r#"<div style="height:40px;overflow:hidden"><input id="box" type="checkbox" name="box" value="on" style="display:block;width:30px;height:30px;margin:0"></div>"#,
    r#"<div style="height:40px;overflow:hidden"><button id="go" name="via" value="button">Go</button></div>"#,
    r#"<div style="height:40px;overflow:hidden"><input id="alt" type="submit" name="via" value="input"></div>"#,
    r#"<div style="height:40px;overflow:hidden"><button id="plain" type="button">Plain</button></div>"#,
    r#"<div style="height:40px;overflow:hidden"><button id="reset" type="reset">Reset</button></div>"#,
    r#"</form></body></html>"#,
);

/// The page above with a document URL. Each control is alone in a 40px
/// row, so `click_row(n)` clicks the nth control.
fn submit_page() -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    engine.load_html(id, SUBMIT_PAGE).expect("load_html");
    engine.views.get_mut(&id).expect("view").url = Some(Url::parse("https://example.com/page").unwrap());
    js(
        &mut engine,
        id,
        "window.log = []; var $ = function (i) { return document.getElementById(i); }; \
         document.addEventListener('click', function (e) { log.push('click:' + e.target.id); }); \
         $('f').addEventListener('submit', function (e) { \
         log.push('submit:' + (e.submitter && e.submitter.id) + ':' + e.cancelable); \
         if (window.block) e.preventDefault(); });",
    );
    (engine, id)
}

fn click_row(engine: &mut Engine, id: EngineViewId, row: usize) -> ClickOutcome {
    engine.click_at_point(id, 12.0, 40.0 * row as f32 + 12.0)
}

// The owner's hand tests H14 and H16: a navigation the page starts itself
// went nowhere in the live app. The engine does not navigate; it hands
// the URL to whoever asks (`take_script_navigation`), once.
#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_navigation_script_starts_is_handed_to_the_embedder() {
    let (mut engine, id) = submit_page();
    let doc = Url::parse("https://example.com/page").unwrap();
    engine.views.get(&id).unwrap().live_bindings().unwrap().set_location(&doc).unwrap();
    assert_eq!(engine.take_script_navigation(id), None);

    // A submit button clicked by script, as a timer or a handler would.
    js(&mut engine, id, "$('go').click()");
    assert_eq!(js(&mut engine, id, "log.join(' ')"), js_string("click:go submit:go:true"));
    assert_eq!(
        engine.take_script_navigation(id).as_deref(),
        Some("https://example.com/search?q=rust&via=button")
    );
    assert_eq!(engine.take_script_navigation(id), None, "taken once");

    // requestSubmit() fires `submit`; submit() does not, and sends no
    // button's pair.
    js(&mut engine, id, "log.length = 0; $('f').requestSubmit()");
    assert_eq!(js(&mut engine, id, "log.join(' ')"), js_string("submit:null:true"));
    assert_eq!(engine.take_script_navigation(id).as_deref(), Some("https://example.com/search?q=rust"));
    js(&mut engine, id, "log.length = 0; $('f').submit()");
    assert_eq!(js(&mut engine, id, "log.join(' ')"), js_string(""));
    assert_eq!(engine.take_script_navigation(id).as_deref(), Some("https://example.com/search?q=rust"));

    // A cancelled submit asks for nothing.
    js(&mut engine, id, "window.block = true; $('go').click()");
    assert_eq!(engine.take_script_navigation(id), None);
    js(&mut engine, id, "window.block = false");

    // A URL script assigned.
    js(&mut engine, id, "location.href = '/next?x=1'");
    assert_eq!(engine.take_script_navigation(id).as_deref(), Some("https://example.com/next?x=1"));

    // The user's own click on the button is the click's outcome, not a
    // second navigation waiting for the next turn.
    let outcome = click_row(&mut engine, id, 2);
    assert_eq!(
        outcome.navigate.as_deref(),
        Some("https://example.com/search?q=rust&via=button")
    );
    assert_eq!(engine.take_script_navigation(id), None);

    // A click listener that assigns a URL and does not cancel: the
    // click's default action is the later navigation, and the only one.
    js(&mut engine, id, "$('go').addEventListener('click', function () { location.href = '/from-listener'; })");
    let outcome = click_row(&mut engine, id, 2);
    assert_eq!(
        outcome.navigate.as_deref(),
        Some("https://example.com/search?q=rust&via=button")
    );
    assert_eq!(engine.take_script_navigation(id), None);
    // The same listener on a click that submits nothing: its URL stands.
    js(&mut engine, id, "window.block = true");
    let outcome = click_row(&mut engine, id, 2);
    assert_eq!(outcome.navigate, None);
    assert_eq!(
        engine.take_script_navigation(id).as_deref(),
        Some("https://example.com/from-listener")
    );
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_click_on_a_submit_button_submits_its_form() {
    let (mut engine, id) = submit_page();

    // The button's own name and value go with the form's data.
    let outcome = click_row(&mut engine, id, 2);
    assert_eq!(js(&mut engine, id, "log.join(' ')"), js_string("click:go submit:go:true"));
    assert_eq!(
        outcome.navigate.as_deref(),
        Some("https://example.com/search?q=rust&via=button")
    );

    // An <input type=submit> the same; the other button's pair stays out.
    js(&mut engine, id, "log.length = 0");
    let outcome = click_row(&mut engine, id, 3);
    assert_eq!(js(&mut engine, id, "log.join(' ')"), js_string("click:alt submit:alt:true"));
    assert_eq!(
        outcome.navigate.as_deref(),
        Some("https://example.com/search?q=rust&via=input")
    );

    // A checkbox the user checked is submitted (and only then).
    click_row(&mut engine, id, 1);
    let outcome = click_row(&mut engine, id, 2);
    assert_eq!(
        outcome.navigate.as_deref(),
        Some("https://example.com/search?q=rust&box=on&via=button")
    );

    // A listener that cancels `submit` keeps the page.
    js(&mut engine, id, "log.length = 0; window.block = true");
    let outcome = click_row(&mut engine, id, 2);
    assert_eq!(js(&mut engine, id, "log.join(' ')"), js_string("click:go submit:go:true"));
    assert_eq!(outcome.navigate, None);

    // type=button submits nothing.
    js(&mut engine, id, "log.length = 0; window.block = false");
    let outcome = click_row(&mut engine, id, 4);
    assert_eq!(js(&mut engine, id, "log.join(' ')"), js_string("click:plain"));
    assert_eq!(outcome.navigate, None);
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_click_on_a_reset_button_resets_its_form() {
    let (mut engine, id) = submit_page();
    click_row(&mut engine, id, 1);
    assert_eq!(painted(&engine, id), [true]);
    js(&mut engine, id, "$('f').addEventListener('reset', function () { log.push('reset'); })");

    let outcome = click_row(&mut engine, id, 5);
    assert_eq!(outcome.navigate, None);
    assert_eq!(
        js(&mut engine, id, "log.join(' ') + ' | ' + $('box').checked"),
        js_string("click:box click:reset reset | false")
    );
    assert_eq!(painted(&engine, id), [false]);
}

// The owner's live testing, continued: the engine and the page each had a
// focus and neither knew the other's. A field script focused (a search
// shortcut, a click on a search icon) took no typing, and a field the
// user clicked into was not `document.activeElement` and heard no
// `focus`, `blur` or `change`. One focus (HTML §6.6.4 focus update
// steps), moved by the user's click before the `click` event and by
// script's `focus()`/`blur()`.

const FOCUS_PAGE: &str = concat!(
    r#"<html><body id="b" style="margin:0">"#,
    r#"<div style="height:40px;overflow:hidden"><input id="q" name="q"></div>"#,
    r#"<div style="height:40px;overflow:hidden"><input id="r" name="r" value="was"></div>"#,
    r#"<div style="height:40px;overflow:hidden"><button id="find" type="button">Find</button></div>"#,
    r#"<div style="height:40px;overflow:hidden"><input id="off" disabled></div>"#,
    r#"<div id="plain" style="height:40px">text</div>"#,
    r#"</body></html>"#,
);

fn focus_page() -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    engine.load_html(id, FOCUS_PAGE).expect("load_html");
    js(
        &mut engine,
        id,
        "window.log = []; var $ = function (i) { return document.getElementById(i); }; \
         ['focus', 'blur', 'focusin', 'focusout', 'change', 'click'].forEach(function (t) { \
         document.addEventListener(t, function (e) { log.push(t + ':' + e.target.id); }, true); }); \
         $('find').addEventListener('click', function () { $('q').focus(); });",
    );
    (engine, id)
}

fn focused_id(engine: &mut Engine, id: EngineViewId) -> String {
    let raw = engine.focused_node(id).map(|n| n.raw());
    let script = match raw {
        Some(raw) => format!("(function () {{ var a = document.activeElement; return a.id + '/' + {raw}; }})()"),
        None => "document.activeElement.id + '/none'".to_string(),
    };
    js(engine, id, &script)
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_field_script_focuses_takes_the_typing() {
    let (mut engine, id) = focus_page();
    let q = engine.views[&id].document.as_ref().unwrap().get_element_by_id("q").unwrap().id;

    // Script focuses the field; the user's keys go into it.
    js(&mut engine, id, "$('q').focus()");
    assert_eq!(engine.focused_node(id), Some(q));
    assert!(engine.handle_text_key(id, 0, "a", false, false, false));
    assert_eq!(js(&mut engine, id, "$('q').value"), js_string("a"));

    // Script blurs it; the keys are nobody's.
    js(&mut engine, id, "$('q').blur()");
    assert_eq!(engine.focused_node(id), None);
    assert!(!engine.handle_text_key(id, 0, "b", false, false, false));
    assert_eq!(js(&mut engine, id, "$('q').value"), js_string("a"));

    // A click on a button whose listener focuses the field: the field
    // has the focus when the click is over, and takes the typing.
    js(&mut engine, id, "log.length = 0");
    let outcome = engine.click_at_point(id, 12.0, 92.0);
    assert_eq!(outcome.focused.as_deref(), Some("input"));
    assert_eq!(engine.focused_node(id), Some(q));
    // The press focuses the button first, as the oracle's Chrome does
    // (CH2.E22; Chromium 143 logs exactly this).
    assert_eq!(
        js(&mut engine, id, "log.join(' ')"),
        js_string("focus:find focusin:find click:find blur:find focusout:find focus:q focusin:q")
    );
    assert!(engine.handle_text_key(id, 0, "c", false, false, false));
    assert_eq!(js(&mut engine, id, "$('q').value"), js_string("ac"));
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_click_into_a_field_is_the_pages_focus() {
    let (mut engine, id) = focus_page();

    // The click focuses the field before `click` fires.
    let outcome = engine.click_at_point(id, 12.0, 12.0);
    assert_eq!(outcome.focused.as_deref(), Some("input"));
    assert_eq!(
        js(&mut engine, id, "log.join(' ') + ' | ' + document.activeElement.id"),
        js_string("focus:q focusin:q click:q | q")
    );

    // Typing, then a click into another field: the first hears
    // `change` (the user edited it) and loses the focus.
    engine.handle_text_key(id, 0, "a", false, false, false);
    js(&mut engine, id, "log.length = 0");
    engine.click_at_point(id, 12.0, 52.0);
    assert_eq!(
        js(&mut engine, id, "log.join(' ') + ' | ' + document.activeElement.id"),
        js_string("change:q blur:q focusout:q focus:r focusin:r click:r | r")
    );

    // A click on plain content: nothing is focused, and no `change`
    // for a field nobody edited.
    js(&mut engine, id, "log.length = 0");
    let outcome = engine.click_at_point(id, 12.0, 172.0);
    assert_eq!(outcome.focused, None);
    assert_eq!(engine.focused_node(id), None);
    assert_eq!(
        js(&mut engine, id, "log.join(' ') + ' | ' + document.activeElement.id"),
        js_string("blur:r focusout:r click:plain | b")
    );

    // A disabled field does not take the focus.
    js(&mut engine, id, "log.length = 0");
    let outcome = engine.click_at_point(id, 12.0, 132.0);
    assert_eq!(outcome.focused, None);
    assert_eq!(focused_id(&mut engine, id), js_string("b/none"));
}

// A click on a disabled button still fired `click` at it and bubbled,
// so a page's handler ran for a control the page had switched off (a
// greyed-out "Pay" button paid). A disabled form control takes no
// click from the user (HTML §4.10.18.5), and no `mouseup` either.

const DISABLED_PAGE: &str = concat!(
    r#"<html><body style="margin:0">"#,
    r#"<div style="height:40px;overflow:hidden"><button id="off" disabled style="display:block;width:100px;height:30px">off</button></div>"#,
    r#"<div style="height:40px;overflow:hidden"><button id="on" style="display:block;width:100px;height:30px">on</button></div>"#,
    r#"<div style="height:40px;overflow:hidden"><input id="cb" type="checkbox" disabled style="display:block;width:30px;height:30px;margin:0"></div>"#,
    r#"<div style="height:40px;overflow:hidden"><button disabled style="display:block;width:100px;height:30px;padding:0;border:0"><span id="in" style="display:block;width:100px;height:30px">in</span></button></div>"#,
    r#"<fieldset disabled style="margin:0;padding:0;border:0">"#,
    r#"<legend style="padding:0"><button id="lg" style="display:block;width:100px;height:30px;margin:0 0 10px">legend</button></legend>"#,
    r#"<div style="height:40px;overflow:hidden"><button id="fs" style="display:block;width:100px;height:30px">set</button></div>"#,
    r#"<div id="plain" style="height:40px;overflow:hidden">plain</div>"#,
    r#"</fieldset>"#,
    r#"</body></html>"#,
);

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn the_users_click_on_a_disabled_control_is_not_dispatched() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    engine.load_html(id, DISABLED_PAGE).expect("load_html");
    js(
        &mut engine,
        id,
        "window.log = []; var $ = function (i) { return document.getElementById(i); }; \
         document.addEventListener('mouseup', function (e) { log.push('up:' + e.target.id); }); \
         document.addEventListener('click', function (e) { log.push('click:' + e.target.id); });",
    );
    let top = |engine: &Engine, name: &str| {
        let view = &engine.views[&id];
        let node = view.document.as_ref().unwrap().get_element_by_id(name).unwrap().id.raw();
        Engine::box_top(view.layout.as_ref().unwrap(), node).unwrap()
    };
    let mut click = |engine: &mut Engine, name: &str| {
        js(engine, id, "log.length = 0");
        let y = top(engine, name) + 10.0;
        engine.click_at_point(id, 8.0, y);
        js(engine, id, "log.join(' ')")
    };

    assert_eq!(click(&mut engine, "on"), js_string("up:on click:on"), "precondition");
    assert_eq!(click(&mut engine, "off"), js_string(""));
    assert_eq!(click(&mut engine, "cb"), js_string(""));
    // Disabled by its fieldset; the fieldset's own legend is not, and
    // neither is content that is not a form control.
    assert_eq!(click(&mut engine, "fs"), js_string(""));
    assert_eq!(click(&mut engine, "lg"), js_string("up:lg click:lg"));
    assert_eq!(click(&mut engine, "plain"), js_string("up:plain click:plain"));
    // Script enables it again.
    js(&mut engine, id, "$('off').disabled = false");
    assert_eq!(click(&mut engine, "off"), js_string("up:off click:off"));
}

// A press and release on a disabled control sent it `mousedown` and
// `mouseup`, so a page's "press" handler ran on a greyed-out button.
// The oracle's Chrome sends such a control `pointerdown` and `pointerup`
// and no mouse event at all, also when the point is on an element
// inside it or it is disabled by its fieldset
// (tools/parity_oracle/disabled_press_log.mjs, Chromium 143).

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_disabled_control_hears_pointer_events_and_no_mouse_events() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    engine.load_html(id, DISABLED_PAGE).expect("load_html");
    js(
        &mut engine,
        id,
        "window.log = []; \
         ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click'].forEach(function (t) { \
           document.addEventListener(t, function (e) { log.push(e.type + ':' + e.target.id); }, true); });",
    );
    let top = |engine: &Engine, name: &str| {
        let view = &engine.views[&id];
        let node = view.document.as_ref().unwrap().get_element_by_id(name).unwrap().id.raw();
        Engine::box_top(view.layout.as_ref().unwrap(), node).unwrap()
    };
    let mut press_release = |engine: &mut Engine, name: &str| {
        js(engine, id, "log.length = 0");
        let y = top(engine, name) + 10.0;
        engine.mouse_down_at_point(id, 8.0, y);
        engine.click_at_point(id, 8.0, y);
        js(engine, id, "log.join(' ')")
    };
    let all = |n: &str| js_string(&format!("pointerdown:{n} mousedown:{n} pointerup:{n} mouseup:{n} click:{n}"));
    let pointer_only = |n: &str| js_string(&format!("pointerdown:{n} pointerup:{n}"));

    assert_eq!(press_release(&mut engine, "on"), all("on"), "precondition");
    assert_eq!(press_release(&mut engine, "off"), pointer_only("off"));
    assert_eq!(press_release(&mut engine, "cb"), pointer_only("cb"));
    // On an element inside a disabled button.
    assert_eq!(press_release(&mut engine, "in"), pointer_only("in"));
    // Disabled by its fieldset; the fieldset's own legend is not, and
    // neither is content that is not a form control.
    assert_eq!(press_release(&mut engine, "fs"), pointer_only("fs"));
    assert_eq!(press_release(&mut engine, "lg"), all("lg"));
    assert_eq!(press_release(&mut engine, "plain"), all("plain"));
    // Script enables it again.
    js(&mut engine, id, "document.getElementById('off').disabled = false");
    assert_eq!(press_release(&mut engine, "off"), all("off"));
}

// A click on a label's text did not focus the field it labels, so the
// usual "click the word, then type" did nothing. The labeled control
// (HTML §4.10.4: the `for` target, else the first labelable
// descendant) takes the focus.

const LABEL_PAGE: &str = concat!(
    r#"<html><body id="b" style="margin:0">"#,
    r#"<div style="height:40px;overflow:hidden"><input id="q" name="q"></div>"#,
    r#"<div style="height:40px;overflow:hidden"><label id="l" for="q">Name</label></div>"#,
    r#"<div style="height:40px;overflow:hidden"><label id="w">Wrap <input id="r" name="r"></label></div>"#,
    r#"<div style="height:40px;overflow:hidden"><label id="n" for="missing">Nobody</label></div>"#,
    r#"</body></html>"#,
);

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_click_on_a_label_focuses_its_control() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    engine.load_html(id, LABEL_PAGE).expect("load_html");
    js(&mut engine, id, "var $ = function (i) { return document.getElementById(i); };");
    let node = |engine: &Engine, name: &str| {
        engine.views[&id].document.as_ref().unwrap().get_element_by_id(name).unwrap().id
    };
    let (q, r) = (node(&engine, "q"), node(&engine, "r"));

    // `for` names the field.
    let outcome = engine.click_at_point(id, 12.0, 52.0);
    assert_eq!(outcome.focused.as_deref(), Some("input"));
    assert_eq!(engine.focused_node(id), Some(q));
    assert_eq!(js(&mut engine, id, "document.activeElement.id"), js_string("q"));
    assert!(engine.handle_text_key(id, 0, "a", false, false, false));
    assert_eq!(js(&mut engine, id, "$('q').value"), js_string("a"));

    // The label's own text, with the field inside the label.
    engine.click_at_point(id, 12.0, 92.0);
    assert_eq!(engine.focused_node(id), Some(r));
    assert_eq!(js(&mut engine, id, "document.activeElement.id"), js_string("r"));

    // A label with no control focuses nothing.
    let outcome = engine.click_at_point(id, 12.0, 132.0);
    assert_eq!(outcome.focused, None);
    assert_eq!(engine.focused_node(id), None);

    // The way a person clicks, a press and then a release: the focus
    // moves at the press, and the label's field takes it at the release.
    engine.click_at_point(id, 12.0, 92.0);
    assert_eq!(engine.focused_node(id), Some(r));
    engine.mouse_down_at_point(id, 12.0, 52.0);
    let outcome = engine.click_at_point(id, 12.0, 52.0);
    assert_eq!(outcome.focused.as_deref(), Some("input"));
    assert_eq!(engine.focused_node(id), Some(q));
    assert_eq!(js(&mut engine, id, "document.activeElement.id"), js_string("q"));
}

// The owner's live testing, continued: typing in a field told the page
// nothing. No `keydown`, no `input`, and Enter built the form's URL
// without a `submit` event, so a page that handles its own search box
// was navigated away from. Keys go to the focused element as trusted
// events (UI Events §3.7), a cancelled `keydown` types nothing, and
// Enter is implicit submission (HTML §4.10.21.2).

const KEYS_PAGE: &str = concat!(
    r#"<html><body style="margin:0"><form id="f" action="/search">"#,
    r#"<div style="height:40px;overflow:hidden"><input id="q" name="q"></div>"#,
    r#"<div style="height:40px;overflow:hidden"><button id="go" name="via" value="button">Go</button></div>"#,
    r#"</form></body></html>"#,
);

fn keys_page() -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    engine.load_html(id, KEYS_PAGE).expect("load_html");
    engine.views.get_mut(&id).expect("view").url = Some(Url::parse("https://example.com/page").unwrap());
    js(
        &mut engine,
        id,
        "window.log = []; var $ = function (i) { return document.getElementById(i); }; \
         document.addEventListener('keydown', function (e) { \
         log.push('keydown:' + e.key + ':' + e.target.id + ':' + e.isTrusted); \
         if (e.key === window.block) e.preventDefault(); }); \
         document.addEventListener('input', function (e) { log.push('input:' + e.target.value); }); \
         document.addEventListener('click', function (e) { log.push('click:' + e.target.id); }); \
         $('f').addEventListener('submit', function (e) { \
         log.push('submit:' + (e.submitter && e.submitter.id)); if (window.stay) e.preventDefault(); });",
    );
    // Focus the field.
    engine.click_at_point(id, 12.0, 12.0);
    js(&mut engine, id, "log.length = 0");
    (engine, id)
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn typing_fires_keydown_and_input_at_the_focused_field() {
    let (mut engine, id) = keys_page();

    assert!(engine.handle_text_key(id, 0, "a", false, false, false));
    assert_eq!(js(&mut engine, id, "log.join(' ')"), js_string("keydown:a:q:true input:a"));

    // Backspace is a key too, and its edit is an input.
    js(&mut engine, id, "log.length = 0");
    assert!(engine.handle_text_key(id, 0x08, "", false, false, false));
    assert_eq!(js(&mut engine, id, "log.join(' ')"), js_string("keydown:Backspace:q:true input:"));

    // A cancelled keydown types nothing.
    js(&mut engine, id, "log.length = 0; window.block = 'x'");
    assert!(!engine.handle_text_key(id, 0, "x", false, false, false));
    assert_eq!(
        js(&mut engine, id, "log.join(' ') + ' | ' + $('q').value"),
        js_string("keydown:x:q:true | ")
    );
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn enter_in_a_field_submits_its_form_through_the_page() {
    let (mut engine, id) = keys_page();
    engine.handle_text_key(id, 0, "r", false, false, false);
    js(&mut engine, id, "log.length = 0");

    // Enter clicks the form's default button, which submits the form.
    assert_eq!(
        engine.submit_focused_form(id).as_deref(),
        Some("https://example.com/search?q=r&via=button")
    );
    assert_eq!(
        js(&mut engine, id, "log.join(' ')"),
        js_string("keydown:Enter:q:true click:go submit:go")
    );

    // A `submit` listener that cancels keeps the page.
    js(&mut engine, id, "log.length = 0; window.stay = true");
    assert_eq!(engine.submit_focused_form(id), None);
    assert_eq!(
        js(&mut engine, id, "log.join(' ')"),
        js_string("keydown:Enter:q:true click:go submit:go")
    );

    // A cancelled keydown submits nothing.
    js(&mut engine, id, "log.length = 0; window.stay = false; window.block = 'Enter'");
    assert_eq!(engine.submit_focused_form(id), None);
    assert_eq!(js(&mut engine, id, "log.join(' ')"), js_string("keydown:Enter:q:true"));
}

// The owner's live testing, continued: a page's own keyboard shortcuts were
// dead. A key pressed with nothing focused reached no listener, and no
// key ever fired `keyup`. With nothing focused the key goes to the body
// (UI Events §3.7.1: the focused element, else the body), and a
// cancelled `keydown` is the page's, so the app must not scroll on it.

const SHORTCUT_PAGE: &str = concat!(
    r#"<html><body id="b" style="margin:0">"#,
    r#"<div style="height:40px;overflow:hidden"><input id="q" name="q"></div>"#,
    r#"</body></html>"#,
);

fn shortcut_page() -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    engine.load_html(id, SHORTCUT_PAGE).expect("load_html");
    js(
        &mut engine,
        id,
        "window.log = []; var $ = function (i) { return document.getElementById(i); }; \
         ['keydown', 'keyup'].forEach(function (t) { document.addEventListener(t, function (e) { \
         log.push(t + ':' + e.key + ':' + e.target.id + ':' + e.isTrusted); \
         if (t === 'keydown' && e.key === window.block) e.preventDefault(); }); }); \
         document.addEventListener('input', function (e) { log.push('input:' + e.target.value); });",
    );
    (engine, id)
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_key_with_nothing_focused_goes_to_the_body() {
    let (mut engine, id) = shortcut_page();

    // Nobody cancelled it: the caller keeps its own default (scrolling).
    assert!(!engine.handle_text_key(id, 0, "j", false, false, false));
    assert_eq!(js(&mut engine, id, "log.join(' ')"), js_string("keydown:j:b:true"));

    // Named keys, and Enter with no form to submit.
    js(&mut engine, id, "log.length = 0");
    assert!(!engine.handle_text_key(id, 0x1B, "", false, false, false));
    assert!(!engine.handle_text_key(id, 0x28, "", false, false, false));
    assert!(!engine.handle_text_key(id, 0x0D, "", false, false, false));
    assert_eq!(
        js(&mut engine, id, "log.join(' ')"),
        js_string("keydown:Escape:b:true keydown:ArrowDown:b:true keydown:Enter:b:true")
    );

    // A shortcut the page handles: it is the page's key, not a scroll.
    js(&mut engine, id, "log.length = 0; window.block = '/'");
    assert!(engine.handle_text_key(id, 0, "/", false, false, false));
    assert_eq!(js(&mut engine, id, "log.join(' ')"), js_string("keydown:/:b:true"));

    // What the listener wrote is laid out.
    js(
        &mut engine,
        id,
        "window.block = null; document.addEventListener('keydown', function (e) { \
         if (e.key === 'n') { var d = document.createElement('div'); d.id = 'made'; \
         d.style.height = '30px'; d.textContent = 'new'; document.body.appendChild(d); } });",
    );
    engine.handle_text_key(id, 0, "n", false, false, false);
    assert_eq!(
        js(&mut engine, id, "String($('made').getBoundingClientRect().height)"),
        js_string("30")
    );
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn releasing_a_key_fires_keyup() {
    let (mut engine, id) = shortcut_page();

    // Nothing focused: the body hears it.
    engine.handle_text_key(id, 0, "j", false, false, false);
    engine.handle_key_up(id, 0, "j", false, false, false);
    assert_eq!(
        js(&mut engine, id, "log.join(' ')"),
        js_string("keydown:j:b:true keyup:j:b:true")
    );

    // In a field: after the edit and its `input`.
    engine.click_at_point(id, 12.0, 12.0);
    js(&mut engine, id, "log.length = 0");
    assert!(engine.handle_text_key(id, 0, "a", false, false, false));
    engine.handle_key_up(id, 0, "a", false, false, false);
    engine.handle_key_up(id, 0x0D, "", false, false, false);
    assert_eq!(
        js(&mut engine, id, "log.join(' ')"),
        js_string("keydown:a:q:true input:a keyup:a:q:true keyup:Enter:q:true")
    );
}

// The owner's live testing, continued: a click on a <summary> did nothing,
// and a closed <details> showed everything inside it. Only the first
// <summary> child of a <details> without `open` is rendered (HTML
// §15.3.9, §4.11.1), and a click on that summary toggles `open`
// (§4.11.2).

const DETAILS_PAGE: &str = concat!(
    r#"<html><body style="margin:0">"#,
    r#"<details id="d"><summary id="s" style="display:block;height:40px">More</summary>"#,
    r#"<a href="https://example.com/inside" style="display:block;height:40px">inside</a></details>"#,
    r#"<details id="o" open><summary id="os" style="display:block;height:40px">Open</summary>"#,
    r#"<a href="https://example.com/open" style="display:block;height:40px">open</a></details>"#,
    r#"<a href="https://example.com/after" style="display:block;height:40px">after</a>"#,
    r#"</body></html>"#,
);

fn details_page() -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    engine.load_html(id, DETAILS_PAGE).expect("load_html");
    js(
        &mut engine,
        id,
        "window.log = []; var $ = function (i) { return document.getElementById(i); }; \
         $('s').addEventListener('click', function (e) { \
         log.push('click:' + $('d').open); if (window.block) e.preventDefault(); }); \
         $('d').addEventListener('toggle', function (e) { log.push('toggle:' + $('d').open + ':' + e.bubbles); });",
    );
    (engine, id)
}

/// The link at each 40px row, top down.
fn link_rows(engine: &Engine, id: EngineViewId, rows: usize) -> Vec<Option<String>> {
    (0..rows)
        .map(|r| {
            engine
                .link_at_point(id, 8.0, 40.0 * r as f32 + 10.0)
                .map(|u| u.rsplit('/').next().unwrap_or_default().to_string())
        })
        .collect()
}

fn rows(names: &[&str]) -> Vec<Option<String>> {
    names.iter().map(|n| (!n.is_empty()).then(|| n.to_string())).collect()
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_closed_details_shows_only_its_summary() {
    let (mut engine, id) = details_page();
    // summary, (closed content), open summary, open content, after
    assert_eq!(link_rows(&engine, id, 4), rows(&["", "", "open", "after"]));
    assert_eq!(js(&mut engine, id, "$('d').open + ' ' + $('o').open"), js_string("false true"));

    // Script opening and closing it is laid out.
    js(&mut engine, id, "$('d').open = true; $('o').removeAttribute('open')");
    assert_eq!(link_rows(&engine, id, 4), rows(&["", "inside", "", "after"]));
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_click_on_a_summary_toggles_its_details() {
    let (mut engine, id) = details_page();

    // The click's listeners see it closed; it opens after them, then
    // `toggle` fires on the details (it does not bubble).
    assert_eq!(engine.click_at_point(id, 8.0, 10.0).navigate, None);
    assert_eq!(
        js(&mut engine, id, "log.join(' ') + ' | ' + $('d').open + ' ' + $('d').hasAttribute('open')"),
        js_string("click:false toggle:true:false | true true")
    );
    assert_eq!(link_rows(&engine, id, 5), rows(&["", "inside", "", "open", "after"]));

    // A cancelled click leaves it as it is.
    js(&mut engine, id, "log.length = 0; window.block = true");
    engine.click_at_point(id, 8.0, 10.0);
    assert_eq!(js(&mut engine, id, "log.join(' ') + ' | ' + $('d').open"), js_string("click:true | true"));

    // A second click closes it.
    js(&mut engine, id, "log.length = 0; window.block = false");
    engine.click_at_point(id, 8.0, 10.0);
    assert_eq!(
        js(&mut engine, id, "log.join(' ') + ' | ' + $('d').open"),
        js_string("click:true toggle:false:false | false")
    );
    assert_eq!(link_rows(&engine, id, 4), rows(&["", "", "open", "after"]));

    // A link inside the open content is still a link.
    assert_eq!(
        engine.click_at_point(id, 8.0, 90.0).navigate.as_deref(),
        Some("https://example.com/open")
    );
}

// ---- the live loop runs what the page scheduled (Z lane I0, 2026-10-03) ----
//
// The owner's live testing: content that arrives after the load never shows.
// The load ran the page's timers on a virtual clock up to its horizon
// and then nothing ran them again: a `setTimeout` set by a click
// listener, or one due past the horizon, never fired.

fn pump(engine: &mut Engine, id: EngineViewId, elapsed_ms: u64) -> LivePump {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(engine.pump_live(id, elapsed_ms))
}

/// A callback that adds a link below the 40px block at the top.
const ADD_LINK: &str = "function () { \
     var a = document.createElement('a'); a.setAttribute('href', 'https://example.com/late'); \
     a.style.display = 'block'; a.style.height = '40px'; a.textContent = 'late'; \
     document.body.appendChild(a); }";

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_timer_set_after_the_load_fires_once_its_time_has_passed() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    engine
        .load_html(
            id,
            r#"<html><body style="margin:0"><div style="height:40px">early</div></body></html>"#,
        )
        .expect("load_html");
    js(&mut engine, id, &format!("setTimeout({ADD_LINK}, 300);"));

    // Not yet due: nothing runs, and the loop is told when to come back.
    let early = pump(&mut engine, id, 100);
    assert_eq!((early.timers_ran, early.relaid_out, early.next_timer_ms), (0, false, Some(200)));
    assert_eq!(engine.link_at_point(id, 5.0, 60.0), None);

    // Due: it runs, and what it wrote is in the layout.
    let late = pump(&mut engine, id, 250);
    assert_eq!((late.timers_ran, late.relaid_out, late.next_timer_ms), (1, true, None));
    assert_eq!(
        engine.link_at_point(id, 5.0, 60.0).as_deref(),
        Some("https://example.com/late")
    );
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_timer_set_by_a_click_listener_fires_on_a_later_turn() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    engine
        .load_html(
            id,
            r#"<html><body style="margin:0"><div id="menu" style="height:40px">menu</div></body></html>"#,
        )
        .expect("load_html");
    js(
        &mut engine,
        id,
        &format!(
            "document.getElementById('menu').addEventListener('click', function () {{ setTimeout({ADD_LINK}, 50); }});"
        ),
    );
    // The clock follows the loop, not the click: time that passed before
    // the click does not count toward the timer it sets.
    pump(&mut engine, id, 10_000);
    engine.click_at_point(id, 5.0, 10.0);
    assert_eq!(pump(&mut engine, id, 20).timers_ran, 0);
    assert_eq!(engine.link_at_point(id, 5.0, 60.0), None);

    assert_eq!(pump(&mut engine, id, 40).timers_ran, 1);
    assert_eq!(
        engine.link_at_point(id, 5.0, 60.0).as_deref(),
        Some("https://example.com/late")
    );
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn an_interval_keeps_firing_and_a_cleared_one_stops() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    engine
        .load_html(id, r#"<html><body style="margin:0">tick</body></html>"#)
        .expect("load_html");
    js(&mut engine, id, "window.n = 0; window.t = setInterval(function () { n++; }, 100);");

    // 250ms: due at 100 and 200, next at 300. It wrote nothing to the
    // DOM, so nothing is laid out.
    let turn = pump(&mut engine, id, 250);
    assert_eq!((turn.timers_ran, turn.relaid_out, turn.next_timer_ms), (2, false, Some(50)));
    assert_eq!(pump(&mut engine, id, 50).timers_ran, 1);

    js(&mut engine, id, "clearInterval(t);");
    let after = pump(&mut engine, id, 1_000);
    assert_eq!((after.timers_ran, after.next_timer_ms), (0, None));
    assert_eq!(js(&mut engine, id, "n"), format!("{:?}", rustkit_js::JsValue::Number(3.0)));
}
