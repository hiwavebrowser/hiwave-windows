//! CH3.A8: NSAccessibility for the RustKit content view.
//!
//! A view the app enabled ([`crate::enable_accessibility`]) is an `AXGroup`
//! whose children are `RustKitAxElement`s (an `NSAccessibilityElement`
//! subclass), one per node of the page's newest tree
//! ([`crate::accessibility_tree`]). Every answer is read from that tree when
//! the client asks; nothing here reaches the page. A press, a focus or a
//! scroll-to-visible is queued for the page ([`crate::push_accessibility_action`])
//! and the page's next tree shows what it did.
//!
//! Frames: the tree's rects are view-local top-left points; each one is
//! converted through the view and its window when asked, so a moved window,
//! the view's place in it and the screen's scale are always the current
//! ones. A view that is not enabled (a web page's) keeps NSView's answers.
//!
//! Elements are kept per (view, node) while the node is in the tree, so a
//! client (VoiceOver's cursor) keeps the same object across rebuilds; they
//! are released when their node leaves the tree. All of this runs on the
//! main thread, where AppKit asks.

// objc 0.2's `msg_send!` tests `feature = "cargo-clippy"`, which this
// toolchain no longer knows (the warning macos.rs shows at every call).
#![allow(unexpected_cfgs)]

use crate::ViewId;
use cocoa::base::{id, nil};
use cocoa::foundation::{NSPoint, NSRect, NSSize, NSString};
use objc::declare::ClassDecl;
use objc::runtime::{Class, Object, Sel, BOOL, NO, YES};
use objc::{class, msg_send, sel, sel_impl};
use rustkit_a11y::{AxAction, AxNode, AxSnapshot, Role};
use std::cell::RefCell;
use std::collections::HashMap;

const ELEMENT_VIEW_IVAR: &str = "rkAxView";
const ELEMENT_NODE_IVAR: &str = "rkAxNode";

thread_local! {
    /// The content views a client has asked, by raw ViewId (not retained;
    /// a view removes itself in `dealloc`).
    static VIEWS: RefCell<HashMap<u64, usize>> = RefCell::new(HashMap::new());
    /// The elements handed out, by (view, node), retained.
    static ELEMENTS: RefCell<HashMap<(u64, u64), usize>> = RefCell::new(HashMap::new());
}

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    fn NSAccessibilityPostNotification(element: id, notification: id);
}

unsafe fn ns_string(s: &str) -> id {
    let string = NSString::alloc(nil).init_str(s);
    msg_send![string, autorelease]
}

unsafe fn ns_array(items: &[id]) -> id {
    msg_send![class!(NSArray), arrayWithObjects: items.as_ptr() count: items.len()]
}

/// The macOS role for a node.
fn ax_role(node: &AxNode) -> &'static str {
    match node.role {
        Role::Button => "AXButton",
        Role::Checkbox | Role::Switch | Role::MenuItemCheckbox => "AXCheckBox",
        Role::Radio | Role::MenuItemRadio => "AXRadioButton",
        Role::Link => "AXLink",
        Role::TextBox | Role::SearchBox => "AXTextField",
        Role::ComboBox => "AXPopUpButton",
        Role::StaticText => "AXStaticText",
        Role::Heading => "AXHeading",
        Role::Img => "AXImage",
        Role::List | Role::Menu | Role::MenuBar | Role::Tree => "AXList",
        Role::Slider => "AXSlider",
        Role::ProgressBar => "AXProgressIndicator",
        Role::Separator => "AXSplitter",
        Role::TabList => "AXTabGroup",
        Role::Tab => "AXRadioButton",
        Role::MenuItem | Role::Option => "AXMenuItem",
        Role::Dialog | Role::AlertDialog => "AXGroup",
        Role::Table | Role::Grid => "AXTable",
        Role::Row => "AXRow",
        Role::Cell | Role::GridCell | Role::ColumnHeader | Role::RowHeader => "AXCell",
        _ => "AXGroup",
    }
}

fn ax_subrole(node: &AxNode) -> Option<&'static str> {
    match node.role {
        Role::Switch => Some("AXSwitch"),
        Role::Tab => Some("AXTabButton"),
        Role::Dialog => Some("AXApplicationDialog"),
        Role::AlertDialog => Some("AXApplicationAlertDialog"),
        Role::Navigation => Some("AXLandmarkNavigation"),
        Role::Main => Some("AXLandmarkMain"),
        Role::Complementary => Some("AXLandmarkComplementary"),
        _ => None,
    }
}

