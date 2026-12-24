//! CH3.A8: the accessibility tree a view serves, built from its DOM and
//! layout boxes, and what a client's press, focus and scroll do.
//!
//! The pages are cut-down copies of the app's own (settings.html's toggle
//! row and footer, chrome.html's sidebar item): the tree must give the
//! real-window check `b11_settings_save` a label, a checkbox on the same
//! row with a value, a Save Settings button and the "Settings saved!" text,
//! and the chrome's sidebar a "Settings" button.

use super::*;
use rustkit_a11y::{AxAction, AxChecked, AxNode, AxSnapshot, Role};

const SETTINGS_ROW: &str = r#"<!doctype html><html><head><style>
    body { margin: 0; padding: 32px; font: 16px/20px sans-serif; }
    .setting-row { display: flex; justify-content: space-between; align-items: center; padding: 12px 0; width: 600px; }
    .setting-label strong { display: block; }
    .setting-label span { display: block; font-size: 12px; }
    .toggle { position: relative; display: inline-flex; width: 48px; height: 26px; flex-shrink: 0; }
    .toggle input { opacity: 0; width: 0; height: 0; }
    .toggle-slider { position: absolute; top: 0; left: 0; right: 0; bottom: 0; background: #888; border-radius: 26px; }
    .status { display: none; }
    .status.show { display: block; }
    .spacer { height: 1600px; }
    </style></head><body>
    <div class="setting-row" id="row1">
        <div class="setting-label">
            <strong>Sidebar Open on Startup</strong>
            <span>Show sidebar when HiWave starts</span>
        </div>
        <div class="setting-control">
            <label class="toggle">
                <input type="checkbox" id="sidebarDefaultOpen" checked>
                <span class="toggle-slider"></span>
            </label>
        </div>
    </div>
    <div class="setting-row" id="row2">
        <div class="setting-label"><strong>Other Toggle</strong></div>
        <div class="setting-control">
            <label class="toggle"><input type="checkbox" id="other"><span class="toggle-slider"></span></label>
        </div>
    </div>
    <div class="status" id="backupStatus"></div>
    <div class="spacer"></div>
    <div class="footer"><button id="saveBtn">Save Settings</button></div>
    <script>
        window.changes = 0;
        document.getElementById('sidebarDefaultOpen').addEventListener('change', function () { window.changes++; });
        document.getElementById('saveBtn').addEventListener('click', function () {
            var s = document.getElementById('backupStatus');
            s.className = 'status show success';
            s.textContent = 'Settings saved!';
        });
    </script>
    </body></html>"#;

const SIDEBAR: &str = r#"<!doctype html><html><head><style>
    body { margin: 0; font: 14px/20px sans-serif; }
    .sidebar { position: fixed; left: 0; top: 0; width: 220px; bottom: 0; }
    .action-item { display: flex; gap: 8px; padding: 8px 12px; cursor: pointer; }
    .hidden { display: none; }
    </style></head><body>
    <aside class="sidebar">
        <div class="action-item" id="sidebarReportBtn" role="button" tabindex="0" aria-label="Analytics Report">
            <span class="action-icon" aria-hidden="true">&#128200;</span>
            <span class="action-label">Analytics Report</span>
        </div>
        <div class="action-item" id="sidebarSettingsBtn" role="button" tabindex="0" aria-label="Settings">
            <span class="action-icon" aria-hidden="true">&#9881;</span>
            <span class="action-label">Settings</span>
        </div>
        <div class="hidden"><button>Hidden Button</button></div>
        <div aria-hidden="true"><button>Unseen Button</button></div>
        <input id="url" placeholder="Search or enter address">
    </aside>
    <script>
        window.opened = 0;
        document.getElementById('sidebarSettingsBtn').addEventListener('click', function () { window.opened++; });
    </script>
    </body></html>"#;

fn page_with(html: &str) -> (Engine, EngineViewId) {
    let mut engine = Engine::new_page(EngineConfig::default(), None, Arc::new(AtomicU64::new(0)))
        .expect("engine");
    let id = engine
        .create_page_view(Bounds::new(0, 0, 800, 600))
        .expect("page view");
    engine.load_html(id, html).expect("load_html");
    (engine, id)
}

fn js(engine: &mut Engine, id: EngineViewId, script: &str) -> String {
    let out = engine
        .execute_script(id, &format!("String(eval({script:?}))"))
        .expect("script");
    out.strip_prefix("String(\"")
        .and_then(|s| s.strip_suffix("\")"))
        .map(|s| s.replace("\\\"", "\""))
        .unwrap_or(out)
}

fn tree(engine: &Engine, id: EngineViewId) -> AxSnapshot {
    engine.accessibility_snapshot(id).expect("a tree")
}

fn text<'a>(tree: &'a AxSnapshot, value: &str) -> Option<&'a AxNode> {
    tree.find(|n| n.role == Role::StaticText && n.value.as_deref() == Some(value))
}

