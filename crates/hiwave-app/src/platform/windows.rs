//! Windows platform implementation
//!
//! Supports two WebView engines:
//! - WebView2 (default): Chromium-based, less aggressive with popups
//! - RustKit (optional): Pure Rust browser engine
//!
//! The native menu is optional but provides a consistent user experience.

use super::{
    is_definitely_popup, is_legitimate_navigation, PlatformCapabilities, PlatformError,
    PlatformManager, PlatformResult, WebViewEngine,
};
use muda::Menu;
use std::ffi::OsStr;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use tao::window::Window;
use tracing::debug;

/// Explorer's argument to open a folder with `path` selected. It needs backslashes (with forward
/// slashes it opens another folder), and quotes so that a comma in the name is part of the name.
/// A Windows file name cannot hold a quote.
fn explorer_select_argument(path: &str) -> String {
    format!("/select,\"{}\"", path.replace('/', "\\"))
}

/// Windows platform manager
pub struct WindowsPlatform {
    capabilities: PlatformCapabilities,
}

impl WindowsPlatform {
    pub fn new() -> Self {
        let default_download_dir = dirs::download_dir().unwrap_or_else(|| {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("Downloads")
        });

        // Detect which WebView engine to use based on feature flags
        #[cfg(feature = "rustkit")]
        let webview_engine = WebViewEngine::RustKit;

        #[cfg(not(feature = "rustkit"))]
        let webview_engine = WebViewEngine::WebView2;

        Self {
            capabilities: PlatformCapabilities {
                native_menu_required_for_clipboard: false,
                supports_file_selection_in_folder: true,
                webview_engine,
                default_download_dir,
                platform_name: "Windows",
            },
        }
    }

    /// Check if using RustKit engine
    #[allow(dead_code)]
    pub fn is_using_rustkit(&self) -> bool {
        matches!(self.capabilities.webview_engine, WebViewEngine::RustKit)
    }

    /// Check if using WebView2 (Chromium) engine
    #[allow(dead_code)]
    pub fn is_using_webview2(&self) -> bool {
        matches!(self.capabilities.webview_engine, WebViewEngine::WebView2)
    }
}

impl Default for WindowsPlatform {
    fn default() -> Self {
        Self::new()
    }
}

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(reserved: *mut std::ffi::c_void, mode: u32) -> i32;
    fn CoUninitialize();
}
const COINIT_APARTMENTTHREADED: u32 = 0x2;
const COINIT_DISABLE_OLE1DDE: u32 = 0x4;

/// COM on this thread for one `ShellExecuteW` call, as its documentation asks: the program for an
/// address or a file may be started through a shell extension that needs it. A thread that
/// already has COM keeps what it has, and is left as it was found.
struct ComForShell {
    /// This start is to be matched by `CoUninitialize`.
    started: bool,
}

impl ComForShell {
    fn start() -> Self {
        // SAFETY: the reserved pointer is null as required. A success (also "already started in
        // this mode") is matched by the `CoUninitialize` in `drop`; a refusal (the thread has
        // COM in the other mode) is not.
        let code = unsafe {
            CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
        };
        Self { started: code >= 0 }
    }
}

impl Drop for ComForShell {
    fn drop(&mut self) {
        if self.started {
            // SAFETY: matches the successful `CoInitializeEx` of `start` on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// Open `what` (an address or a file) with the program Windows has for it.
fn shell_open(what: &OsStr) -> Result<(), String> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            window: *mut c_void,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show: i32,
        ) -> isize;
    }
    const SW_SHOWNORMAL: i32 = 1;
    let wide = |s: &OsStr| -> Vec<u16> { s.encode_wide().chain([0]).collect() };
    if what.encode_wide().any(|unit| unit == 0) {
        return Err("it contains a NUL".into());
    }
    let (operation, file) = (wide(OsStr::new("open")), wide(what));
    let _com = ComForShell::start();
    // SAFETY: both strings end in NUL and live past the call; the null pointers are allowed.
    let code = unsafe {
        let null = std::ptr::null();
        ShellExecuteW(std::ptr::null_mut(), operation.as_ptr(), file.as_ptr(), null, null, SW_SHOWNORMAL)
    };
    // Over 32 is success; the rest are error codes.
    if code > 32 { Ok(()) } else { Err(format!("ShellExecute error {code}")) }
}

impl PlatformManager for WindowsPlatform {
    fn initialize_menu(&self, window: &Window, menu: &Menu) -> PlatformResult<()> {
        // Initialize menu for the window's HWND
        // Note: On Windows, we need the raw window handle
        #[cfg(target_os = "windows")]
        {
            use tao::platform::windows::WindowExtWindows;
            unsafe {
                menu.init_for_hwnd(window.hwnd() as _).map_err(|e| {
                    PlatformError::MenuInitFailed(format!("HWND init failed: {}", e))
                })?;
            }
        }

        debug!("Windows menu initialized successfully");
        Ok(())
    }

    fn open_external(&self, url: &str) -> PlatformResult<()> {
        debug!("Opening external URL: {}", url);

        shell_open(OsStr::new(url)).map_err(|e| PlatformError::OpenExternalFailed(format!("{}: {}", url, e)))
    }

    fn open_file(&self, path: &Path) -> PlatformResult<()> {
        if !path.exists() {
            return Err(PlatformError::FileNotFound(path.to_path_buf()));
        }

        debug!("Opening file: {:?}", path);

        shell_open(path.as_os_str()).map_err(|e| PlatformError::OpenFileFailed(format!("{:?}: {}", path, e)))
    }