/// Roles whose name is `AXTitle` (a control's own label); the others carry
/// it as `AXDescription`. Static text's text is its `AXValue`.
fn titled(role: Role) -> bool {
    matches!(
        role,
        Role::Button
            | Role::Checkbox
            | Role::Switch
            | Role::Radio
            | Role::Link
            | Role::Heading
            | Role::Tab
            | Role::MenuItem
            | Role::MenuItemCheckbox
            | Role::MenuItemRadio
            | Role::Option
            | Role::ComboBox
    )
}

fn view_of(view: u64) -> Option<id> {
    VIEWS.with(|v| v.borrow().get(&view).map(|p| *p as id))
}

fn ivars(this: &Object) -> (u64, u64) {
    unsafe {
        (
            *this.get_ivar::<u64>(ELEMENT_VIEW_IVAR),
            *this.get_ivar::<u64>(ELEMENT_NODE_IVAR),
        )
    }
}

/// The node an element stands for, in its view's newest tree.
fn with_node<R>(this: &Object, f: impl FnOnce(&AxSnapshot, &AxNode) -> R) -> Option<R> {
    let (view, node) = ivars(this);
    crate::accessibility::note_accessibility_query(ViewId::from_raw(view));
    let tree = crate::accessibility_tree(ViewId::from_raw(view))?;
    let node = tree.get(node)?;
    Some(f(&tree, node))
}

/// The element for `node` of `view`, made the first time it is asked for.
fn element(view: u64, node: u64) -> id {
    if let Some(found) = ELEMENTS.with(|e| e.borrow().get(&(view, node)).copied()) {
        return found as id;
    }
    unsafe {
        let el: id = msg_send![element_class(), alloc];
        let el: id = msg_send![el, init];
        let obj = &mut *(el as *mut Object);
        obj.set_ivar::<u64>(ELEMENT_VIEW_IVAR, view);
        obj.set_ivar::<u64>(ELEMENT_NODE_IVAR, node);
        ELEMENTS.with(|e| e.borrow_mut().insert((view, node), el as usize));
        el
    }
}

/// A node's rect in screen coordinates (Cocoa's, bottom-left origin).
fn screen_rect(view: u64, node: &AxNode) -> NSRect {
    let zero = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0));
    let Some(ns_view) = view_of(view) else {
        return zero;
    };
    unsafe {
        let window: id = msg_send![ns_view, window];
        if window == nil {
            return zero;
        }
        let bounds: NSRect = msg_send![ns_view, bounds];
        let flipped: BOOL = msg_send![ns_view, isFlipped];
        let r = node.rect;
        let y = if flipped == YES {
            r.y as f64
        } else {
            bounds.size.height - r.y as f64 - r.height as f64
        };
        let local = NSRect::new(
            NSPoint::new(bounds.origin.x + r.x as f64, bounds.origin.y + y),
            NSSize::new(r.width as f64, r.height as f64),
        );
        let in_window: NSRect = msg_send![ns_view, convertRect: local toView: nil];
        msg_send![window, convertRectToScreen: in_window]
    }
}

/// A screen point (Cocoa's) in the view's top-left coordinates.
fn view_point(ns_view: id, point: NSPoint) -> Option<(f32, f32)> {
    unsafe {
        let window: id = msg_send![ns_view, window];
        if window == nil {
            return None;
        }
        let rect = NSRect::new(point, NSSize::new(0.0, 0.0));
        let in_window: NSRect = msg_send![window, convertRectFromScreen: rect];
        let local: NSPoint = msg_send![ns_view, convertPoint: in_window.origin fromView: nil];
        let bounds: NSRect = msg_send![ns_view, bounds];
        let flipped: BOOL = msg_send![ns_view, isFlipped];
        let y = if flipped == YES {
            local.y - bounds.origin.y
        } else {
            bounds.size.height - (local.y - bounds.origin.y)
        };
        Some(((local.x - bounds.origin.x) as f32, y as f32))
    }
}

fn children_array(view: u64, tree: &AxSnapshot, ids: &[u64]) -> id {
    let items: Vec<id> = ids
        .iter()
        .filter(|c| tree.get(**c).is_some())
        .map(|c| element(view, *c))
        .collect();
    unsafe { ns_array(&items) }
}

