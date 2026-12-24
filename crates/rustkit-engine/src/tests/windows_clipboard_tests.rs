//! On Windows, an engine told to use the system clipboard (`EngineConfig::system_clipboard`) uses the
//! Windows clipboard, as a macOS one uses `NSPasteboard`. Every engine in the process then shares one
//! clipboard, and so do other programs: what is copied in one tab's engine can be pasted in another's.
//!
//! These tests write to the real clipboard. They put back the text that was there, and they do nothing
//! (and say so) when the clipboard holds something that is not text, which they could not put back.
//!
//! Text on the Windows clipboard ends its lines with CR LF ("Standard Clipboard Formats",
//! `CF_UNICODETEXT`: "Each line ends with a carriage return/linefeed (CR-LF) combination"); the engine's
//! text ends them with LF.
//!
//! Run by `cargo test -p rustkit-engine --lib --features headless windows_clipboard` on Windows (the
//! hiwave-windows engine suite).

use super::*;
use std::sync::Mutex;
use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};

/// One test at a time: the clipboard is the whole machine's.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const CF_TEXT: u32 = 1;
const CF_OEMTEXT: u32 = 7;
const CF_UNICODETEXT: u32 = 13;
const CF_LOCALE: u32 = 16;

fn opened() -> bool {
    for _ in 0..100 {
        // SAFETY: no window owns the clipboard for this call; it is closed by the caller.
        if unsafe { OpenClipboard(HWND::default()) }.is_ok() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    false
}

/// The clipboard's text exactly as Windows holds it, and whether it holds anything that is not text.
fn raw() -> (Option<String>, bool) {
    assert!(opened(), "the clipboard opens");
    let mut other = false;
    let mut format = 0;
    let mut text = None;
    // SAFETY: the clipboard is open on this thread. The handle from `GetClipboardData` is the
    // clipboard's own; it is locked only while it is read, and `GlobalSize` bounds the read.
    unsafe {
        loop {
            format = EnumClipboardFormats(format);
            match format {
                0 => break,
                CF_TEXT | CF_OEMTEXT | CF_UNICODETEXT | CF_LOCALE => {}
                _ => other = true,
            }
        }
        if let Ok(handle) = GetClipboardData(CF_UNICODETEXT) {
            let memory = HGLOBAL(handle.0);
            let start = GlobalLock(memory) as *const u16;
            if !start.is_null() {
                let units = std::slice::from_raw_parts(start, GlobalSize(memory) / 2);
                let len = units.iter().position(|&u| u == 0).unwrap_or(units.len());
                text = Some(String::from_utf16_lossy(&units[..len]));
                let _ = GlobalUnlock(memory);
            }
        }
        let _ = CloseClipboard();
    }
    (text, other)
}

/// Put `text` on the clipboard as it is, or empty the clipboard.
fn set_raw(text: Option<&str>) {
    assert!(opened(), "the clipboard opens");
    // SAFETY: the clipboard is open on this thread. The memory is this function's until
    // `SetClipboardData` takes it, and it holds every unit that is copied in.
    unsafe {
        let _ = EmptyClipboard();
        if let Some(text) = text {
            let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let memory = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2).expect("memory");
            let start = GlobalLock(memory) as *mut u16;
            std::ptr::copy_nonoverlapping(units.as_ptr(), start, units.len());
            let _ = GlobalUnlock(memory);
            SetClipboardData(CF_UNICODETEXT, HANDLE(memory.0)).expect("the clipboard takes the text");
        }
        let _ = CloseClipboard();
    }
}

/// Run `test` with the clipboard to itself, then put back the text that was there. Does nothing when
/// the clipboard holds something that is not text.
fn with_the_clipboard(test: impl FnOnce()) {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let (before, other) = raw();
    if other {
        eprintln!("NOT RUN: the clipboard holds something that is not text, which this test could not put back");
        return;
    }
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(test));
    set_raw(before.as_deref());
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}

fn config() -> EngineConfig {
    EngineConfig { system_clipboard: true, ..EngineConfig::default() }
}

const PAGE: &str =
    r#"<html><body style="margin:0"><input id="q" value="copied in one tab"><input id="e"></body></html>"#;

fn page() -> (Engine, EngineViewId) {
    let mut engine = Engine::new_page(config(), None, Arc::new(AtomicU64::new(0))).expect("engine");
    let id = engine.create_page_view(Bounds::new(0, 0, 800, 600)).expect("page view");
    engine.load_html(id, PAGE).expect("load_html");
    (engine, id)
}

