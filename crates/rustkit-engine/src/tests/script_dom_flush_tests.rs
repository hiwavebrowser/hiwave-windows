use super::*;

fn painted_text(engine: &Engine, view: EngineViewId) -> String {
    let list = engine.views[&view].display_list.as_ref().expect("display list");
    list.commands
        .iter()
        .filter_map(|cmd| match cmd {
            rustkit_layout::DisplayCommand::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn loaded(html: &str) -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 })
        .expect("view");
    engine.load_html(view, html).expect("load");
    (engine, view)
}

// A script that wires a listener goes on to its writes (it used to
// throw at addEventListener), and a handler's writes are painted when
// the script that fired it settles.
#[test]
fn a_script_that_wires_listeners_runs_on_and_is_painted() {
    let (mut engine, view) =
        loaded("<html><body><p id='b'>go</p><p id='out'>before</p></body></html>");
    engine
        .execute_script(
            view,
            "var b = document.getElementById('b'), out = document.getElementById('out'); \
             b.addEventListener('click', function () { out.textContent = 'clicked'; }); \
             out.textContent = 'wired'",
        )
        .unwrap();
    assert_eq!(painted_text(&engine, view), "go wired");
    engine
        .execute_script(view, "document.getElementById('b').click()")
        .unwrap();
    assert_eq!(painted_text(&engine, view), "go clicked");
}

// Pin §3: a DOM write marked during script reaches the display list
// when the script settles.
#[test]
fn a_marked_dom_write_is_relaid_out_when_the_script_settles() {
    let (mut engine, view) =
        loaded("<html><body><p id='gone'>alpha</p><p>omega</p></body></html>");
    assert!(painted_text(&engine, view).contains("alpha"));

    // Stand in for the mutation surface: detach a node from Rust and
    // mark the bucket the way a script's removeChild will.
    let document = engine.views[&view].document.clone().unwrap();
    document.get_element_by_id("gone").unwrap().remove_from_parent();
    engine.views[&view]
        .bindings
        .as_ref()
        .unwrap()
        .mark_dirty(DomDirty::Style);

    engine.execute_script(view, "1").unwrap();
    let text = painted_text(&engine, view);
    assert!(!text.contains("alpha") && text.contains("omega"), "painted: {text}");
}

// A script `value` write paints through edit state (the DOM attribute
// is the default and stays put), and typed text reads back in script.
#[test]
fn script_control_values_are_painted_and_typing_reads_back() {
    fn input_value(b: &LayoutBox) -> Option<String> {
        if let BoxType::FormControl(rustkit_layout::FormControlType::TextInput {
            value, ..
        }) = &b.box_type
        {
            return Some(value.clone());
        }
        b.children.iter().find_map(input_value)
    }
    let (mut engine, view) =
        loaded("<html><body><input id='q' value='authored'></body></html>");
    let layout_value = |e: &Engine| input_value(e.views[&view].layout.as_ref().unwrap());
    assert_eq!(layout_value(&engine).as_deref(), Some("authored"));

    engine
        .execute_script(view, "document.getElementById('q').value = 'from script'")
        .unwrap();
    assert_eq!(layout_value(&engine).as_deref(), Some("from script"));
    let document = engine.views[&view].document.clone().unwrap();
    let q = document.get_element_by_id("q").unwrap();
    assert_eq!(q.get_attribute("value"), Some("authored"));

    engine.views.get_mut(&view).unwrap().lay.focused_node.set(Some(q.id));
    assert!(engine.handle_text_key(view, 0, "!", false, false, false));
    assert_eq!(
        engine
            .execute_script(view, "document.getElementById('q').value")
            .unwrap(),
        r#"String("from script!")"#
    );
}

// The mutation surface end to end: script tree moves mark the bucket
// themselves and the settle flush paints them.
#[test]
fn script_tree_moves_are_painted_when_the_script_settles() {
    let (mut engine, view) = loaded(
        "<html><body><p id='a'>alpha</p><p id='b'>beta</p><p id='c'>gamma</p></body></html>",
    );
    assert_eq!(painted_text(&engine, view), "alpha beta gamma");

    engine
        .execute_script(view, "document.body.removeChild(document.getElementById('b'))")
        .unwrap();
    assert_eq!(painted_text(&engine, view), "alpha gamma");

    engine
        .execute_script(
            view,
            "var a = document.getElementById('a'); document.body.appendChild(a); \
             document.body.insertBefore(document.getElementById('c'), a)",
        )
        .unwrap();
    assert_eq!(painted_text(&engine, view), "gamma alpha");
}

// Writes to a node's own data (replace-on-write, same NodeId) and new
// nodes reach the display list through the same settle flush.
#[test]
fn script_data_writes_and_new_nodes_are_painted_when_the_script_settles() {
    let (mut engine, view) = loaded(
        "<html><head><style>.off { display: none }</style></head>\
         <body><p id='a'>alpha</p><p id='b'>beta</p></body></html>",
    );
    assert_eq!(painted_text(&engine, view), "alpha beta");

    engine
        .execute_script(view, "document.getElementById('a').textContent = 'ALPHA'")
        .unwrap();
    assert_eq!(painted_text(&engine, view), "ALPHA beta");

    engine
        .execute_script(view, "document.getElementById('b').firstChild.data = 'BETA'")
        .unwrap();
    assert_eq!(painted_text(&engine, view), "ALPHA BETA");

    // A class write restyles: the element's style now matches `.off`.
    engine
        .execute_script(view, "document.getElementById('a').classList.add('off')")
        .unwrap();
    assert_eq!(painted_text(&engine, view), "BETA");
    engine
        .execute_script(view, "document.getElementById('a').removeAttribute('class')")
        .unwrap();
    assert_eq!(painted_text(&engine, view), "ALPHA BETA");
    // An inline style write reaches the cascade through the attribute.
    engine
        .execute_script(view, "document.getElementById('b').style.display = 'none'")
        .unwrap();
    assert_eq!(painted_text(&engine, view), "ALPHA");
    engine
        .execute_script(view, "document.getElementById('b').style.removeProperty('display')")
        .unwrap();
    assert_eq!(painted_text(&engine, view), "ALPHA BETA");

    engine
        .execute_script(
            view,
            "var p = document.createElement('p'); \
             p.appendChild(document.createTextNode('gamma')); document.body.appendChild(p)",
        )
        .unwrap();
    assert_eq!(painted_text(&engine, view), "ALPHA BETA gamma");
}