fn queue(this: &Object, make: impl FnOnce(u64) -> AxAction) {
    let (view, node) = ivars(this);
    crate::push_accessibility_action(ViewId::from_raw(view), make(node));
    wake_main_loop();
}

/// The page hears the action on the app's next turn; make sure there is one
/// (the request that brought it already woke the run loop, so this is cheap
/// insurance).
fn wake_main_loop() {
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRunLoopGetMain() -> *mut std::ffi::c_void;
        fn CFRunLoopWakeUp(rl: *mut std::ffi::c_void);
    }
    unsafe { CFRunLoopWakeUp(CFRunLoopGetMain()) };
}

// ── the element class ─────────────────────────────────────────────────────

fn element_class() -> &'static Class {
    static REGISTER: std::sync::Once = std::sync::Once::new();
    REGISTER.call_once(|| {
        let superclass = Class::get("NSAccessibilityElement").expect("NSAccessibilityElement");
        let mut decl =
            ClassDecl::new("RustKitAxElement", superclass).expect("register RustKitAxElement");
        decl.add_ivar::<u64>(ELEMENT_VIEW_IVAR);
        decl.add_ivar::<u64>(ELEMENT_NODE_IVAR);

        extern "C" fn is_element(_this: &Object, _sel: Sel) -> BOOL {
            YES
        }
        extern "C" fn role(this: &Object, _sel: Sel) -> id {
            let role = with_node(this, |_, n| ax_role(n)).unwrap_or("AXUnknown");
            unsafe { ns_string(role) }
        }
        extern "C" fn subrole(this: &Object, _sel: Sel) -> id {
            match with_node(this, |_, n| ax_subrole(n)).flatten() {
                Some(s) => unsafe { ns_string(s) },
                None => nil,
            }
        }
        extern "C" fn title(this: &Object, _sel: Sel) -> id {
            match with_node(this, |_, n| {
                (titled(n.role) && !n.name.is_empty()).then(|| n.name.clone())
            })
            .flatten()
            {
                Some(s) => unsafe { ns_string(&s) },
                None => nil,
            }
        }
        extern "C" fn label(this: &Object, _sel: Sel) -> id {
            match with_node(this, |_, n| {
                (!titled(n.role) && !n.name.is_empty()).then(|| n.name.clone())
            })
            .flatten()
            {
                Some(s) => unsafe { ns_string(&s) },
                None => nil,
            }
        }
        extern "C" fn value(this: &Object, _sel: Sel) -> id {
            let value = with_node(this, |_, n| {
                (n.checked.map(|c| c.as_number()), n.value.clone())
            });
            unsafe {
                match value {
                    Some((Some(number), _)) => msg_send![class!(NSNumber), numberWithInt: number],
                    Some((None, Some(text))) => ns_string(&text),
                    _ => nil,
                }
            }
        }
        extern "C" fn frame(this: &Object, _sel: Sel) -> NSRect {
            let (view, _) = ivars(this);
            with_node(this, |_, n| screen_rect(view, n))
                .unwrap_or_else(|| NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0)))
        }
        extern "C" fn parent(this: &Object, _sel: Sel) -> id {
            let (view, node) = ivars(this);
            let parent = with_node(this, |tree, _| {
                let parent = tree.parent(node)?;
                (Some(parent) != tree.root().map(|r| r.id)).then_some(parent)
            })
            .flatten();
            match parent {
                Some(p) => element(view, p),
                None => view_of(view).unwrap_or(nil),
            }
        }
        extern "C" fn children(this: &Object, _sel: Sel) -> id {
            let (view, _) = ivars(this);
            with_node(this, |tree, n| children_array(view, tree, &n.children))
                .unwrap_or_else(|| unsafe { ns_array(&[]) })
        }
        extern "C" fn window(this: &Object, _sel: Sel) -> id {
            let (view, _) = ivars(this);
            match view_of(view) {
                Some(v) => unsafe { msg_send![v, window] },
                None => nil,
            }
        }
        extern "C" fn enabled(this: &Object, _sel: Sel) -> BOOL {
            if with_node(this, |_, n| n.disabled).unwrap_or(false) {
                NO
            } else {
                YES
            }
        }
        extern "C" fn focused(this: &Object, _sel: Sel) -> BOOL {
            if with_node(this, |_, n| n.focused).unwrap_or(false) {
                YES
            } else {
                NO
            }
        }
        extern "C" fn set_focused(this: &Object, _sel: Sel, on: BOOL) {
            let focusable = with_node(this, |_, n| n.focusable).unwrap_or(false);
            if on == YES && focusable {
                queue(this, AxAction::Focus);
            }
        }
        extern "C" fn press(this: &Object, _sel: Sel) -> BOOL {
            let pressable =
                with_node(this, |_, n| n.is_pressable() || n.focusable).unwrap_or(false);
            if !pressable {
                return NO;
            }
            queue(this, AxAction::Press);
            YES
        }
        extern "C" fn action_names(this: &Object, _sel: Sel) -> id {
            let pressable =
                with_node(this, |_, n| n.is_pressable() || n.focusable).unwrap_or(false);
            unsafe {
                let mut names = vec![ns_string("AXScrollToVisible")];
                if pressable {
                    names.insert(0, ns_string("AXPress"));
                }
                ns_array(&names)
            }
        }
        extern "C" fn perform_action(this: &Object, _sel: Sel, action: id) {
            let name = unsafe { crate::macos::ns_string_to_rust(action) };
            match name.as_str() {
                "AXPress" => {
                    press(this, sel!(accessibilityPerformPress));
                }
                "AXScrollToVisible" => queue(this, AxAction::ScrollIntoView),
                _ => {}
            }
        }
        extern "C" fn hit_test(this: &Object, _sel: Sel, point: NSPoint) -> id {
            let (view, _) = ivars(this);
            let Some(ns_view) = view_of(view) else {
                return nil;
            };
            match view_point(ns_view, point).and_then(|(x, y)| {
                crate::accessibility_tree(ViewId::from_raw(view))
                    .and_then(|t| t.hit(x, y).map(|n| n.id))
            }) {
                Some(node) => element(view, node),
                None => this as *const Object as id,
            }
        }
        extern "C" fn focused_element(this: &Object, _sel: Sel) -> id {
            let (view, _) = ivars(this);
            // The focus as it is now: a tree from before it moved is wrong.
            match crate::accessibility_tree_now(ViewId::from_raw(view)).and_then(|t| t.focused) {
                Some(node) => element(view, node),
                None => this as *const Object as id,
            }
        }

        unsafe {
            decl.add_method(
                sel!(isAccessibilityElement),
                is_element as extern "C" fn(&Object, Sel) -> BOOL,
            );
            decl.add_method(
                sel!(accessibilityRole),
                role as extern "C" fn(&Object, Sel) -> id,
            );
            decl.add_method(
                sel!(accessibilitySubrole),
                subrole as extern "C" fn(&Object, Sel) -> id,
            );
            decl.add_method(
                sel!(accessibilityTitle),
                title as extern "C" fn(&Object, Sel) -> id,
            );
            decl.add_method(
                sel!(accessibilityLabel),
                label as extern "C" fn(&Object, Sel) -> id,
            );
            decl.add_method(
                sel!(accessibilityValue),
                value as extern "C" fn(&Object, Sel) -> id,
            );
            decl.add_method(
                sel!(accessibilityFrame),
                frame as extern "C" fn(&Object, Sel) -> NSRect,
            );
            decl.add_method(
                sel!(accessibilityParent),
                parent as extern "C" fn(&Object, Sel) -> id,
            );
            decl.add_method(
                sel!(accessibilityChildren),
                children as extern "C" fn(&Object, Sel) -> id,
            );
            decl.add_method(
                sel!(accessibilityWindow),
                window as extern "C" fn(&Object, Sel) -> id,
            );
            decl.add_method(
                sel!(accessibilityTopLevelUIElement),
                window as extern "C" fn(&Object, Sel) -> id,
            );
            decl.add_method(
                sel!(isAccessibilityEnabled),
                enabled as extern "C" fn(&Object, Sel) -> BOOL,
            );
            decl.add_method(
                sel!(isAccessibilityFocused),
                focused as extern "C" fn(&Object, Sel) -> BOOL,
            );
            decl.add_method(
                sel!(setAccessibilityFocused:),
                set_focused as extern "C" fn(&Object, Sel, BOOL),
            );
            decl.add_method(
                sel!(accessibilityPerformPress),
                press as extern "C" fn(&Object, Sel) -> BOOL,
            );
            decl.add_method(
                sel!(accessibilityActionNames),
                action_names as extern "C" fn(&Object, Sel) -> id,
            );
            decl.add_method(
                sel!(accessibilityPerformAction:),
                perform_action as extern "C" fn(&Object, Sel, id),
            );
            decl.add_method(
                sel!(accessibilityHitTest:),
                hit_test as extern "C" fn(&Object, Sel, NSPoint) -> id,
            );
            decl.add_method(
                sel!(accessibilityFocusedUIElement),
                focused_element as extern "C" fn(&Object, Sel) -> id,
            );
        }
        decl.register();
    });
    Class::get("RustKitAxElement").expect("RustKitAxElement registered")
}