fn focus(engine: &mut Engine, id: EngineViewId, el: &str) {
    engine.execute_script(id, &format!("document.getElementById('{el}').focus()")).expect("script");
    assert!(engine.focused_node(id).is_some(), "{el} focused");
}

/// The command key and a letter, as the window sends it.
fn chord(engine: &mut Engine, id: EngineViewId, letter: &str) -> bool {
    engine.handle_text_key(id, 0, letter, true, false, false)
}

#[test]
fn text_copied_in_one_engine_is_pasted_in_another_on_another_thread() {
    with_the_clipboard(|| {
        set_raw(None);
        let (mut first, id) = page();
        focus(&mut first, id, "q");
        assert!(chord(&mut first, id, "a"));
        chord(&mut first, id, "c");
        // A second tab: its own engine, on its own thread.
        let pasted = std::thread::spawn(|| {
            let (mut second, id) = page();
            focus(&mut second, id, "e");
            assert!(chord(&mut second, id, "v"), "paste is handled");
            second.execute_script(id, "document.getElementById('e').value").expect("script")
        })
        .join()
        .expect("the second tab's thread");
        assert!(pasted.contains("copied in one tab"), "the second engine pasted {pasted}");
        // And an engine with no page at all (the browser's own) reads the same text.
        let third = Engine::new_page(config(), None, Arc::new(AtomicU64::new(0))).expect("engine");
        assert_eq!(third.clipboard().read_text().as_deref(), Some("copied in one tab"));
        assert_eq!(raw().0.as_deref(), Some("copied in one tab"), "and so does any other program");
    });
}

#[test]
fn text_is_on_the_windows_clipboard_with_windows_line_ends_and_comes_back_without() {
    with_the_clipboard(|| {
        let engine = Engine::new_page(config(), None, Arc::new(AtomicU64::new(0))).expect("engine");
        let clipboard = engine.clipboard();
        for (ours, windows) in [
            ("one\ntwo\n", "one\r\ntwo\r\n"),
            ("already\r\nright", "already\r\nright"),
            ("caf\u{e9} \u{1f30a} \u{65e5}\u{672c}", "caf\u{e9} \u{1f30a} \u{65e5}\u{672c}"),
            ("", ""),
        ] {
            clipboard.write_text(ours);
            assert_eq!(raw().0.as_deref(), Some(windows), "what Windows holds for {ours:?}");
            assert_eq!(clipboard.read_text().as_deref(), Some(ours.replace("\r\n", "\n").as_str()));
        }
        // Text another program put there, and a clipboard with no text.
        set_raw(Some("from\r\nelsewhere"));
        assert_eq!(clipboard.read_text().as_deref(), Some("from\nelsewhere"));
        set_raw(None);
        assert_eq!(clipboard.read_text(), None);
    });
}

/// What another program copied may be on the clipboard in several forms (text, a picture, markup).
/// Copying text replaces all of it: none of the old forms stays beside the new text.
#[test]
fn copying_replaces_everything_that_was_on_the_clipboard() {
    with_the_clipboard(|| {
        // SAFETY: the name is a zero-ended constant.
        let other = unsafe { RegisterClipboardFormatW(windows::core::w!("HiWave clipboard test")) };
        assert_ne!(other, 0, "a format of the test's own");
        assert!(opened(), "the clipboard opens");
        // SAFETY: the clipboard is open on this thread; the memory is the clipboard's once it is set.
        unsafe {
            let _ = EmptyClipboard();
            let memory = GlobalAlloc(GMEM_MOVEABLE, 4).expect("memory");
            SetClipboardData(other, HANDLE(memory.0)).expect("the clipboard takes the other form");
            let _ = CloseClipboard();
        }
        assert!(raw().1, "something that is not text is on the clipboard");
        let engine = Engine::new_page(config(), None, Arc::new(AtomicU64::new(0))).expect("engine");
        engine.clipboard().write_text("new");
        assert_eq!(raw(), (Some("new".to_string()), false), "only the new text is left");
    });
}

#[test]
fn an_engine_not_told_to_keeps_its_own_clipboard() {
    with_the_clipboard(|| {
        set_raw(Some("the user's"));
        let engine = Engine::new_page(EngineConfig::default(), None, Arc::new(AtomicU64::new(0))).expect("engine");
        engine.clipboard().write_text("a test's");
        assert_eq!(raw().0.as_deref(), Some("the user's"));
    });
}