fn named<'a>(tree: &'a AxSnapshot, role: Role, name: &str) -> Option<&'a AxNode> {
    tree.find(|n| n.role == role && n.name == name)
}

fn checkbox_on_row_of<'a>(tree: &'a AxSnapshot, label: &AxNode) -> Vec<&'a AxNode> {
    let mid = label.rect.y + label.rect.height / 2.0;
    tree.find_all(|n| {
        n.role == Role::Checkbox
            && n.rect.x > label.rect.x
            && (n.rect.y + n.rect.height / 2.0 - mid).abs() < 30.0
    })
}

#[test]
fn a_toggle_row_shows_its_label_text_and_a_checkbox_on_the_same_row() {
    let (engine, id) = page_with(SETTINGS_ROW);
    let t = tree(&engine, id);
    assert_eq!(t.root().map(|r| r.role), Some(Role::Document));
    let label = text(&t, "Sidebar Open on Startup").expect("the label's text is static text");
    assert!(
        !label.rect.is_empty() && label.rect.x >= 32.0 && label.rect.y >= 32.0,
        "{:?}",
        label.rect
    );
    let row = checkbox_on_row_of(&t, label);
    assert_eq!(row.len(), 1, "one checkbox on the label's row: {row:?}");
    let toggle = row[0];
    assert_eq!(toggle.checked, Some(AxChecked::True));
    assert_eq!(toggle.name, "", "the toggle's label holds no text");
    // The input is 0 x 0; the label is the switch drawn on screen.
    assert_eq!(
        (toggle.rect.width, toggle.rect.height),
        (48.0, 26.0),
        "{:?}",
        toggle.rect
    );
    assert!(toggle.focusable && !toggle.disabled);
    assert!(
        toggle.children.is_empty(),
        "a checkbox has no children of its own"
    );
    // The second row's checkbox is not on the first row.
    assert_eq!(t.find_all(|n| n.role == Role::Checkbox).len(), 2);
    // Hidden status: no text yet.
    assert!(text(&t, "Settings saved!").is_none());
}

#[test]
fn a_press_on_the_checkbox_flips_it_and_runs_its_listeners() {
    let (mut engine, id) = page_with(SETTINGS_ROW);
    let t = tree(&engine, id);
    let label = text(&t, "Sidebar Open on Startup").unwrap();
    let toggle = checkbox_on_row_of(&t, label)[0].id;
    engine.accessibility_action(id, AxAction::Press(toggle));
    let t = tree(&engine, id);
    assert_eq!(
        t.get(toggle).and_then(|n| n.checked),
        Some(AxChecked::False),
        "the press unchecked it"
    );
    assert_eq!(
        js(
            &mut engine,
            id,
            "document.getElementById('sidebarDefaultOpen').checked"
        ),
        "false"
    );
    assert_eq!(
        js(&mut engine, id, "window.changes"),
        "1",
        "its change listener ran once"
    );
    assert_eq!(t.focused, Some(toggle), "the pressed control has the focus");
    engine.accessibility_action(id, AxAction::Press(toggle));
    assert_eq!(
        tree(&engine, id).get(toggle).and_then(|n| n.checked),
        Some(AxChecked::True)
    );
}

#[test]
fn a_button_is_named_from_its_text_and_a_press_clicks_it() {
    let (mut engine, id) = page_with(SETTINGS_ROW);
    let t = tree(&engine, id);
    let save = named(&t, Role::Button, "Save Settings").expect("the Save Settings button");
    assert!(
        save.children.is_empty(),
        "the button's text is its name, not a child"
    );
    assert!(text(&t, "Save Settings").is_none());
    let save = save.id;
    engine.accessibility_action(id, AxAction::Press(save));
    let t = tree(&engine, id);
    let saved = text(&t, "Settings saved!").expect("the status text shows after the press");
    assert!(!saved.rect.is_empty());
}

#[test]
fn frames_follow_the_scroll_and_scroll_into_view_shows_the_node() {
    let (mut engine, id) = page_with(SETTINGS_ROW);
    let t = tree(&engine, id);
    let save = named(&t, Role::Button, "Save Settings").unwrap().clone();
    assert!(
        save.rect.y > 600.0,
        "below the fold at first: {:?}",
        save.rect
    );
    let key = engine.accessibility_key(id);
    engine.accessibility_action(id, AxAction::ScrollIntoView(save.id));
    let scrolled = tree(&engine, id).get(save.id).unwrap().rect;
    assert!(
        scrolled.y >= 0.0 && scrolled.y + scrolled.height <= 600.0,
        "in the viewport now: {scrolled:?}"
    );
    let label = text(&tree(&engine, id), "Sidebar Open on Startup")
        .unwrap()
        .rect;
    assert!(label.y < 0.0, "the label moved up with the page: {label:?}");
    assert_ne!(engine.accessibility_key(id), key, "a scroll is a new tree");
}