// ── the content view's side ───────────────────────────────────────────────

/// The view's own id, and whether it serves a tree. A view that does is
/// remembered so its elements can find it.
fn enabled_view(this: &Object) -> Option<u64> {
    let view = crate::macos::view_id_of_object(this);
    // Any view's question counts, a page's too: it starts the trees of the
    // enabled views shown in its window before the keyboard reaches one of
    // them (the chrome, from the page). Other windows' views are left be.
    note_window_views(this, view);
    crate::accessibility::note_accessibility_query(view);
    if !crate::accessibility_enabled(view) {
        return None;
    }
    VIEWS.with(|v| {
        v.borrow_mut()
            .insert(view.raw(), this as *const Object as usize)
    });
    Some(view.raw())
}

/// Record the window of every RustKit content view in `this`'s window
/// (`None` for a hidden one), so a question to `this` reaches exactly the
/// views shown beside it. A view in no window is in none.
fn note_window_views(this: &Object, view: ViewId) {
    unsafe {
        let window: id = msg_send![this, window];
        if window == nil {
            crate::set_accessibility_window(view, None);
            return;
        }
        let Some(class) = Class::get("RustKitContentView") else {
            return;
        };
        let mut stack: Vec<id> = vec![msg_send![window, contentView]];
        while let Some(v) = stack.pop() {
            if v == nil {
                continue;
            }
            let ours: BOOL = msg_send![v, isKindOfClass: class];
            if ours == YES {
                let hidden: BOOL = msg_send![v, isHiddenOrHasHiddenAncestor];
                let key = (hidden == NO).then_some(window as usize as u64);
                crate::set_accessibility_window(crate::macos::view_id_of_object(&*v), key);
            }
            let subviews: id = msg_send![v, subviews];
            let count: usize = msg_send![subviews, count];
            for i in 0..count {
                stack.push(msg_send![subviews, objectAtIndex: i]);
            }
        }
    }
}