    fn show_in_folder(&self, path: &Path) -> PlatformResult<()> {
        if !path.exists() {
            return Err(PlatformError::FileNotFound(path.to_path_buf()));
        }

        debug!("Showing in Explorer: {:?}", path);

        // Convert path to string
        let path_str = path.to_str().ok_or_else(|| {
            PlatformError::ShowInFolderFailed("Path contains invalid Unicode".to_string())
        })?;

        // Use explorer /select to open folder and select the file
        Command::new("explorer")
            .raw_arg(explorer_select_argument(path_str))
            .spawn()
            .map_err(|e| PlatformError::ShowInFolderFailed(format!("{:?}: {}", path, e)))?;

        Ok(())
    }

    fn capabilities(&self) -> &PlatformCapabilities {
        &self.capabilities
    }

    fn should_open_as_tab(&self, url: &str, _initiating_url: Option<&str>) -> bool {
        // Quick rejection for obvious popups (applies to both engines)
        if is_definitely_popup(url) {
            debug!("Blocking popup (definitely): {}", url);
            return false;
        }

        // Block about: and data: URLs
        if url == "about:blank" || url == "about:srcdoc" || url.starts_with("data:") {
            debug!("Blocking about/data URL: {}", url);
            return false;
        }

        // Block javascript: URLs
        if url.starts_with("javascript:") {
            debug!("Blocking javascript URL: {}", url);
            return false;
        }

        // Standard blocking patterns
        let blocked_patterns = [
            "googlesyndication.com",
            "doubleclick.net",
            "googleadservices.com",
            "facebook.com/tr",
        ];

        let url_lower = url.to_lowercase();
        for pattern in blocked_patterns {
            if url_lower.contains(pattern) {
                debug!("Blocking URL matching pattern '{}': {}", pattern, url);
                return false;
            }
        }

        // Allow if it looks legitimate
        if is_legitimate_navigation(url) {
            return true;
        }

        // WebView2: more permissive (allow by default)
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_windows_capabilities() {
        let platform = WindowsPlatform::new();
        let caps = platform.capabilities();

        assert!(!caps.native_menu_required_for_clipboard);
        assert!(caps.supports_file_selection_in_folder);
        assert_eq!(caps.platform_name, "Windows");

        // Engine depends on feature flag
        #[cfg(feature = "rustkit")]
        assert_eq!(caps.webview_engine, WebViewEngine::RustKit);

        #[cfg(not(feature = "rustkit"))]
        assert_eq!(caps.webview_engine, WebViewEngine::WebView2);
    }

    #[test]
    fn test_should_open_as_tab_blocks_popups() {
        let platform = WindowsPlatform::new();

        // Should block on all engines
        assert!(!platform.should_open_as_tab("about:blank", None));
        assert!(!platform.should_open_as_tab("javascript:void(0)", None));
        assert!(!platform.should_open_as_tab("https://doubleclick.net/ad", None));
    }

    #[test]
    fn test_should_open_as_tab_allows_legitimate() {
        let platform = WindowsPlatform::new();

        // Should allow legitimate URLs
        assert!(platform.should_open_as_tab("https://github.com/pureflow", None));
        assert!(platform.should_open_as_tab("https://example.com/page", None));
    }

    const COINIT_MULTITHREADED: u32 = 0x0;

    /// Whether COM is started on this thread in single-threaded mode: Windows then refuses a
    /// start in the other mode.
    fn com_is_single_threaded_here() -> bool {
        const RPC_E_CHANGED_MODE: i32 = 0x8001_0106_u32 as i32;
        // SAFETY: a successful start is matched at once.
        let code = unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT_MULTITHREADED) };
        if code >= 0 {
            unsafe { CoUninitialize() };
        }
        code == RPC_E_CHANGED_MODE
    }

    #[test]
    fn the_opener_has_com_for_its_call_and_leaves_the_thread_as_it_found_it() {
        std::thread::spawn(|| {
            assert!(!com_is_single_threaded_here(), "a new thread has no COM of its own");
            {
                let _com = ComForShell::start();
                assert!(com_is_single_threaded_here(), "during the call");
            }
            assert!(!com_is_single_threaded_here(), "after the call");
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_thread_with_com_in_the_other_mode_keeps_it() {
        std::thread::spawn(|| {
            // SAFETY: matched by the `CoUninitialize` at the end of this thread.
            assert!(unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT_MULTITHREADED) } >= 0);
            {
                let com = ComForShell::start();
                assert!(!com.started, "nothing to undo");
                assert!(!com_is_single_threaded_here(), "the thread's mode is unchanged during the call");
            }
            assert!(!com_is_single_threaded_here(), "and after it");
            unsafe { CoUninitialize() };
        })
        .join()
        .unwrap();
    }

    #[test]
    fn text_with_a_nul_inside_is_not_handed_to_the_shell() {
        assert_eq!(shell_open(OsStr::new("https://example.com/\0calc.exe")), Err("it contains a NUL".to_string()));
    }

    #[test]
    fn test_engine_detection_helpers() {
        let platform = WindowsPlatform::new();

        #[cfg(feature = "rustkit")]
        {
            assert!(platform.is_using_rustkit());
            assert!(!platform.is_using_webview2());
        }

        #[cfg(not(feature = "rustkit"))]
        {
            assert!(!platform.is_using_rustkit());
            assert!(platform.is_using_webview2());
        }
    }
}

#[cfg(test)]
mod explorer_argument_tests {
    use super::explorer_select_argument;

    #[test]
    fn explorer_is_given_a_quoted_path_with_backslashes() {
        assert_eq!(
            explorer_select_argument("C:/Users/a b/Downloads/x, y & z.txt"),
            r#"/select,"C:\Users\a b\Downloads\x, y & z.txt""#
        );
    }
}