#[test]
fn aria_edits_refresh_the_tree_without_a_new_frame() {
    let (mut engine, id) = page_with("<button id=t aria-label='Before'>x</button>");
    let frame = engine.views[&id].frame_generation;
    let before = engine.accessibility_key(id);
    assert!(tree(&engine, id).find(|n| n.role == Role::Button && n.name == "Before").is_some());
    engine.execute_script(id, "var t=document.getElementById('t'); t.setAttribute('aria-label','After')").unwrap();
    let renamed = engine.accessibility_key(id);
    assert_ne!(before, renamed);
    assert!(tree(&engine, id).find(|n| n.role == Role::Button && n.name == "After").is_some());
    engine.execute_script(id, "t.setAttribute('aria-hidden','true')").unwrap();
    assert_ne!(engine.accessibility_key(id), renamed);
    assert!(tree(&engine, id).find(|n| n.role == Role::Button).is_none());
    assert_eq!(engine.views[&id].frame_generation, frame);
}

#[test]
fn the_key_holds_while_nothing_changes() {
    let (mut engine, id) = page_with(SETTINGS_ROW);
    let _ = engine.render_view(id);
    let a = engine.accessibility_key(id);
    let b = engine.accessibility_key(id);
    assert!(a.is_some());
    assert_eq!(a, b);
    let t = tree(&engine, id);
    let toggle = t.find(|n| n.role == Role::Checkbox).unwrap().id;
    engine.accessibility_action(id, AxAction::Press(toggle));
    let _ = engine.render_view(id);
    assert_ne!(
        engine.accessibility_key(id),
        a,
        "a press that toggled a checkbox changes the key"
    );
}

#[test]
fn a_role_button_is_named_by_its_aria_label_and_hidden_things_are_left_out() {
    let (mut engine, id) = page_with(SIDEBAR);
    let t = tree(&engine, id);
    let settings = named(&t, Role::Button, "Settings").expect("the sidebar's Settings button");
    assert!(settings.focusable);
    assert!(settings.children.is_empty());
    assert!(
        !settings.rect.is_empty() && settings.rect.x < 220.0,
        "{:?}",
        settings.rect
    );
    // Its visible label is not a second "Settings".
    assert_eq!(
        t.find_all(|n| n.name == "Settings" || n.value.as_deref() == Some("Settings"))
            .len(),
        1
    );
    assert!(
        named(&t, Role::Button, "Hidden Button").is_none(),
        "display: none"
    );
    assert!(
        named(&t, Role::Button, "Unseen Button").is_none(),
        "aria-hidden"
    );
    let field = t
        .find(|n| n.role == Role::TextBox)
        .expect("the address field");
    assert_eq!(
        field.name, "Search or enter address",
        "a field with no label is named by its placeholder"
    );
    let settings = settings.id;
    engine.accessibility_action(id, AxAction::Press(settings));
    assert_eq!(
        js(&mut engine, id, "window.opened"),
        "1",
        "the press ran the item's click listener"
    );
}

#[test]
fn ax_focus_and_tab_move_the_focused_node() {
    let (mut engine, id) = page_with(SIDEBAR);
    let t = tree(&engine, id);
    assert_eq!(t.focused, None);
    let report = named(&t, Role::Button, "Analytics Report").unwrap().id;
    let settings = named(&t, Role::Button, "Settings").unwrap().id;
    engine.accessibility_action(id, AxAction::Focus(report));
    assert_eq!(tree(&engine, id).focused, Some(report));
    engine.handle_text_key(id, 0x09, "Tab", false, false, false);
    assert_eq!(
        tree(&engine, id).focused,
        Some(settings),
        "Tab moved to the next item"
    );
    engine.handle_text_key(id, 0x09, "Tab", false, true, false);
    assert_eq!(
        tree(&engine, id).focused,
        Some(report),
        "Shift+Tab moved back"
    );
}

#[test]
fn a_collapsed_sidebar_hides_its_items_until_it_opens() {
    let html = SIDEBAR
        .replace(
            ".hidden { display: none; }",
            ".hidden { display: none; } .sidebar.collapsed { width: 0; overflow: hidden; }",
        )
        .replace(
            "<aside class=\"sidebar\">",
            "<aside class=\"sidebar collapsed\" id=\"sidebar\">",
        );
    let (mut engine, id) = page_with(&html);
    let t = tree(&engine, id);
    assert!(
        named(&t, Role::Button, "Settings").is_none(),
        "cut off by the 0-wide sidebar"
    );
    js(
        &mut engine,
        id,
        "document.getElementById('sidebar').classList.remove('collapsed')",
    );
    let t = tree(&engine, id);
    let settings = named(&t, Role::Button, "Settings").expect("shown once the sidebar opens");
    assert!(settings.rect.width > 100.0, "{:?}", settings.rect);
}