/// The tree `view` holds, or, before it holds one, one its page builds for
/// the question (instead of answering as an empty view).
fn tree_or_build(view: u64) -> Option<std::sync::Arc<AxSnapshot>> {
    let view = ViewId::from_raw(view);
    crate::accessibility_tree(view).or_else(|| crate::accessibility_tree_now(view))
}

/// Add the accessibility answers to `RustKitContentView`'s class: an
/// enabled view is an `AXGroup` holding its page's tree; any other keeps
/// NSView's answers.
pub(crate) fn add_view_methods(decl: &mut ClassDecl) {
    fn superclass() -> &'static Class {
        Class::get("NSView").expect("NSView class")
    }
    extern "C" fn is_element(this: &Object, _sel: Sel) -> BOOL {
        if enabled_view(this).is_some() {
            return YES;
        }
        unsafe { msg_send![super(this, superclass()), isAccessibilityElement] }
    }
    extern "C" fn role(this: &Object, _sel: Sel) -> id {
        if enabled_view(this).is_some() {
            return unsafe { ns_string("AXGroup") };
        }
        unsafe { msg_send![super(this, superclass()), accessibilityRole] }
    }
    extern "C" fn children(this: &Object, _sel: Sel) -> id {
        let Some(view) = enabled_view(this) else {
            return unsafe { msg_send![super(this, superclass()), accessibilityChildren] };
        };
        match tree_or_build(view) {
            Some(tree) => {
                let top = tree.root().map(|r| r.children.clone()).unwrap_or_default();
                children_array(view, &tree, &top)
            }
            None => unsafe { ns_array(&[]) },
        }
    }
    extern "C" fn hit_test(this: &Object, _sel: Sel, point: NSPoint) -> id {
        let Some(view) = enabled_view(this) else {
            return unsafe { msg_send![super(this, superclass()), accessibilityHitTest: point] };
        };
        let me = this as *const Object as id;
        match view_point(me, point)
            .and_then(|(x, y)| tree_or_build(view).and_then(|t| t.hit(x, y).map(|n| n.id)))
        {
            Some(node) => element(view, node),
            None => me,
        }
    }
    extern "C" fn focused_element(this: &Object, _sel: Sel) -> id {
        let Some(view) = enabled_view(this) else {
            return unsafe { msg_send![super(this, superclass()), accessibilityFocusedUIElement] };
        };
        // The focus as it is now, built for the question when need be: the
        // view's first question (Cmd+L moved the keyboard here) has no tree
        // sent yet, and one sent before the focus moved is wrong.
        match crate::accessibility_tree_now(ViewId::from_raw(view)).and_then(|t| t.focused) {
            Some(node) => element(view, node),
            None => this as *const Object as id,
        }
    }
    extern "C" fn dealloc(this: &mut Object, _sel: Sel) {
        let view = crate::macos::view_id_of_object(this).raw();
        forget_view(view);
        // A page's view has an entry once its window was recorded.
        crate::retire_accessibility(ViewId::from_raw(view));
        unsafe {
            let _: () = msg_send![super(this, superclass()), dealloc];
        }
    }
    unsafe {
        decl.add_method(
            sel!(isAccessibilityElement),
            is_element as extern "C" fn(&Object, Sel) -> BOOL,
        );
        decl.add_method(
            sel!(accessibilityRole),
            role as extern "C" fn(&Object, Sel) -> id,
        );
        decl.add_method(
            sel!(accessibilityChildren),
            children as extern "C" fn(&Object, Sel) -> id,
        );
        decl.add_method(
            sel!(accessibilityHitTest:),
            hit_test as extern "C" fn(&Object, Sel, NSPoint) -> id,
        );
        decl.add_method(
            sel!(accessibilityFocusedUIElement),
            focused_element as extern "C" fn(&Object, Sel) -> id,
        );
        decl.add_method(sel!(dealloc), dealloc as extern "C" fn(&mut Object, Sel));
    }
}