// The node-or-string convenience ops ride the same insert/remove host
// op, so they are painted by the same settle flush.
#[test]
fn child_node_convenience_ops_are_painted_when_the_script_settles() {
    let (mut engine, view) = loaded(
        "<html><body><p id='a'>alpha</p><p id='b'>beta</p></body></html>",
    );
    engine
        .execute_script(
            view,
            "var a = document.getElementById('a'), b = document.getElementById('b'); \
             var p = document.createElement('p'); p.append('gamma'); \
             b.after(p); a.before(b); \
             var q = document.createElement('p'); q.append('delta'); \
             document.body.replaceChild(q, a)",
        )
        .unwrap();
    assert_eq!(painted_text(&engine, view), "beta delta gamma");
}

// innerHTML parses into the Rust DOM, so the cascade styles the new
// elements (class and tag rules both) and the settle flush paints them.
#[test]
fn inner_html_writes_are_styled_and_painted_when_the_script_settles() {
    let (mut engine, view) = loaded(
        "<html><head><style>.off { display: none } em { display: none }</style></head>\
         <body><div id='d'><p>alpha</p></div><p>omega</p></body></html>",
    );
    assert_eq!(painted_text(&engine, view), "alpha omega");

    engine
        .execute_script(
            view,
            "document.getElementById('d').innerHTML = \
             '<p>beta</p><p class=\"off\">hidden</p><span>gamma <em>no</em></span>'",
        )
        .unwrap();
    assert_eq!(painted_text(&engine, view), "beta gamma omega");

    engine
        .execute_script(view, "document.getElementById('d').innerHTML = ''")
        .unwrap();
    assert_eq!(painted_text(&engine, view), "omega");
}

// innerText writes Text nodes and <br>s into the Rust DOM, painted by
// the settle flush; its getter leaves out UA-hidden content.
#[test]
fn inner_text_writes_are_painted_when_the_script_settles() {
    let (mut engine, view) = loaded(
        "<html><head><style>p { margin: 0 }</style></head>\
         <body><p id='src'>alpha <script>var x;</script>beta</p>\
         <p id='d'><b>old</b></p></body></html>",
    );
    assert_eq!(painted_text(&engine, view), "alpha beta old");
    engine
        .execute_script(
            view,
            "var d = document.getElementById('d'); \
             d.innerText = document.getElementById('src').innerText + '\\ngamma'",
        )
        .unwrap();
    assert_eq!(painted_text(&engine, view), "alpha beta alpha beta gamma");
}

// Pin §3.1: script that writes nothing costs no relayout.
#[test]
fn a_clean_script_does_not_relayout() {
    let (mut engine, view) = loaded("<html><body><p>alpha</p></body></html>");
    engine.views.get_mut(&view).unwrap().display_list = None;
    engine.execute_script(view, "document.title").unwrap();
    assert!(engine.views[&view].display_list.is_none());
}

// A script that throws after writing still gets its writes flushed.
#[test]
fn a_script_that_throws_still_flushes() {
    let (mut engine, view) = loaded("<html><body><p>alpha</p></body></html>");
    engine.views.get_mut(&view).unwrap().display_list = None;
    engine.views[&view]
        .bindings
        .as_ref()
        .unwrap()
        .mark_dirty(DomDirty::Layout);
    assert!(engine.execute_script(view, "throw new Error('x')").is_err());
    assert!(engine.views[&view].display_list.is_some());
    assert_eq!(
        engine.views[&view].live_bindings().unwrap().take_dirty(),
        DomDirty::Clean
    );
}

// A clone is styled like its original once inserted, and
// insertAdjacentHTML content is parsed into the Rust DOM and painted.
#[test]
fn clones_and_adjacent_html_are_painted_when_the_script_settles() {
    let (mut engine, view) = loaded(
        "<html><head><style>p { margin: 0 } .off { display: none }</style></head>\
         <body><p id='a'>alpha</p><p id='z'>omega</p></body></html>",
    );
    assert_eq!(painted_text(&engine, view), "alpha omega");
    engine
        .execute_script(
            view,
            "var a = document.getElementById('a'), c = a.cloneNode(true); \
             c.id = 'c'; c.firstChild.data = 'beta'; \
             a.parentNode.insertBefore(c, a.nextSibling); \
             a.insertAdjacentHTML('afterend', '<p>gamma</p><p class=\"off\">no</p>'); \
             document.getElementById('z').insertAdjacentText('beforebegin', 'delta')",
        )
        .unwrap();
    assert_eq!(painted_text(&engine, view), "alpha gamma beta delta omega");
}