/// Drop what is kept for `view`: its elements are released.
pub(crate) fn forget_view(view: u64) {
    VIEWS.with(|v| v.borrow_mut().remove(&view));
    let gone: Vec<usize> = ELEMENTS.with(|e| {
        let mut map = e.borrow_mut();
        let keys: Vec<(u64, u64)> = map.keys().filter(|(v, _)| *v == view).copied().collect();
        keys.into_iter().filter_map(|k| map.remove(&k)).collect()
    });
    for el in gone {
        unsafe {
            let _: () = msg_send![el as id, release];
        }
    }
}

/// The page sent a new tree for `view` (or none): release the elements of
/// nodes that left it and tell a listening client what changed (the focus,
/// a value, the layout). Nothing for a view no client has asked.
pub(crate) fn tree_changed(view: ViewId, old: Option<&AxSnapshot>, new: Option<&AxSnapshot>) {
    let raw = view.raw();
    let Some(ns_view) = view_of(raw) else { return };
    let gone: Vec<usize> = ELEMENTS.with(|e| {
        let mut map = e.borrow_mut();
        let keys: Vec<(u64, u64)> = map
            .keys()
            .filter(|(v, n)| *v == raw && new.is_none_or(|t| t.get(*n).is_none()))
            .copied()
            .collect();
        keys.into_iter().filter_map(|k| map.remove(&k)).collect()
    });
    let Some(new) = new else {
        release_all(gone);
        return;
    };
    unsafe {
        let post = |el: id, name: &str| NSAccessibilityPostNotification(el, ns_string(name));
        let focus_moved = old.and_then(|o| o.focused) != new.focused;
        if focus_moved {
            if let Some(node) = new.focused {
                post(element(raw, node), "AXFocusedUIElementChanged");
            }
        }
        if let Some(old) = old {
            for node in new.nodes() {
                let Some(before) = old.get(node.id) else {
                    continue;
                };
                if before.checked != node.checked || before.value != node.value {
                    post(element(raw, node.id), "AXValueChanged");
                }
            }
        }
        let shape = |t: &AxSnapshot| t.nodes().iter().map(|n| (n.id, n.rect)).collect::<Vec<_>>();
        if old.is_none_or(|o| shape(o) != shape(new)) {
            post(ns_view, "AXLayoutChanged");
        }
    }
    release_all(gone);
}

fn release_all(elements: Vec<usize>) {
    for el in elements {
        unsafe {
            let _: () = msg_send![el as id, release];
        }
    }
}
