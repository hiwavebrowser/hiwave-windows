//! # RustKit Engine
//!
//! Browser engine orchestration layer that integrates all RustKit components
//! to provide a complete multi-view browser engine.
//!
//! ## Design Goals
//!
//! 1. **Multi-view support**: Manage multiple independent browser views
//! 2. **Unified API**: Single entry point for all browser functionality
//! 3. **Event coordination**: Route events between views and host
//! 4. **Resource sharing**: Share compositor and network resources

use std::collections::HashMap;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use rustkit_bindings::{DomBindings, DomDirty};
// Re-export IpcMessage for external use
pub use rustkit_bindings::IpcMessage;
pub use rustkit_bindings::{DialogAnswer, DialogKind, DialogRequest};
/// The network identity profile (docs/NETWORK_IDENTITY.md).
pub use rustkit_http::identity;
/// The clipboard edit commands use (CH2.E1); a platform one plugs in with
/// [`Engine::set_clipboard`].
pub use rustkit_dom::clipboard::{self, Clipboard, MemoryClipboard, SharedClipboard};
pub use rustkit_dom::forms::EditCommand;
#[cfg(test)]
use rustkit_compositor::Compositor;

/// Test-only: create a `Compositor` while holding this crate's GPU guard.
///
/// `Compositor::new` builds a wgpu instance, requests an adapter and a device.
/// Run from many test threads at once on a machine with a real GPU (seen on
/// Windows/DX12 with an RTX 4090), those calls can stall the whole process:
/// the parallel test binary stops making progress with no slow-test warnings,
/// while `--test-threads=1` always passes. Tests only; `Engine::new` and every
/// test that builds an engine by hand go through this.
///
/// Serialising only the creation (#306) cut the stalls from 5/5 parallel runs
/// to 2/35: the remaining hangs were a device being created while another
/// test's device was still in use or being dropped. So the guard is held for
/// the rest of the test, not just the call: see [`test_gpu::hold_for_this_test`].
#[cfg(test)]
pub(crate) fn test_compositor() -> Result<Compositor, rustkit_compositor::CompositorError> {
    use std::sync::OnceLock;
    // One wgpu instance, adapter and device for the whole test process; each test's compositor shares them
    // and keeps its own surfaces and textures (T41b). Building a device was ~0.15 s of every engine a test
    // creates (and its teardown is what the guard below is mostly for); the guard still serialises whole
    // tests, so what changes is only that no test builds or drops a device of its own.
    // Known limit (R1 nit 3, a follow-up): a device lost partway through a test run stays in this
    // `OnceLock` (it cannot be reset), so later GPU tests in the same process fail with it instead of
    // building a fresh one; before this change each test built its own.
    static SHARED_COMPOSITOR: OnceLock<Compositor> = OnceLock::new();
    test_gpu::hold_for_this_test();
    if let Some(shared) = SHARED_COMPOSITOR.get() {
        // wgpu frees what a dropped engine held (textures, buffers, bind groups) only when its
        // device is maintained. With one device for the whole process, the previous test's are
        // freed here, before this test allocates its own: on a software adapter (WARP, a hosted
        // Windows runner) they are process memory, and ~10 MB a test reached 9 GB and ended the
        // test binary partway through the suite.
        shared.device().poll(wgpu::Maintain::Wait);
        return Ok(shared.share_device());
    }
    let compositor = Compositor::new()?;
    let shared = SHARED_COMPOSITOR.get_or_init(|| compositor.share_device());
    Ok(shared.share_device())
}

/// The adapter the engine's tests draw with, as one line for the CI runner: on a software adapter
/// `scripts/collect_metrics.py` does not run the engine's lib tests (see `SOFTWARE_ADAPTER_SKIP`
/// there); the full suite runs on a hardware GPU with every sync.
#[cfg(test)]
#[test]
fn test_adapter_report() {
    match test_compositor() {
        Ok(compositor) => println!("TEST ADAPTER: {:?}", compositor.adapter_info().device_type),
        Err(e) => println!("TEST ADAPTER: none ({e})"),
    }
}

/// Test-only GPU guard: at most one unit test at a time owns GPU devices.
///
/// The first device a test thread creates takes the guard; a thread-local
/// token gives it back when that thread exits. libtest runs every test on its
/// own thread, so the guard spans the whole test: device creation, use, AND
/// teardown (locals drop before thread-locals). Tests that never touch the GPU
/// never take it and still run in parallel.
///
/// A second engine on the same thread is free (the thread already holds the
/// guard). A helper thread that builds its own engine takes the guard for
/// itself, so a test must not keep a GPU engine alive on its own thread while
/// waiting for such a helper; that would wait on itself.
///
/// Waiting is bounded per holder: when one test has held the guard for
/// [`test_gpu::MAX_WAIT`] the waiter panics and names it, so a test that
/// hangs while holding the GPU fails the tests queued behind it loudly
/// instead of stalling the binary silently. The limit used to be on the
/// waiter's whole time in the queue: in a full run on a loaded machine the
/// queue of GPU tests is longer than that, and tests failed naming whichever
/// test happened to hold the GPU at the time.
#[cfg(test)]
#[path = "tests/test_gpu.rs"]
pub(crate) mod test_gpu;
use rustkit_core::{LoadEvent, NavigationRequest, NavigationStateMachine};
use rustkit_css::background::{
    parse_background_origin, parse_background_position,
    parse_background_repeat, parse_background_size, split_top_level_whitespace,
};
use rustkit_css::{css_ident, ComputedStyle, CustomProperties, Rule, Stylesheet};
use rustkit_dom::{Document, Node, NodeId, NodeType};
use rustkit_image::ImageManager;
use rustkit_js::JsRuntime;
use rustkit_layout::{
    BoxType, Dimensions, DisplayList, ElementIdentity, LayoutBox, LayoutStyle, Position, Rect,
};
use std::borrow::Cow;
use std::cell::Cell;
mod accessibility;
pub use accessibility::AccessibilityKey;
pub mod inspector;
mod inspector_glue;
mod svg_computed;
mod media;
mod console_log;
pub mod console_file;
mod relayout_cause;
mod selection;
mod focus_pseudo;
mod text_input;
pub use text_input::{TextInputCaret, TextInputState};
#[cfg(test)]
#[path = "tests/selection_tests.rs"]
mod selection_tests;
#[cfg(test)]
#[path = "tests/background_longhand_order_tests.rs"]
mod background_longhand_order_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/box_splice_style_tests.rs"]
mod box_splice_style_tests;
#[cfg(test)]
#[path = "tests/button_background_tests.rs"]
mod button_background_tests;
#[cfg(test)]
#[path = "tests/text_transform_layout_tests.rs"]
mod text_transform_layout_tests;
mod drag_drop;
mod tab_focus;
mod select_popup;
mod select_popup_engine;
#[cfg(test)]
#[path = "tests/select_popup_engine_tests.rs"]
mod select_popup_engine_tests;
#[cfg(test)]
#[path = "tests/select_popup_overlay_tests.rs"]
mod select_popup_overlay_tests;
mod restyle_invalidation;
mod style_paint_check;
mod incremental_layout;
mod forced_reuse;
mod background_patch;
mod root_restyle;
#[cfg(test)]
#[path = "tests/restyle_invalidation_tests.rs"]
mod restyle_invalidation_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/incremental_layout_tests.rs"]
mod incremental_layout_tests;
mod window_scroll;
pub use window_scroll::{WheelFrame, WheelStep, WindowScroll};
mod presenter;
pub use presenter::FrameCommit;
mod painted_region;
pub use painted_region::{painted_boxes, BACKDROP_COVER};
/// The display list's rect, for `painted_boxes` (CH3.A3b).
pub use rustkit_layout::Rect as PaintRect;
#[cfg(test)]
#[path = "tests/painted_region_tests.rs"]
mod painted_region_tests;
#[cfg(test)]
#[path = "tests/transparent_frame_tests.rs"]
mod transparent_frame_tests;
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub use presenter::WindowSurface;
mod page_protocol;
pub use page_protocol::{
    connect, content_turn_wait, LiveClock, DevtoolsAnswer, DevtoolsQuery, DialogReply, LoadState, PageCmd, PageEndpoint,
    PageEvent, PageHandle, PageInput, EVAL_CANCELLED,
};
mod content_thread;
/// Tell script runtimes made on the calling thread how much native stack they may use before a
/// built-in that recurses in Rust throws a `RangeError` (see `rustkit_js`). Call it first thing
/// on a thread whose stack size is known.
pub use rustkit_js::set_thread_native_stack_budget;
/// FLIGHT-RECORDER: the event recorder, for hosts to switch on and drain (`rustkit_flight::drain`).
pub use rustkit_flight;

/// FLIGHT-RECORDER: records `kind` (a view's relayout or live turn ending) when dropped, so every
/// return path ends the span; `b` is the microseconds since `started`. Compiled out, the drop is
/// empty.
struct FlightEndOnDrop(rustkit_flight::Kind, u64, std::time::Instant);

impl Drop for FlightEndOnDrop {
    fn drop(&mut self) {
        if rustkit_flight::on() {
            rustkit_flight::record(self.0, self.1, self.2.elapsed().as_micros() as u64, "");
        }
    }
}

/// Where the app stops a live script that is still running: 30 s (owner,
/// 2026-11-21, up from the 5 s turn allowance that also stopped scripts; a
/// Chrome-style "page unresponsive" prompt is a later row). The app's content
/// views and parity-capture's live loop with `--interrupt-scripts` use it
/// (`EngineConfig::live_script_stop_ms`).
pub const LIVE_SCRIPT_STOP_MS: u64 = 30_000;

/// The timer horizon of a page that runs live (`EngineConfig::timer_horizon_ms`): none. The app's
/// content views and parity-capture's `--live-ms` run take it, so no timer or animation frame runs
/// after `load` before its time on the real clock, as in Chrome (TOPLEVEL-CLOCK-REAL,
/// `docs/diagnostics/2026-12-03/toplevel_clock_real`). With the engine's 5 s default, which captures
/// keep for the board's settle, 2.5 s of a top-level page's timed work after `load` ran in 1 ms of
/// real time and `performance.now()` jumped with it.
pub const LIVE_TIMER_HORIZON_MS: u64 = 0;
pub use content_thread::{
    content_stack_bytes, content_thread_enabled, ContentThread, ContentThreadError, PageAccessibility,
};
mod wgate;
use wgate::ListBuild;
pub use wgate::{InputClass, InputMark, VisitTag};
mod web_storage;
/// #1839 R2: the app closed tab `app_tab`; its `sessionStorage` goes
/// (Chrome: a session area ends with its tab).
pub fn close_storage_tab(app_tab: u64) {
    web_storage::close_app_tab(app_tab);
}
/// The `sessionStorage` areas kept for the app's tab `app_tab` (tests).
#[doc(hidden)]
pub fn storage_tab_session_areas(app_tab: u64) -> usize {
    web_storage::session_areas_of_app_tab(app_tab)
}
mod frame_log;
pub use frame_log::flush_on_exit as flush_frame_log_on_exit;
mod frame_stages;
pub use frame_stages::{
    frame_stage_line, frame_stage_totals, host_call_rows_line, set_frame_stage_timing, FrameStageTotals,
    FRAME_STAGE_FIELDS,
};
mod work_counters;
pub use work_counters::{work_counters, work_counters_final_collection, WorkCounters};
#[cfg(test)]
#[path = "tests/send_bounds_tests.rs"]
mod send_bounds_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/frame_commit_tests.rs"]
mod frame_commit_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/frame_log_tests.rs"]
mod frame_log_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/wgate_engine_tests.rs"]
mod wgate_engine_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/frame_stages_tests.rs"]
mod frame_stages_tests;
mod diagnostics;
pub use diagnostics::{
    DiagnosticTarget, DiagnosticsDump, DiagnosticsOptions, ElementDiagnostics, DIAGNOSTICS_SCHEMA,
    DEFAULT_MAX_ELEMENTS, STYLE_PROPERTIES,
};
#[cfg(all(test, feature = "headless"))]
#[path = "tests/diagnostics_tests.rs"]
mod diagnostics_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/dialogs_tests.rs"]
mod dialogs_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/nav_initiator_metadata_tests.rs"]
mod nav_initiator_metadata_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/nested_body_tests.rs"]
mod nested_body_tests;
mod inspector_page;
pub use inspector_page::{
    diff_root_record, inspector_page_html, inspector_select_script, InspectorInputError, InspectorSelection,
    INSPECTOR_DIFF_SCHEMA, INSPECTOR_PAGE_TEMPLATE,
};
#[cfg(all(test, feature = "headless"))]
#[path = "tests/inspector_page_tests.rs"]
mod inspector_page_tests;
mod devtools;
pub use devtools::{
    devtools_console_entries, devtools_held_text, devtools_network, devtools_node_of, devtools_path, DevtoolsBoxModel,
    DevtoolsConsole, DevtoolsConsoleEntry, DevtoolsCrumb, DevtoolsNetwork, DevtoolsRequest, DevtoolsElement, DevtoolsFrame, DevtoolsNode, DevtoolsRect,
    DEVTOOLS_TREE_DEPTH, DEVTOOLS_TREE_MAX_NODES, RULE_SOURCES_UNAVAILABLE,
};
#[cfg(all(test, feature = "headless"))]
#[path = "tests/devtools_tests.rs"]
mod devtools_tests;
mod devtools_service;
pub use devtools_service::{
    ask_console as devtools_ask_console, ask_network as devtools_ask_network, watch as devtools_watch, DevtoolsCount,
    DevtoolsCounters,
};
#[cfg(test)]
#[path = "tests/consent_click_tests.rs"]
mod consent_click_tests;
use presenter::Presenter;
use relayout_cause::{time_stage, PendingCauses, Stage};
mod shadow_tree;
mod canvas_paint;
#[cfg(test)]
#[path = "tests/canvas_frame_cost_tests.rs"]
mod canvas_frame_cost_tests;
mod container_query;
pub use relayout_cause::{CauseCounts, RelayoutCause, RelayoutStats, StageMs};
pub use inspector::{
    ConsoleLevel, EndReason, Inspector, InspectorConfig, InspectorEvent, InspectorRecord, InspectorSink,
    InspectorSnapshot, InspectorSummary, SourceLocation, UnsupportedApiCount, FailureStage, ResourceType,
};
pub use rustkit_bindings::MutationKind;
mod script_net;
mod module_prefetch;
mod layout_ctx;
mod svg_prepass;
#[cfg(test)]
#[path = "tests/script_net_tests.rs"]
mod script_net_tests;
#[cfg(test)]
#[path = "tests/script_net_t7_tests.rs"]
mod script_net_t7_tests;
#[cfg(test)]
#[path = "tests/script_net_body_size_tests.rs"]
mod script_net_body_size_tests;
#[cfg(test)]
#[path = "tests/frames_stage2_tests.rs"]
mod frames_stage2_tests;
#[cfg(test)]
#[path = "tests/frame_parent_repaint_tests.rs"]
mod frame_parent_repaint_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/frame_release_tests.rs"]
mod frame_release_tests;
#[cfg(test)]
#[path = "tests/frames_sync_blank_tests.rs"]
mod frames_sync_blank_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/frame_round_tests.rs"]
mod frame_round_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/clock_at_present_tests.rs"]
mod clock_at_present_tests;
mod script_cors;
mod script_error_detail;
#[cfg(test)]
#[path = "tests/window_error_event_tests.rs"]
mod window_error_event_tests;
#[cfg(test)]
#[path = "tests/frame_canvas_tests.rs"]
mod frame_canvas_tests;
#[cfg(test)]
#[path = "tests/frame_stage_timer_tests.rs"]
mod frame_stage_timer_tests;
#[cfg(test)]
#[path = "tests/frame_sandbox_tests.rs"]
mod frame_sandbox_tests;
#[cfg(test)]
#[path = "tests/inspector_tests.rs"]
mod inspector_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/inspector_engine_tests.rs"]
mod inspector_engine_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/console_file_tests.rs"]
mod console_file_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/inspector_network_tests.rs"]
mod inspector_network_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/script_crossorigin_mode_tests.rs"]
mod script_crossorigin_mode_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/script_lifecycle_tests.rs"]
mod script_lifecycle_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/relayout_cause_engine_tests.rs"]
mod relayout_cause_engine_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/data_attr_write_tests.rs"]
mod data_attr_write_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/decode_pool_tests.rs"]
mod decode_pool_tests;
mod nav_cancel;
pub use nav_cancel::NavCanceller;
use nav_cancel::{load_phase, LoadInProgress, NavWatch};
#[cfg(all(test, feature = "headless"))]
#[path = "tests/load_cancel_tests.rs"]
mod load_cancel_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/load_turns_tests.rs"]
mod load_turns_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/live_pacing_tests.rs"]
mod live_pacing_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/frame_rate_tests.rs"]
mod frame_rate_tests;
#[cfg(test)]
#[path = "tests/live_clock_tests.rs"]
mod live_clock_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/script_stream_tests.rs"]
mod script_stream_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/error_page_script_tests.rs"]
mod error_page_script_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/resource_url_log_tests.rs"]
mod resource_url_log_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/font_face_src_tests.rs"]
mod font_face_src_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/form_submit_entries_engine_tests.rs"]
mod form_submit_entries_engine_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/form_data_form_engine_tests.rs"]
mod form_data_form_engine_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/module_rejection_engine_tests.rs"]
mod module_rejection_engine_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/redirect_base_tests.rs"]
mod redirect_base_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/script_loading_tests.rs"]
mod script_loading_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/script_net_engine_tests.rs"]
mod script_net_engine_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/worker_url_e2e_tests.rs"]
mod worker_url_e2e_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/script_module_tests.rs"]
mod script_module_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/css_display_tests.rs"]
mod css_display_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/computed_display_tests.rs"]
mod computed_display_tests;
#[cfg(test)]
#[path = "tests/empty_block_box_tests.rs"]
mod empty_block_box_tests;
#[cfg(test)]
#[path = "tests/clamp_height_tests.rs"]
mod clamp_height_tests;
#[cfg(test)]
#[path = "tests/inline_size_ignored_tests.rs"]
mod inline_size_ignored_tests;
#[cfg(test)]
#[path = "tests/aspect_ratio_width_tests.rs"]
mod aspect_ratio_width_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/attr_write_style_tests.rs"]
mod attr_write_style_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/pseudo_custom_props_var_tests.rs"]
mod pseudo_custom_props_var_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/keyframes_opacity_tests.rs"]
mod keyframes_opacity_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/flight_recorder_tests.rs"]
mod flight_recorder_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/float_margin_tests.rs"]
mod float_margin_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/ua_em_margin_tests.rs"]
mod ua_em_margin_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/ua_heading_font_size_tests.rs"]
mod ua_heading_font_size_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/ua_control_margin_tests.rs"]
mod ua_control_margin_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/var_uses_part_tests.rs"]
mod var_uses_part_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/wrapped_span_strut_tests.rs"]
mod wrapped_span_strut_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/ch_font_size_tests.rs"]
mod ch_font_size_tests;
#[cfg(test)]
#[path = "tests/font_cascade_tests.rs"]
mod font_cascade_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/svg_child_computed_style_tests.rs"]
mod svg_child_computed_style_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/svg_shape_visual_rect_tests.rs"]
mod svg_shape_visual_rect_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/svg_use_box_tests.rs"]
mod svg_use_box_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/sync_xhr_tests.rs"]
mod sync_xhr_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/inline_mid_line_tests.rs"]
mod inline_mid_line_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/logical_size_tests.rs"]
mod logical_size_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/window_event_path_tests.rs"]
mod window_event_path_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/window_open_tests.rs"]
mod window_open_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/window_frame_element_tests.rs"]
mod window_frame_element_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/window_stop_tests.rs"]
mod window_stop_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/flex_remeasure_tests.rs"]
mod flex_remeasure_tests;
#[cfg(all(test, feature = "headless", target_os = "macos"))]
#[path = "tests/emoji_presentation_fallback_tests.rs"]
mod emoji_presentation_fallback_tests;
#[cfg(all(test, feature = "headless", target_os = "macos"))]
#[path = "tests/inline_block_scroll_baseline_tests.rs"]
mod inline_block_scroll_baseline_tests;
#[cfg(all(test, feature = "headless", target_os = "macos"))]
#[path = "tests/inline_content_area_tests.rs"]
mod inline_content_area_tests;
#[cfg(all(test, feature = "headless", target_os = "macos"))]
#[path = "tests/inline_flex_baseline_tests.rs"]
mod inline_flex_baseline_tests;
#[cfg(all(test, feature = "headless", target_os = "macos"))]
#[path = "tests/float_in_items_tests.rs"]
mod float_in_items_tests;
#[cfg(all(test, feature = "headless", target_os = "macos"))]
#[path = "tests/cleared_float_width_tests.rs"]
mod cleared_float_width_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/dom1_attr_order_hit_tests.rs"]
mod dom1_attr_order_hit_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/str8_web_api_tests.rs"]
mod str8_web_api_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/spd1_key_click_tests.rs"]
mod spd1_key_click_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/lay2_fixed_containing_block_tests.rs"]
mod lay2_fixed_containing_block_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/html1_noscript_tests.rs"]
mod html1_noscript_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/html1_noscript_serialize_tests.rs"]
mod html1_noscript_serialize_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/html2_noscript_owner_document_tests.rs"]
mod html2_noscript_owner_document_tests;
#[cfg(all(test, feature = "headless", target_os = "macos"))]
#[path = "tests/spd3_range_rects_tests.rs"]
mod spd3_range_rects_tests;
// Menlo: the expected rects are Chrome's on macOS.
#[cfg(all(test, feature = "headless", target_os = "macos"))]
#[path = "tests/wrapped_inline_align_tests.rs"]
mod wrapped_inline_align_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/ro_hidden_target_tests.rs"]
mod ro_hidden_target_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/root_class_paint_tests.rs"]
mod root_class_paint_tests;
// Menlo: the expected boxes are Chrome's on macOS.
#[cfg(all(test, feature = "headless", target_os = "macos"))]
#[path = "tests/root_rem_tests.rs"]
mod root_rem_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/root_rem_cross_view_tests.rs"]
mod root_rem_cross_view_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/rule_index_part_tests.rs"]
mod rule_index_part_tests;
#[cfg(all(test, feature = "headless", target_os = "macos"))]
#[path = "tests/svg2_svg_geometry_events_tests.rs"]
mod svg2_svg_geometry_events_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/r1_stack_pins_tests.rs"]
mod r1_stack_pins_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/whl1_trusted_wheel_tests.rs"]
mod whl1_trusted_wheel_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/whl2_discrete_wheel_tests.rs"]
mod whl2_discrete_wheel_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/whl3_wheel_sequence_tests.rs"]
mod whl3_wheel_sequence_tests;
#[cfg(all(test, feature = "headless", target_os = "macos"))]
#[path = "tests/grid_item_final_width_tests.rs"]
mod grid_item_final_width_tests;
#[cfg(all(test, feature = "headless", target_os = "macos"))]
#[path = "tests/icon_box_shrink_tests.rs"]
mod icon_box_shrink_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/idle_turns_tests.rs"]
mod idle_turns_tests;
#[cfg(all(test, feature = "headless", target_os = "macos"))]
#[path = "tests/stretched_row_height_tests.rs"]
mod stretched_row_height_tests;
#[cfg(all(test, feature = "headless", target_os = "macos"))]
#[path = "tests/select_height_tests.rs"]
mod select_height_tests;
#[cfg(all(test, feature = "headless", target_os = "macos"))]
#[path = "tests/input_height_tests.rs"]
mod input_height_tests;
#[cfg(all(test, feature = "headless", target_os = "macos"))]
#[path = "tests/input_width_tests.rs"]
mod input_width_tests;
#[cfg(test)]
#[path = "tests/intrinsic_relative_width_tests.rs"]
mod intrinsic_relative_width_tests;
#[cfg(all(test, feature = "headless", target_os = "macos"))]
#[path = "tests/set5_input_content_width_tests.rs"]
mod set5_input_content_width_tests;
#[cfg(all(test, feature = "headless", target_os = "macos"))]
#[path = "tests/inline_line_pitch_tests.rs"]
mod inline_line_pitch_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/opacity_value_tests.rs"]
mod opacity_value_tests;
#[cfg(test)]
#[path = "tests/aspect_ratio_apply_tests.rs"]
mod aspect_ratio_apply_tests;
#[cfg(test)]
#[path = "tests/color_shorthand_keep_tests.rs"]
mod color_shorthand_keep_tests;
#[cfg(test)]
#[path = "tests/depth_perspective_refuse_tests.rs"]
mod depth_perspective_refuse_tests;
#[cfg(test)]
#[path = "tests/detached_query_tests.rs"]
mod detached_query_tests;
#[cfg(test)]
#[path = "tests/outline_apply_tests.rs"]
mod outline_apply_tests;
#[cfg(test)]
#[path = "tests/computed_read_unit_tests.rs"]
mod computed_read_unit_tests;
#[cfg(test)]
#[path = "tests/fetch_referrer_policy_tests.rs"]
mod fetch_referrer_policy_tests;
#[cfg(test)]
#[path = "tests/redirect_url_tests.rs"]
mod redirect_url_tests;
#[cfg(test)]
#[path = "tests/request_dest_headers_tests.rs"]
mod request_dest_headers_tests;
#[cfg(test)]
#[path = "tests/late_sheet_slot_tests.rs"]
mod late_sheet_slot_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/adopted_sheets_tests.rs"]
mod adopted_sheets_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/named_collections_engine_tests.rs"]
mod named_collections_engine_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/element_internals_engine_tests.rs"]
mod element_internals_engine_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/xpath_engine_tests.rs"]
mod xpath_engine_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/unhandled_rejection_engine_tests.rs"]
mod unhandled_rejection_engine_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/unicode_range_web_font_tests.rs"]
mod unicode_range_web_font_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/video_poster_box_tests.rs"]
mod video_poster_box_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/style_media_disabled_tests.rs"]
mod style_media_disabled_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/sheet_reuse_tests.rs"]
mod sheet_reuse_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/script_fresh_layout_tests.rs"]
mod script_fresh_layout_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/load_geometry_read_tests.rs"]
mod load_geometry_read_tests;
#[cfg(test)]
#[path = "tests/load_virtual_frame_tests.rs"]
mod load_virtual_frame_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/forced_layout_cause_tests.rs"]
mod forced_layout_cause_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/forced_layout_reuse_tests.rs"]
mod forced_layout_reuse_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/flex_item_child_max_height_tests.rs"]
mod flex_item_child_max_height_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/forced_subtree_build_tests.rs"]
mod forced_subtree_build_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/flex_item_paint_order_tests.rs"]
mod flex_item_paint_order_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/fixed_zindex_paint_order_tests.rs"]
mod fixed_zindex_paint_order_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/lifted_clip_tests.rs"]
mod lifted_clip_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/hit_test_cost_tests.rs"]
mod hit_test_cost_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/query_scope_tests.rs"]
mod query_scope_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/range_hit_tests.rs"]
mod range_hit_tests;
#[cfg(test)]
#[path = "tests/content_string_tests.rs"]
mod content_string_tests;
#[cfg(test)]
#[path = "tests/html_element_ancestor_tests.rs"]
mod html_element_ancestor_tests;
#[cfg(test)]
#[path = "tests/is_complex_argument_tests.rs"]
mod is_complex_argument_tests;
/// The CSS generic family keywords: written bare they name the generic, quoted a family.
const GENERIC_FONT_FAMILIES: &[&str] = &[
    "serif", "sans-serif", "cursive", "fantasy", "monospace", "system-ui", "ui-serif",
    "ui-sans-serif", "ui-monospace", "ui-rounded", "math", "emoji", "fangsong",
];

/// The items of a `font-family` list, split at commas outside quotes, each trimmed.
fn font_family_items(list: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for c in list.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => {
                quote = None;
                current.push(c);
            }
            (None, '"' | '\'') => {
                quote = Some(c);
                current.push(c);
            }
            (None, ',') => items.push(std::mem::take(&mut current).trim().to_string()),
            _ => current.push(c),
        }
    }
    items.push(current.trim().to_string());
    items.retain(|i| !i.is_empty());
    items
}

/// A `font-family` value as stored on the computed style: the families joined with ", ".
/// A quoted name loses its quotes unless it is a generic keyword (then it is a family name, and
/// the quotes say so); an unquoted run of identifiers is one name, its whitespace collapsed.
fn parse_font_family_list(value: &str) -> String {
    font_family_items(value)
        .into_iter()
        .map(|item| {
            let quoted = item.len() >= 2
                && ((item.starts_with('"') && item.ends_with('"')) || (item.starts_with('\'') && item.ends_with('\'')));
            if quoted {
                let inner = &item[1..item.len() - 1];
                if GENERIC_FONT_FAMILIES.iter().any(|g| inner.eq_ignore_ascii_case(g)) {
                    format!("\"{inner}\"")
                } else {
                    inner.to_string()
                }
            } else {
                item.split_whitespace().collect::<Vec<_>>().join(" ")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Whether `name` is a single CSS identifier (no escapes considered).
fn is_css_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    let start_ok = |c: char| c.is_ascii_alphabetic() || c == '_' || !c.is_ascii();
    match chars.next() {
        Some('-') => match chars.next() {
            Some(c) if start_ok(c) || c == '-' => {}
            _ => return false,
        },
        Some(c) if start_ok(c) => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || !c.is_ascii())
}

/// `getComputedStyle(...).fontFamily` as Chrome serializes it, per family: a quoted generic keeps
/// its quotes, a bare generic stays bare, any other name is bare when it is one CSS identifier and
/// a double-quoted string otherwise (Chrome for Testing 148.0.7778.216,
/// docs/diagnostics/2026-11-21/font_family_serialization_cft148.json).
fn serialize_font_family_list(stored: &str) -> String {
    font_family_items(stored)
        .into_iter()
        .map(|item| {
            if item.starts_with('"') {
                item
            } else if GENERIC_FONT_FAMILIES.iter().any(|g| item.eq_ignore_ascii_case(g)) || is_css_identifier(&item) {
                item
            } else {
                format!("\"{}\"", item.replace('\\', "\\\\").replace('"', "\\\""))
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
#[path = "tests/ancestor_attribute_query_tests.rs"]
mod ancestor_attribute_query_tests;
#[cfg(test)]
#[path = "tests/annex_b_tests.rs"]
mod annex_b_tests;
#[cfg(test)]
#[path = "tests/font_family_serialization_tests.rs"]
mod font_family_serialization_tests;
#[cfg(test)]
#[path = "tests/match_media_tests.rs"]
mod match_media_tests;
#[cfg(all(test, feature = "headless", target_os = "macos"))]
#[path = "tests/max_content_line_break_tests.rs"]
mod max_content_line_break_tests;
#[cfg(test)]
#[path = "tests/computed_content_tests.rs"]
mod computed_content_tests;
mod computed_read;
pub(crate) mod image_source;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/image_source_engine_tests.rs"]
mod image_source_engine_tests;
#[cfg(test)]
#[path = "tests/computed_read_tests.rs"]
mod computed_read_tests;
#[cfg(test)]
#[path = "tests/style_attr_declaration_tests.rs"]
mod style_attr_declaration_tests;
#[cfg(test)]
#[path = "tests/style_string_brace_tests.rs"]
mod style_string_brace_tests;
#[cfg(test)]
#[path = "tests/canvas_context_tests.rs"]
mod canvas_context_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/canvas_path2d_tests.rs"]
mod canvas_path2d_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/canvas_path2d_cost_tests.rs"]
mod canvas_path2d_cost_tests;
#[cfg(test)]
#[path = "tests/canvas_pixels_tests.rs"]
mod canvas_pixels_tests;
#[cfg(all(test, target_os = "macos", feature = "headless"))]
#[path = "tests/capture_exact_glyphs_tests.rs"]
mod capture_exact_glyphs_tests;
#[cfg(test)]
#[path = "tests/canvas_gpu_screen_tests.rs"]
mod canvas_gpu_screen_tests;
#[cfg(test)]
#[path = "tests/flex_percent_cross_tests.rs"]
mod flex_percent_cross_tests;
#[cfg(test)]
#[path = "tests/flex_cross_size_tests.rs"]
mod flex_cross_size_tests;
#[cfg(test)]
#[path = "tests/flex_fit_content_tests.rs"]
mod flex_fit_content_tests;
#[cfg(test)]
#[path = "tests/empty_declaration_tests.rs"]
mod empty_declaration_tests;
#[cfg(test)]
#[path = "tests/inner_text_style_tests.rs"]
mod inner_text_style_tests;
#[cfg(test)]
#[path = "tests/control_percent_height_tests.rs"]
mod control_percent_height_tests;
#[cfg(test)]
#[path = "tests/flex_hidden_gap_tests.rs"]
mod flex_hidden_gap_tests;
#[cfg(test)]
#[path = "tests/flex_column_definite_height_tests.rs"]
mod flex_column_definite_height_tests;
#[cfg(test)]
#[path = "tests/percent_height_chain_tests.rs"]
mod percent_height_chain_tests;
#[cfg(test)]
#[path = "tests/computed_pseudo_tests.rs"]
mod computed_pseudo_tests;
#[cfg(test)]
#[path = "tests/css_display_apply_tests.rs"]
mod css_display_apply_tests;
#[cfg(test)]
#[path = "tests/display_inherit_apply_tests.rs"]
mod display_inherit_apply_tests;
#[cfg(test)]
#[path = "tests/border_medium_apply_tests.rs"]
mod border_medium_apply_tests;
#[cfg(test)]
#[path = "tests/appearance_apply_tests.rs"]
mod appearance_apply_tests;
#[cfg(test)]
#[path = "tests/pointer_reads_has_tests.rs"]
mod pointer_reads_has_tests;
#[cfg(test)]
#[path = "tests/pointer_reads_lat20_tests.rs"]
mod pointer_reads_lat20_tests;
#[cfg(test)]
#[path = "tests/border_shorthand_no_style_apply_tests.rs"]
mod border_shorthand_no_style_apply_tests;
#[cfg(test)]
#[path = "tests/transform_parse_pure_tests.rs"]
mod transform_parse_pure_tests;
#[cfg(test)]
#[path = "tests/individual_translate_parse_tests.rs"]
mod individual_translate_parse_tests;
#[cfg(test)]
#[path = "tests/author_svg_stroke_tests.rs"]
mod author_svg_stroke_tests;
#[cfg(test)]
#[path = "tests/pseudo_display_none_tests.rs"]
mod pseudo_display_none_tests;
#[cfg(test)]
#[path = "tests/positioned_paint_order_tests.rs"]
mod positioned_paint_order_tests;
#[cfg(test)]
#[path = "tests/abspos_percent_height_image_tests.rs"]
mod abspos_percent_height_image_tests;
#[cfg(test)]
#[path = "tests/accessibility_tests.rs"]
mod accessibility_tests;
#[cfg(test)]
#[path = "tests/flex_abspos_static_position_tests.rs"]
mod flex_abspos_static_position_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/mm_count_change_tests.rs"]
mod mm_count_change_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/observer_tick_skip_tests.rs"]
mod observer_tick_skip_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/offscreen_animation_frame_tests.rs"]
mod offscreen_animation_frame_tests;
#[cfg(test)]
#[path = "tests/offset_parent_tests.rs"]
mod offset_parent_tests;
#[cfg(test)]
#[path = "tests/details_tests.rs"]
mod details_tests;
#[cfg(test)]
#[path = "tests/aspect_ratio_tests.rs"]
mod aspect_ratio_tests;
#[cfg(test)]
#[path = "tests/relative_offset_tests.rs"]
mod relative_offset_tests;
#[cfg(test)]
#[path = "tests/checked_sibling_tests.rs"]
mod checked_sibling_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/svg_attr_var_tests.rs"]
mod svg_attr_var_tests;
#[cfg(test)]
#[path = "tests/svg_background_clip_tests.rs"]
mod svg_background_clip_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/script_scroll_tests.rs"]
mod script_scroll_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/resize_coalesce_tests.rs"]
mod resize_coalesce_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/flex_percent_basis_tests.rs"]
mod flex_percent_basis_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/flex_pplx_centering_tests.rs"]
mod flex_pplx_centering_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/flex_aspect_ratio_tests.rs"]
mod flex_aspect_ratio_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/render_on_change_tests.rs"]
mod render_on_change_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/image_budget_tests.rs"]
mod image_budget_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/image_load_event_tests.rs"]
mod image_load_event_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/scroll_paints_first_tests.rs"]
mod scroll_paints_first_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/scroll_repaint_probe_tests.rs"]
mod scroll_repaint_probe_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/scroll_after_yielded_load_tests.rs"]
mod scroll_after_yielded_load_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/feed_reveal_trigger_tests.rs"]
mod feed_reveal_trigger_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/web_animations_tests.rs"]
mod web_animations_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/web_storage_tests.rs"]
mod web_storage_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/css_transitions_tests.rs"]
mod css_transitions_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/css_transitions_colors_tests.rs"]
mod css_transitions_colors_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/css_transitions_individual_transforms_tests.rs"]
mod css_transitions_individual_transforms_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/css_transitions_sizes_tests.rs"]
mod css_transitions_sizes_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/css_transitions_visibility_tests.rs"]
mod css_transitions_visibility_tests;
#[cfg(test)]
#[path = "tests/css_var_depth_tests.rs"]
mod css_var_depth_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/custom_property_resolution_tests.rs"]
mod custom_property_resolution_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/css_transitions_property_tests.rs"]
mod css_transitions_property_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/registered_transition_fastpath_tests.rs"]
mod registered_transition_fastpath_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/css_transitions_lists_tests.rs"]
mod css_transitions_lists_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/css_transitions_grid_tests.rs"]
mod css_transitions_grid_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/svg_computed_paint_tests.rs"]
mod svg_computed_paint_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/svg_custom_props_memo_tests.rs"]
mod svg_custom_props_memo_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/svg_gradient_fill_tests.rs"]
mod svg_gradient_fill_tests;
#[cfg(test)]
#[path = "tests/block_in_inline_tests.rs"]
mod block_in_inline_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/block_replaced_margin_tests.rs"]
mod block_replaced_margin_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/css_transitions_svg_paint_tests.rs"]
mod css_transitions_svg_paint_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/media_box_tests.rs"]
mod media_box_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/media_controls_tests.rs"]
mod media_controls_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/media_load_tests.rs"]
mod media_load_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/media_fetch_tests.rs"]
mod media_fetch_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/media_host_tests.rs"]
mod media_host_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/media_mse_attach_tests.rs"]
mod media_mse_attach_tests;
// AAC through AVFoundation (`Media::mse_audio`, `rustkit_media::audio_sync`): macOS only.
#[cfg(all(test, feature = "headless", target_os = "macos"))]
#[path = "tests/media_mse_audio_tests.rs"]
mod media_mse_audio_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/media_mse_decode_error_tests.rs"]
mod media_mse_decode_error_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/media_mse_frame_tests.rs"]
mod media_mse_frame_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/media_mse_play_tests.rs"]
mod media_mse_play_tests;
// macOS only: it reads the AVFoundation audio output (`mse_audio`, macOS-only).
#[cfg(all(test, feature = "headless", target_os = "macos"))]
#[path = "tests/media_mse_switch_tests.rs"]
mod media_mse_switch_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/media_play_tests.rs"]
mod media_play_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/replaced_float_avoid_tests.rs"]
mod replaced_float_avoid_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/form_control_float_avoid_tests.rs"]
mod form_control_float_avoid_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/anim_read_jump_tests.rs"]
mod anim_read_jump_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/css_transitions_cost_tests.rs"]
mod css_transitions_cost_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/border_radius_computed_tests.rs"]
mod border_radius_computed_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/css_animations_tests.rs"]
mod css_animations_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/css_timeline_tests.rs"]
mod css_timeline_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/paint_only_animation_tests.rs"]
mod paint_only_animation_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/layout_per_frame_tests.rs"]
mod layout_per_frame_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/script_restyle_tests.rs"]
mod script_restyle_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/lat19_animation_rect_read_tests.rs"]
mod lat19_animation_rect_read_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/lat22_forced_read_build_tests.rs"]
mod lat22_forced_read_build_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/lazy_computed_style_tests.rs"]
mod lazy_computed_style_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/hidden_box_model_tests.rs"]
mod hidden_box_model_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/hidden_tiles_build_tests.rs"]
mod hidden_tiles_build_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/retained_style_tests.rs"]
mod retained_style_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/paint_only_web_font_tests.rs"]
mod paint_only_web_font_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/paint_style_read_tests.rs"]
mod paint_style_read_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/animation_layer_reset_tests.rs"]
mod animation_layer_reset_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/pseudo_animation_tests.rs"]
mod pseudo_animation_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/chrome_bridge_tests.rs"]
mod chrome_bridge_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/waapi_layer_tests.rs"]
mod waapi_layer_tests;
#[cfg(test)]
#[path = "tests/wasm_engine_tests.rs"]
mod wasm_engine_tests;
#[cfg(test)]
#[path = "tests/clock_live_timer_tests.rs"]
mod clock_live_timer_tests;
#[cfg(test)]
#[path = "tests/clock_flag_tests.rs"]
mod clock_flag_tests;
mod animations;
mod registered_props;
mod tls_guard;
use tls_guard::{TlsCellGuard, TlsRefCellGuard, TlsVecGuard, env_once};
mod custom_properties;
mod css_values;
use css_values::*;
mod var_resolve;
mod computed_snapshot;
use computed_snapshot::*;
mod export_json;
use export_json::*;
mod selector_match;
pub(crate) use selector_match::SelectorMatcher;
mod selector_index;
use selector_index::*;
mod rule_index;
mod style_cascade;
mod style_apply;
mod style_share;
use style_share::*;
mod restyle_plan;
use restyle_plan::*;
pub use restyle_plan::splice_differences;
mod style_memo;
use style_memo::*;
mod layout_build;
#[cfg(test)]
use layout_build::HIDDEN_WALK_GRACE_BUILDS;
mod box_build;
mod svg_layout;
use svg_layout::*;
mod engine_input;
mod engine_forms;
mod script_budget;
use script_budget::*;
pub use script_budget::{
    SCRIPT_LAYOUT_UNITS_PER_ELEMENT, forced_layout_elements, js_bytecode_ops, js_work_units,
};
mod engine_live;
mod engine_anim_frame;
mod engine_scripts;
mod engine_script_flush;
use engine_script_flush::*;
mod engine_nav;
mod engine_resources;
use engine_resources::*;
mod engine_fonts;
use engine_fonts::*;
mod engine_render;
use engine_render::*;
use rule_index::*;
use var_resolve::*;
/// A test's way to make a stylesheet link listener's turn panic: the
/// engine has no panic a page can cause on purpose, and #1661's hazard 1
/// (links left marked fired with no event) only shows after one.
#[cfg(test)]
#[path = "tests/link_event_tests_hook.rs"]
pub(crate) mod link_event_tests_hook;
/// A test's way to make a live turn's timers panic: a timer slice that panics before it runs anything,
/// so the timers it held are still due on the next turn (LIVE-TURN-PANIC-RETIRE).
#[cfg(test)]
#[path = "tests/timer_turn_tests_hook.rs"]
pub(crate) mod timer_turn_tests_hook;
#[cfg(test)]
#[path = "tests/scrolled_commands_tests.rs"]
mod scrolled_commands_tests;
#[cfg(test)]
#[path = "tests/ancestor_attribute_tests.rs"]
mod ancestor_attribute_tests;
#[cfg(test)]
#[path = "tests/attribute_flag_tests.rs"]
mod attribute_flag_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/attr_value_escape_tests.rs"]
mod attr_value_escape_tests;
#[cfg(test)]
#[path = "tests/css_has_tests.rs"]
mod css_has_tests;
#[cfg(test)]
#[path = "tests/container_query_tests.rs"]
mod container_query_tests;
#[cfg(test)]
#[path = "tests/subgrid_tests.rs"]
mod subgrid_tests;
#[cfg(test)]
#[path = "tests/cq_units_tests.rs"]
mod cq_units_tests;
#[cfg(test)]
#[path = "tests/is_complex_selector_tests.rs"]
mod is_complex_selector_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/nav_forms2_tests.rs"]
mod nav_forms2_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/nav_state_reset_tests.rs"]
mod nav_state_reset_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/live_turn_budget_tests.rs"]
mod live_turn_budget_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/clipboard_edit_tests.rs"]
mod clipboard_edit_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/app_bridge_tests.rs"]
mod app_bridge_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/deep_relayout_cost_tests.rs"]
mod deep_relayout_cost_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/text_input_tests.rs"]
mod text_input_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/text_control_select_tests.rs"]
mod text_control_select_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/leaving_input_tests.rs"]
mod leaving_input_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/letter_spacing_break_tests.rs"]
mod letter_spacing_break_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/letter_spacing_edges_tests.rs"]
mod letter_spacing_edges_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/live_timer_slice_tests.rs"]
mod live_timer_slice_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/clock_chain_live_tests.rs"]
mod clock_chain_live_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/inserted_script_live_tests.rs"]
mod inserted_script_live_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/vm_interrupt_tests.rs"]
mod vm_interrupt_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/layout_memo_exact_tests.rs"]
mod layout_memo_exact_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/layout_once_tests.rs"]
mod layout_once_tests;
#[cfg(test)]
#[path = "tests/loop_limit_tests.rs"]
mod loop_limit_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/sort_comparator_tests.rs"]
mod sort_comparator_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/navigation_release_tests.rs"]
mod navigation_release_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/script_budget_tests.rs"]
mod script_budget_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/button_fit_content_tests.rs"]
mod button_fit_content_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/button_line_height_tests.rs"]
mod button_line_height_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/button_width_tests.rs"]
mod button_width_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/microtask_cap_tests.rs"]
mod microtask_cap_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/mm_style_write_tests.rs"]
mod mm_style_write_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/record_elapsed_tests.rs"]
mod record_elapsed_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/script_nav_image_wait_tests.rs"]
mod script_nav_image_wait_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/post_form_referrer_tests.rs"]
mod post_form_referrer_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/post_navigation_tests.rs"]
mod post_navigation_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/post_onload_requests_tests.rs"]
mod post_onload_requests_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/pre_wrap_newline_before_inline_tests.rs"]
mod pre_wrap_newline_before_inline_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/pre_wrap_newline_inline_end_tests.rs"]
mod pre_wrap_newline_inline_end_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/form_action_url_tests.rs"]
mod form_action_url_tests;
#[cfg(test)]
#[path = "tests/form_empty_submit_tests.rs"]
mod form_empty_submit_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/glyph_atlas_overflow_tests.rs"]
mod glyph_atlas_overflow_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/outline_tests.rs"]
mod outline_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/monospace_size_tests.rs"]
mod monospace_size_tests;
#[cfg(all(test, feature = "headless", target_os = "macos"))]
#[path = "tests/glyph_phase_tests.rs"]
mod glyph_phase_tests;
#[cfg(all(test, feature = "headless", target_os = "macos"))]
#[path = "tests/text_coverage_tests.rs"]
mod text_coverage_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/vector_clip_tests.rs"]
mod vector_clip_tests;
#[cfg(all(test, feature = "headless", target_os = "macos"))]
#[path = "tests/vertical_align_text_top_tests.rs"]
mod vertical_align_text_top_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/form_control_decoration_tests.rs"]
mod form_control_decoration_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/color_space_syntax_tests.rs"]
mod color_space_syntax_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/polygon_transform_tests.rs"]
mod polygon_transform_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/fixed_under_scroll_tests.rs"]
mod fixed_under_scroll_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/render_no_clone_tests.rs"]
mod render_no_clone_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/layer_frame_time_tests.rs"]
mod layer_frame_time_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/hover_miss_label_tests.rs"]
mod hover_miss_label_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/hover_restyle_tests.rs"]
mod hover_restyle_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/svg_paint_state_tests.rs"]
mod svg_paint_state_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/focus_pseudo_tests.rs"]
mod focus_pseudo_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/form_setter_calls_tests.rs"]
mod form_setter_calls_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/document_title_tests.rs"]
mod document_title_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/template_in_head_tests.rs"]
mod template_in_head_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/timer_beacon_wait_tests.rs"]
mod timer_beacon_wait_tests;
#[cfg(test)]
#[path = "tests/track_size_nesting_tests.rs"]
mod track_size_nesting_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/dispatch_event_argument_tests.rs"]
mod dispatch_event_argument_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/submit_toggle_trusted_tests.rs"]
mod submit_toggle_trusted_tests;

#[cfg(test)]
thread_local! {
    /// How many times this thread's engines read a document for its title
    /// after a script turn (`Engine::follow_script_title`).
    static TITLE_READS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// [`TITLE_READS`], for the test that a page pays nothing for the title
/// unless a write touched one.
#[cfg(test)]
pub(crate) fn title_reads() -> u64 {
    TITLE_READS.with(|reads| reads.get())
}
#[cfg(all(test, feature = "headless"))]
#[path = "tests/hover_after_layout_tests.rs"]
mod hover_after_layout_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/inline_svg_prepass_tests.rs"]
mod inline_svg_prepass_tests;
#[cfg(test)]
thread_local! {
    /// Inline svg markups serialized on this thread (LAT4b's tests).
    pub(crate) static INLINE_SVG_MARKUP_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Svg elements whose author paint style was computed afresh (SVG-PREPASS-CACHE's tests).
    pub(crate) static SVG_PAINT_COMPUTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Nodes whose custom properties an svg `var()` read folded afresh (SVG-CUSTOM-PROPS-MEMO's tests).
    pub(crate) static SVG_CUSTOM_FOLDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Svg paint rule selector lists split into members, or members' specificities
    /// computed, on this thread (SVG-PAINT-SELECTOR-CACHE's tests).
    pub(crate) static SVG_PAINT_SELECTOR_PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
#[cfg(all(test, feature = "headless"))]
#[path = "tests/drag_drop_tests.rs"]
mod drag_drop_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/mouse_surface_tests.rs"]
mod mouse_surface_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/grid_flexible_row_tests.rs"]
mod grid_flexible_row_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/place_shorthand_tests.rs"]
mod place_shorthand_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/grid_block_axis_align_tests.rs"]
mod grid_block_axis_align_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/grid_item_abspos_tests.rs"]
mod grid_item_abspos_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/positioned_form_control_tests.rs"]
mod positioned_form_control_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/form_control_author_size_tests.rs"]
mod form_control_author_size_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/form_control_min_max_tests.rs"]
mod form_control_min_max_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/flex_justify_overflow_tests.rs"]
mod flex_justify_overflow_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/grid_item_lone_text_tests.rs"]
mod grid_item_lone_text_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/grid_item_min_max_tests.rs"]
mod grid_item_min_max_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/grid_justify_content_auto_tests.rs"]
mod grid_justify_content_auto_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/grid_sparse_step1_tests.rs"]
mod grid_sparse_step1_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/unitless_zero_tests.rs"]
mod unitless_zero_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/border_medium_tests.rs"]
mod border_medium_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/border_shorthand_no_style_tests.rs"]
mod border_shorthand_no_style_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/float_percent_height_tests.rs"]
mod float_percent_height_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/abspos_static_block_cb_tests.rs"]
mod abspos_static_block_cb_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/abspos_static_margin_tests.rs"]
mod abspos_static_margin_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/abspos_static_rest_tests.rs"]
mod abspos_static_rest_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/abspos_inline_line_tests.rs"]
mod abspos_inline_line_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/flex_basis_calc_tests.rs"]
mod flex_basis_calc_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/gradient_two_position_stop_tests.rs"]
mod gradient_two_position_stop_tests;
#[cfg(test)]
#[path = "tests/grid_in_flex_tests.rs"]
mod grid_in_flex_tests;
#[cfg(test)]
#[path = "tests/grid_item_aspect_ratio_tests.rs"]
mod grid_item_aspect_ratio_tests;
#[cfg(test)]
#[path = "tests/clear_beside_float_tests.rs"]
mod clear_beside_float_tests;
#[cfg(test)]
#[path = "tests/grid_inline_item_percent_tests.rs"]
mod grid_inline_item_percent_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/has_checked_property_tests.rs"]
mod has_checked_property_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/rotated_clip_tests.rs"]
mod rotated_clip_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/grid_auto_repeat_percent_tests.rs"]
mod grid_auto_repeat_percent_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/grid_item_flex_percent_tests.rs"]
mod grid_item_flex_percent_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/grid_item_viewport_height_tests.rs"]
mod grid_item_viewport_height_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/grid_item_percent_block_tests.rs"]
mod grid_item_percent_block_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/grid_item_percent_padding_tests.rs"]
mod grid_item_percent_padding_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/grid_percent_height_cyclic_tests.rs"]
mod grid_percent_height_cyclic_tests;
#[cfg(test)]
#[path = "tests/grid_percent_height_indefinite_tests.rs"]
mod grid_percent_height_indefinite_tests;
#[cfg(test)]
#[path = "tests/grid_percent_width_contribution_tests.rs"]
mod grid_percent_width_contribution_tests;
#[cfg(test)]
#[path = "tests/grid_span_calc_tests.rs"]
mod grid_span_calc_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/image_sizing_matrix_tests.rs"]
mod image_sizing_matrix_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/indeterminate_default_pseudo_tests.rs"]
mod indeterminate_default_pseudo_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/grid_maximize_tracks_tests.rs"]
mod grid_maximize_tracks_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/grid_fit_content_tests.rs"]
mod grid_fit_content_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/flex_float_tests.rs"]
mod flex_float_tests;
#[cfg(test)]
#[path = "tests/nested_layout_matrix_tests.rs"]
mod nested_layout_matrix_tests;
#[cfg(test)]
#[path = "tests/network_identity_tests.rs"]
mod network_identity_tests;
#[cfg(test)]
#[path = "tests/zero_font_size_tests.rs"]
mod zero_font_size_tests;
#[cfg(test)]
#[path = "tests/zero_size_overflow_clip_tests.rs"]
mod zero_size_overflow_clip_tests;
#[cfg(test)]
#[path = "tests/table_engine_tests.rs"]
mod table_engine_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/ws_beside_block_replaced_tests.rs"]
mod ws_beside_block_replaced_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/shadow_focus_nav_tests.rs"]
mod shadow_focus_nav_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/shadow_tree_tests.rs"]
mod shadow_tree_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/skip_identical_render_tests.rs"]
mod skip_identical_render_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/box_sizing_inherit_tests.rs"]
mod box_sizing_inherit_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/display_inherit_tests.rs"]
mod display_inherit_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/element_scroll_tests.rs"]
mod element_scroll_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/styled_scrollbar_tests.rs"]
mod styled_scrollbar_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/transform_parse_tests.rs"]
mod transform_parse_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/transform_rect_tests.rs"]
mod transform_rect_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/replaced_ratio_tests.rs"]
mod replaced_ratio_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/visually_hidden_tests.rs"]
mod visually_hidden_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/wheel_routing_tests.rs"]
mod wheel_routing_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/work_counters_tests.rs"]
mod work_counters_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/scroll_into_view_tests.rs"]
mod scroll_into_view_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/inert_sheet_tests.rs"]
mod inert_sheet_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/inserted_link_tests.rs"]
mod inserted_link_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/live_turn_panic_tests.rs"]
mod live_turn_panic_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/lend_safe_point_tests.rs"]
mod lend_safe_point_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/link_sheet_cssom_tests.rs"]
mod link_sheet_cssom_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/link_sheet_order_tests.rs"]
mod link_sheet_order_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/svg_paint_sheet_order_tests.rs"]
mod svg_paint_sheet_order_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/sticky_scroll_tests.rs"]
mod sticky_scroll_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/sticky_flex_grid_tests.rs"]
mod sticky_flex_grid_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/sticky_table_paint_tests.rs"]
mod sticky_table_paint_tests;
#[cfg(test)]
#[path = "tests/flex_shorthand_tests.rs"]
mod flex_shorthand_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/lazy_geometry_tests.rs"]
mod lazy_geometry_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/snapshot_stage_tests.rs"]
mod snapshot_stage_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/feed_fill_paint_tests.rs"]
mod feed_fill_paint_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/backdrop_filter_tests.rs"]
mod backdrop_filter_tests;
#[cfg(test)]
#[path = "tests/beacon_tests.rs"]
mod beacon_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/box_shadow_blur_tests.rs"]
mod box_shadow_blur_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/clip_path_shape_tests.rs"]
mod clip_path_shape_tests;
#[cfg(all(test, feature = "headless"))]
#[path = "tests/script_global_lexical_tests.rs"]
mod script_global_lexical_tests;
use rustkit_net::policy::FetchPolicy;
use rustkit_net::{LoaderConfig, NetError, ReferrerPolicy, Request, RequestDestination, ResourceLoader};
pub use rustkit_renderer::RenderStats;
#[cfg(windows)]
pub use rustkit_renderer::CaptureMetadata as ScreenshotMetadata;
use rustkit_viewhost::{Bounds, ViewId, WindowHandle};
use thiserror::Error;
use tokio::sync::mpsc;
use tracing::{debug, info, trace, warn};
use url::Url;

#[cfg(target_os = "windows")]
use windows::Win32::Foundation::HWND;

use rustkit_net::{str_url_for_log, url_for_log};

#[cfg(test)]
#[path = "tests/url_for_log_tests.rs"]
mod url_for_log_tests;

/// Errors that can occur in the engine.
#[derive(Error, Debug)]
pub enum EngineError {
    #[error("View error: {0}")]
    ViewError(String),

    #[error("Network error: {0}")]
    NetworkError(#[from] NetError),

    #[error("Navigation error: {0}")]
    NavigationError(String),

    #[error("Render error: {0}")]
    RenderError(String),

    #[error("JS error: {0}")]
    JsError(String),

    #[error("View not found: {0:?}")]
    ViewNotFound(EngineViewId),
}

/// Unique identifier for an engine view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EngineViewId(u64);

impl EngineViewId {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        Self(COUNTER.fetch_add(1, Ordering::Relaxed))
    }

    pub fn raw(&self) -> u64 {
        self.0
    }
}

/// Engine events emitted to the host application.
#[derive(Debug, Clone)]
pub enum EngineEvent {
    /// Navigation started.
    NavigationStarted { view_id: EngineViewId, url: Url },
    /// Navigation committed (first bytes received).
    NavigationCommitted { view_id: EngineViewId, url: Url },
    /// Page fully loaded.
    PageLoaded {
        view_id: EngineViewId,
        url: Url,
        title: Option<String>,
    },
    /// Navigation failed.
    NavigationFailed {
        view_id: EngineViewId,
        url: Url,
        error: String,
    },
    /// Title changed.
    TitleChanged {
        view_id: EngineViewId,
        title: String,
    },
    /// Console message from JavaScript.
    ConsoleMessage {
        view_id: EngineViewId,
        level: String,
        message: String,
    },
    /// View resized.
    ViewResized {
        view_id: EngineViewId,
        width: u32,
        height: u32,
    },
    /// View received focus.
    ViewFocused { view_id: EngineViewId },
    /// Download started.
    DownloadStarted { url: Url, filename: String },
    /// Image loaded.
    ImageLoaded {
        view_id: EngineViewId,
        url: Url,
        width: u32,
        height: u32,
    },
    /// Image failed to load.
    ImageError {
        view_id: EngineViewId,
        url: Url,
        error: String,
    },
    /// Favicon detected.
    FaviconDetected { view_id: EngineViewId, url: Url },
    /// A laid-out frame, when this engine has no presenter of its own.
    /// The content thread's load publishes these while the load is still
    /// running; the window presents them. A commit with no display list
    /// is not sent.
    FrameCommitted(FrameCommit),
}

/// The `Accept` of an image request: Chrome's image header without
/// `image/avif`, which rustkit-codecs cannot decode. Without a header of
/// its own an image request carried the transport's navigation default,
/// which lists AVIF, and the image CDNs answered with it (44 `<img>`s on
/// microsoft, shopify and walmart failed as "Unknown image format").
/// Add `image/avif` back when a decoder lands.
const IMAGE_ACCEPT: &str = rustkit_net::fetch_metadata::IMAGE_ACCEPT;

/// Frame spares built in this process and the time spent building them
/// (`Engine::refill_spare`), logged at INFO on each build for the stress
/// harness's record (SPARE-COST). Process-wide: a stress run is one engine.
static SPARES_BUILT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static SPARE_BUILD_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// View state.
#[allow(dead_code)]
/// The document side of a subresource request (see
/// [`Engine::subresource_referrer`]).
#[derive(Debug, Clone, Default)]
struct SubresourceReferrer {
    url: Option<Url>,
    policy: ReferrerPolicy,
}

impl SubresourceReferrer {
    /// A GET for `url` that carries this referrer and policy, with the fetch
    /// destination the shield classifies by.
    fn get_for(&self, url: Url, destination: RequestDestination) -> Request {
        let mut request = Request::get(url)
            .referrer_policy(self.policy)
            .destination(destination);
        if destination == RequestDestination::Image {
            request = request.header(
                http::header::ACCEPT,
                http::HeaderValue::from_static(IMAGE_ACCEPT),
            );
        }
        match &self.url {
            Some(referrer) => request.referrer(referrer.clone()),
            None => request,
        }
    }
}

/// The SVG sweep breaks a non-convex fill into consecutive trapezoids.
/// Pack them once, so moving this list into a containing frame shares the
/// points and the renderer can process a run with one transform and clip.
/// Limit each run to keep batch growth and clipping at the edges bounded.
fn append_svg_paint(out: &mut Vec<rustkit_layout::DisplayCommand>, paint: Vec<rustkit_layout::DisplayCommand>) {
    use rustkit_layout::DisplayCommand as Cmd;
    let mut iter = paint.into_iter();
    while let Some(cmd) = iter.next() {
        if let Cmd::FillPolygon { points, color } = &cmd {
            if let Ok(first) = <[(f32, f32); 4]>::try_from(points.as_slice()) {
                let rest = iter.as_slice().iter().take(127).take_while(|c| {
                    matches!(c, Cmd::FillPolygon { points, color: next } if points.len() == 4 && color == next)
                }).count();
                if rest >= 7 {
                    let mut quads = Vec::with_capacity(rest + 1);
                    quads.push(first);
                    for piece in iter.by_ref().take(rest) {
                        if let Cmd::FillPolygon { points, .. } = piece {
                            quads.push(points.as_slice().try_into().expect("four points"));
                        }
                    }
                    out.push(Cmd::FillQuads { quads: quads.into(), color: *color });
                    continue;
                }
            }
        }
        out.push(cmd);
    }
}

/// Tiles one SVG background may paint before the rest are dropped: each
/// tile is the document's whole command list again, so a 1px pattern
/// repeated across a page would otherwise multiply into millions. The
/// gradient lane caps at 50 per axis; this is the same total.
const MAX_SVG_BACKGROUND_TILES: usize = 2500;

/// The vector commands that paint `svg` as a CSS background of the box
/// `rect`: the document rendered once per tile the raster lane would draw
/// ([`rustkit_layout::background_tiles`]), clipped to the box. The
/// renderer only knows textures, so a `BackgroundImage` naming an SVG is
/// replaced by these, as an `<img>` of one is.
///
/// An SVG with no `width`/`height` has no size of its own: with a
/// `viewBox` it has a ratio and `auto` sizes it like `contain`; with
/// neither it fills the box (CSS Images 3, default sizing).
fn svg_background_commands(
    svg: &rustkit_svg::SvgDocument,
    rect: rustkit_layout::Rect,
    size: &rustkit_layout::BackgroundSize,
    position: (f32, f32),
    offset: (f32, f32),
    repeat: rustkit_layout::BackgroundRepeat,
) -> Vec<rustkit_layout::DisplayCommand> {
    let (width, height) = match (&svg.width, &svg.height, &svg.view_box) {
        (Some(_), Some(_), _) => svg.get_size(rect.width, rect.height),
        (_, _, Some(vb)) if vb.width > 0.0 && vb.height > 0.0 => {
            let scale = (rect.width / vb.width).min(rect.height / vb.height);
            (vb.width * scale, vb.height * scale)
        }
        _ => (rect.width, rect.height),
    };
    let mut tiles = rustkit_layout::background_tiles(rect, size, position, offset, repeat, width, height);
    if tiles.is_empty() {
        return Vec::new();
    }
    if tiles.len() > MAX_SVG_BACKGROUND_TILES {
        warn!(tiles = tiles.len(), "SVG background tile count over the cap; painting the first {MAX_SVG_BACKGROUND_TILES}");
        tiles.truncate(MAX_SVG_BACKGROUND_TILES);
    }
    let mut commands = vec![rustkit_layout::DisplayCommand::PushClip(rect)];
    for tile in tiles {
        // A standalone SVG document: `currentColor` is the initial black.
        for command in svg.render(tile.x, tile.y, tile.width, tile.height) {
            rustkit_layout::clip_vector_command(command, rect, &mut commands);
        }
    }
    commands.push(rustkit_layout::DisplayCommand::PopClip);
    commands
}


/// The most inputs a view holds for its next commit (LAT1c); more are
/// counted `no_frame`. A page that commits nothing through 256 inputs is
/// already the story.
const MAX_PENDING_INPUTS: usize = 256;

/// What a view holds for the document it shows: the document, its script
/// bindings, style and layout data, display list, scroll position and the
/// bookkeeping of its load. Split out of [`ViewState`] (Stage 0 of the
/// nested-browsing-contexts plan) so that a nested document can own one
/// too. A pure move: no field changed name, type or meaning, and
/// `ViewState` derefs to it, so `view.document` reads as before.
/// HTML §2.4.1 "document base URL": the first `<base>` with an `href`, in tree order,
/// its `href` parsed against the document's URL; else (none, or it does not parse) the
/// document's URL. The base for a followed link, a form's action and the document's
/// resources (NAV-FORMS); script reads the same through `document.baseURI`.
fn document_base_url(document: &Document, doc_url: Option<&Url>) -> Option<Url> {
    fn first_base_href(node: &Rc<Node>) -> Option<String> {
        if let NodeType::Element { tag_name, attributes, .. } = &node.node_type {
            if tag_name.eq_ignore_ascii_case("base") {
                if let Some(href) = attributes.get("href") {
                    return Some(href.clone());
                }
            }
        }
        node.children().iter().find_map(first_base_href)
    }
    let href = first_base_href(document.root());
    match (href, doc_url) {
        (Some(href), Some(doc)) => doc.join(href.trim()).ok().or_else(|| Some(doc.clone())),
        (Some(href), None) => Url::parse(href.trim()).ok(),
        (None, doc) => doc.cloned(),
    }
}

impl DocState {
    /// The document base URL ([`document_base_url`]), worked out again only after the
    /// DOM or the document's URL changed.
    fn base_url(&self) -> Option<Url> {
        let generation = rustkit_dom::mutation_generation();
        if let Some((at, url, base)) = self.base_url_cache.borrow().as_ref() {
            if *at == generation && *url == self.url {
                return base.clone();
            }
        }
        let base = match &self.document {
            Some(document) => document_base_url(document, self.url.as_ref()),
            None => self.url.clone(),
        };
        *self.base_url_cache.borrow_mut() = Some((generation, self.url.clone(), base.clone()));
        base
    }
}

struct DocState {
    url: Option<Url>,
    /// The document base URL as last worked out ([`DocState::base_url`]), with the
    /// DOM generation and document URL it was worked out for.
    base_url_cache: std::cell::RefCell<Option<(u64, Option<Url>, Option<Url>)>>,
    title: Option<String>,
    /// The HTTP status the view's document came with; None for a document
    /// that came from no response (`load_html`).
    http_status: Option<u16>,
    document: Option<Rc<Document>>,
    #[allow(dead_code)]
    layout: Option<Rc<LayoutBox>>,
    /// Where `layout` has its `position: fixed` boxes that the scroll
    /// leaves in place (`LayoutBox::held_fixed_paths`), read when the
    /// layout is stored. With none, a hit test is the pruned walk of the
    /// page; with some, those boxes and that walk. `None` (not known) is
    /// always safe: the boxes are then looked for on every hit test.
    held_fixed: Option<Vec<Vec<usize>>>,
    /// The view's display list, shared with the presenter's newest
    /// `FrameCommit` for it (`Arc`: one allocation, two owners; a new
    /// layout replaces it, nothing writes into it).
    #[allow(dead_code)]
    display_list: Option<Arc<DisplayList>>,
    #[allow(dead_code)]
    bindings: Option<DomBindings>,
    /// The canvases of the page's bindings, held apart from them: the
    /// display list reads what they drew while the page's own scripts have
    /// the bindings out of the view (`run_page_scripts`).
    canvases: Option<rustkit_bindings::CanvasSource>,
    /// Each canvas's paint from the last display list, by node
    /// (`canvas_paint::CanvasPaint`): a canvas whose recording and box did
    /// not change is not painted again.
    canvas_paints: HashMap<usize, canvas_paint::CanvasPaint>,
    /// The element the pointer was over at its last move (raw NodeId).
    hovered_node: Option<usize>,
    /// What the script writes flushed for the next relayout could restyle
    /// (incremental-restyle PR 1: logged, not acted on). Taken by
    /// `relayout`, which keeps it in `last_dirty`.
    pending_dirty: Option<restyle_invalidation::DirtySet>,
    /// RETAINED-STYLES-SPLICE cluster B: the elements whose class or id the flushed writes changed,
    /// and the parents whose children changed: the identity selectors under them may have changed
    /// with no restyle (`identity_roots`). Taken by `relayout` with `pending_dirty`.
    pending_identity: Vec<usize>,
    /// TREE-REUSE (a): the per-element styles of this view's last build, kept for the next one
    /// while `RUSTKIT_RETAINED_STYLES` is on (`RetainedStylesScope`).
    retained_styles: Option<StyleMemo>,
    /// Script wrote to the DOM since the title was last compared with the
    /// document's (`Engine::follow_script_title`).
    title_stale: bool,
    /// The most recent dirty set, including a flush that proved no relayout was needed.
    last_dirty: Option<restyle_invalidation::DirtySet>,
    /// A chain a sheet reads has changed since the last build.
    pointer_restyle: bool,
    /// Set by `relayout` for the build it is about to run: nothing but a
    /// pointer restyle asked for it, so it may keep the laid-out tree
    /// (`Engine::repaint_restyled`).
    restyle_only: bool,
    /// IDLE-RELAYOUT F1: paint-only animation frames out of view moved the
    /// laid-out boxes but built no display list, so `display_list` paints an
    /// older frame of them. The next render builds the list first.
    animation_list_behind: bool,
    /// What the last full layout was built with: the chains and the view's
    /// size (`Engine::repaint_restyled`).
    laid_with: Option<LaidWith>,
    /// The document selection as the engine paints it (`selection.rs`),
    /// and the drag that is moving it.
    doc_selection: Option<selection::DocSelection>,
    /// Current scroll offset (x, y) in pixels.
    scroll_offset: (f32, f32),
    /// Maximum scroll offset based on content size.
    max_scroll_offset: (f32, f32),
    /// External stylesheets loaded from <link> elements. Shared, so a
    /// relayout takes them without copying every rule, and so the rule
    /// index can tell the same list from a new one by identity
    /// (`SheetsFingerprint`).
    external_stylesheets: Rc<Vec<Stylesheet>>,
    /// The load skipped its pre-stylesheet layout because the document has
    /// `<link rel=stylesheet>` (render-blocking, as in Chrome): the layout
    /// with no sheets was cascaded in full and then thrown away.
    /// `load_subresources` takes this and lays out even if every sheet failed.
    initial_layout_deferred: bool,
    /// What the current document's scripts did on load (see [`ScriptRecord`]).
    script_log: Vec<ScriptRecord>,
    /// A panic came out of this document's JS (a live turn's timers): the context may be left mid-call
    /// (a frame pushed, the realm and recursion depth unrestored), so no more script runs in it. The load
    /// paths stop at their own `poisoned`; this is the same for the turns after the load.
    script_retired: bool,
    /// The document response's `Referrer-Policy` header, if it had a valid one.
    header_referrer_policy: Option<ReferrerPolicy>,
    /// Every image URL the last full `load_images` pass and the post-script
    /// passes after it looked at, loaded or not. The post-script pass
    /// fetches only what is not in here.
    images_attempted: std::collections::HashSet<Url>,
    /// The `<img>` elements (node ids) a `window.stop()` let go of: written and not yet fetched when
    /// it ran. An element written again after it, and any other element with the same URL, loads.
    stopped_images: std::collections::HashSet<usize>,
    /// The `frame_generation` the live loop last looked for script-added
    /// images at. A layout a live turn did not make itself (a scroll's
    /// observers and listeners, a click, a key) can show images too.
    images_planned_for: u64,
    /// The current document's fetch policy: a URL-loaded page with
    /// JavaScript on has one, anything else has none. The load's script
    /// requests and the live loop's go through the same one, so its request
    /// counters cover both.
    script_policy: Option<Arc<FetchPolicy>>,
    /// Script requests the live loop has started for the current document
    /// and not yet delivered.
    live_requests: Vec<script_net::LiveRequest>,
    /// Modules a dynamic `import()` asked for after the load that the live
    /// loop has started and not yet supplied, and how many it has started
    /// for the current document (the page's module cap).
    live_modules: Vec<script_net::LiveModule>,
    live_modules_started: usize,
    /// Image fetches the live loop has started for what the current
    /// document's scripts added, and not yet kept.
    live_images: Vec<script_net::LiveFuture<FetchedImages>>,
    /// MEDIA-AVF: the document's `<video>` / `<audio>` elements and their resources'
    /// fetches in flight (`media.rs`).
    media: media::MediaElements,
    /// Each with the element and run it is for: a fetch nobody waits on is dropped.
    live_media: Vec<(usize, u64, script_net::LiveFuture<media::MediaFetched>)>,
    /// Stylesheet fetches still out: the load's past its subresource
    /// budget (Z row S6) and those for links scripts inserted (CH2.E20).
    /// Each lands in `fetched_sheets` under its URL on a live turn.
    live_sheets: Vec<script_net::LiveFuture<(Url, Option<Stylesheet>)>>,
    /// The document's `<link rel=stylesheet>` elements in document order,
    /// each with its resolved URL: the load's, then as the live loop
    /// finds them. `external_stylesheets` is the sheet of each link whose
    /// fetch has landed, in this order ([`sheets_in_link_order`]), so a
    /// link cascades where it stands, the same URL in two links is two
    /// sheets, and a removed link takes its sheet with it (#984 R1 HOLD:
    /// an inserted link used to take a slot after every load sheet).
    sheet_links: Vec<SheetLink>,
    /// The `<link>` that owns each entry of `external_stylesheets`, so the
    /// cascade can place it among the `<style>` sheets in document order
    /// (`sheet_document_order`; #984 second HOLD: every external sheet
    /// used to come after every `<style>` sheet).
    external_sheet_owners: Rc<Vec<NodeId>>,
    /// Every sheet this document has fetched, by URL; `None` when the
    /// fetch failed or the body was not a sheet. A URL is fetched once per
    /// document (`sheet_urls_seen`) however many links name it.
    fetched_sheets: std::collections::HashMap<Url, Option<Stylesheet>>,
    /// Every stylesheet link URL this document has requested, the load's
    /// and those its scripts inserted since (CH2.E20), so a link is
    /// fetched once.
    sheet_urls_seen: std::collections::HashSet<Url>,
    /// YAHOO-Y1: the stylesheet links that have fired `load` or `error`, by
    /// owner, with the URL they fired for (an `href` change fires again).
    sheet_link_events: std::collections::HashMap<NodeId, Url>,
    /// YAHOO-Y1: the document's `<link rel=preload as=style>` elements: each
    /// URL is fetched once into `fetched_sheets` (a stylesheet link naming
    /// it later takes that sheet) and the link fires `load` or `error`.
    style_preloads: Vec<SheetLink>,
    /// The frame generation at which the live loop last looked for
    /// stylesheet links the page's scripts inserted; `None` until the
    /// first live turn of this document.
    sheets_checked_for: Option<u64>,
    /// External classic scripts the page inserted whose fetches are still
    /// out, or finished and not yet run. The fetch is not tied to a turn
    /// deadline. A live turn runs one whose fetch has finished (an
    /// `async = false` script waits for the in-order scripts before it) and
    /// fires `load` or `error`. A new document retires the queue.
    live_inserted: script_net::InsertedScripts,
    /// Navigation whose `window` `load` is waiting on [`Self::live_inserted`].
    /// Set only by [`Engine::load_url_yielding`], after `DOMContentLoaded`,
    /// when an inserted script is still queued. `None` for [`Engine::load_url`]
    /// and for a page that inserted nothing: those fire `load` before they
    /// return. A newer document clears it without firing `load`.
    load_tail: Option<u64>,
    /// POST-NAVIGATION: a form POST handed to the embedder as a navigation to its action URL and
    /// not yet loaded. The embedder navigates by URL, so the body waits here and the next load of
    /// exactly that URL sends it ([`Engine::arm_submission`]).
    armed_post: std::cell::RefCell<Option<ArmedPost>>,
    /// Who started the navigation the embedder was last handed (`take_script_navigation*`), for the load of
    /// that URL: its Sec-Fetch-Site, Sec-Fetch-User and Referer (NAV-INITIATOR-METADATA).
    nav_initiator: std::cell::RefCell<Option<NavInitiator>>,
    /// WINDOW-OPEN: the bodies of POST forms aimed at a new tab, by action URL, until
    /// [`Engine::take_open_requests`] hands them out with their requests.
    open_posts: std::cell::RefCell<Vec<(String, OpenPost)>>,
    /// Navigations this view has begun (`begin_nav_as`): an armed POST is for the next one only.
    navs_begun: u64,
    /// Causes noted since the last relayout (see `relayout_cause`).
    relayout_pending: PendingCauses,
    /// Relayouts since the current document was committed, by cause.
    relayout_stats: RelayoutStats,
    /// What the style and layout build reads and writes of this view
    /// (`layout_ctx::ViewLayout`): focus, the pointer chains, control
    /// state, the sheet cache, the rule index, html's overflow.
    lay: Rc<layout_ctx::ViewLayout>,
}

/// A same-origin `<iframe>`'s document, loaded into a child realm of its
/// view's runtime (nested browsing contexts, Stage 2; only with
/// `EngineConfig::nested_contexts`).
struct FrameState {
    /// The frame's document as an offscreen view of this engine: its own
    /// style, layout, display list, timers and script network, with the
    /// child realm's bindings (Stage 3). Its display list is painted into
    /// the parent's at the iframe's content box.
    view: EngineViewId,
    scroll_index: rustkit_renderer::ScrollIndex,
    #[allow(dead_code)]
    url: Url,
}

/// The display-list key of the iframe element `node`'s replaced box.
fn frame_key(node: usize) -> String {
    format!("rustkit-frame:{node}")
}

fn frame_node(key: &str) -> Option<usize> {
    key.strip_prefix("rustkit-frame:").and_then(|n| n.parse().ok())
}

/// The document that started a navigation, held for the load of its URL ([`DocState::nav_initiator`]). As an
/// [`ArmedPost`], it goes with navigation `after_nav + 1` of that URL and no other, within `ARMED_POST_TTL`.
#[derive(Debug, Clone)]
struct NavInitiator {
    url: Url,
    /// The page that asked: the request's referrer (Sec-Fetch-Site's other side, the Referer's source).
    from: Url,
    policy: ReferrerPolicy,
    /// The page had transient user activation when the navigation was taken (a click, a key press).
    user: bool,
    armed_at: std::time::Instant,
    after_nav: u64,
}

/// A form POST waiting for its navigation to load (POST-NAVIGATION).
struct ArmedPost {
    /// The action URL the embedder was told to navigate to.
    url: Url,
    body: Vec<u8>,
    content_type: String,
    /// The page that submitted the form: the Referer's source and the Origin's.
    from: Url,
    /// That page's referrer policy: the POST's Referer, and whether its Origin is `null` (POST-FORM-REFERRER).
    policy: ReferrerPolicy,
    armed_at: std::time::Instant,
    /// `navs_begun` when armed: the POST goes with navigation `after_nav + 1` and no other.
    after_nav: u64,
}

/// How long an armed POST waits for its load. The embedder starts the load in the same turn (a
/// channel hop); a navigation that never comes must not turn a later typed address into a POST.
const ARMED_POST_TTL: std::time::Duration = std::time::Duration::from_secs(10);

struct ViewState {
    /// The top-level document's state (see [`DocState`]).
    doc: DocState,
    /// The view's frames by the parent document's iframe node id
    /// (`EngineConfig::nested_contexts`), and the navigation they belong to.
    frames: HashMap<usize, FrameState>,
    frames_nav: u64,
    /// What the last wheel moved, while a run of wheels holds to it.
    wheel_gesture: Option<WheelGesture>,
    /// CH2.E7: a styled scrollbar's thumb being dragged, from the press to
    /// the release.
    scrollbar_drag: Option<ScrollbarDrag>,
    /// CH2.E7: the scroller whose thumb the pointer is over (`:hover`).
    scrollbar_hover: Option<WheelTarget>,
    /// CH2.E7: the element a press on a styled scrollbar went to (the
    /// scroller, or the root element for the viewport's bar). Until the
    /// release, the press's mouse events target it, and the release fires
    /// no `click` (Chrome).
    scrollbar_pressed: Option<usize>,
    /// Counts the display lists this view has been given.
    frame_generation: u64,
    presented: Option<PresentedFrame>,
    /// Counts the frames this view has presented (a diagnostic: the threads
    /// plan's per-view frame count; the tests read it to see how many draws
    /// one input cost).
    frames_presented: u64,
    /// SKIP-IDENTICAL-RENDER: commits that were the frame on screen, so not drawn again.
    frames_unchanged: u64,
    /// CH3.A7: the app owns this view (its chrome, a panel). Only a
    /// document the app loads into such a view (`load_html`) gets the app
    /// bridge (`window.ipc`, `window.hiwaveChrome`); web content never does.
    app_owned: bool,
    viewhost_id: ViewId,
    /// The element the developer tools outline on this page
    /// (`Engine::devtools_highlight`), drawn over the display list.
    devtools_highlight: Option<usize>,
    /// The inputs the view took since its last commit
    /// (`Engine::note_input`; moves sampled, the earliest kept); they ride
    /// the next commit for the input-to-present log (LAT1c), or are
    /// counted `no_frame` when their turn changed no frame.
    input_pending: Vec<InputMark>,
    /// Inputs since the last commit that presented no frame of their own.
    inputs_unpresented: u32,
    /// The host of the view's current visit, as `wgate::begin_visit` was
    /// told it (`-` for an HTML load), for the commit's [`wgate::VisitTag`].
    visit_host: Arc<str>,
    /// The view's stop state: the interrupt word another thread (the
    /// watchdog, later the user's Stop) sets to end its running script.
    /// Lives as long as the view; each new document's bindings get it.
    control: Arc<rustkit_js::ViewControl>,
    navigation: NavigationStateMachine,
    /// This view's newest navigation (threads plan M3b): one more for each
    /// `load_url` or `load_html`, never for Stop. A load captures it before
    /// its first await and re-checks it, and the view's cancel watermark
    /// (`ViewControl::cancel_nav`), at every await and between its scripts
    /// and subresource phases. A newer navigation, `Engine::stop` or a
    /// [`NavCanceller`] on another thread makes the load stale, and a stale
    /// load abandons without touching view state.
    ///
    /// Fetches still out when a load is cancelled are dropped with the
    /// load's future; their responses never reach the engine.
    nav_id: u64,
    /// Wakes a load waiting on the network when its navigation is
    /// cancelled from another thread ([`NavCanceller`]).
    nav_signal: Arc<tokio::sync::Notify>,
    /// The decode pool's key (D1): a decode that comes back with an older
    /// one is dropped. Bridged to `nav_id`, not replaced by it: it moves on
    /// with every new `nav_id` and also on every Stop and observed cancel,
    /// so Stop on a loaded page still drops the decodes it has out while
    /// later images on the same document (and `nav_id`) decode normally.
    decode_epoch: u64,
    #[allow(dead_code)]
    nav_event_rx: mpsc::UnboundedReceiver<LoadEvent>,
    /// A listener cancelled the `pointerdown` of the press in progress:
    /// its `mousedown` and `mouseup` are not fired (Pointer Events §11.3).
    compat_mouse_suppressed: bool,
    /// CH2.E22: the last focus the user moved was moved by the pointer
    /// (Chromium's last focus type): script's focus then matches
    /// `:focus-visible` only on a control that takes typed text. False
    /// until the first, and after a focus moved from the keyboard. Kept
    /// across documents, as Chromium keeps it per page.
    focus_by_pointer: bool,
    /// CH2.E22: the focused button a Space keydown went to; its keyup
    /// clicks it.
    space_armed: Option<usize>,
    /// MULTI-VIEW-TABS: the keys whose keydown the page heard and whose
    /// keyup it has not (key code, key), so a tab hidden mid-press hears
    /// their keyup (`tab_focus.rs`).
    keys_held: Vec<(u32, String)>,
    /// Where the pointer was at its last move, in viewport coordinates.
    pointer_at: Option<(f32, f32)>,
    /// The frame (`frame_generation`, scroll offset) the hovered chain was
    /// last hit-tested against (CH2.E15): a frame whose boxes or scroll
    /// moved since hit-tests the still pointer again.
    hover_hit_at: Option<(u64, (f32, f32))>,
    /// The primary button is held: between a press and its release.
    primary_button_down: bool,
    /// The element the press in progress landed on (raw NodeId).
    press_target: Option<usize>,
    /// The image button the person's click being handled hit, and where in it from
    /// its padding edge, for the submission's `name.x`/`name.y` (`click_at_point`).
    image_click: std::cell::Cell<Option<(usize, i32, i32)>>,
    select_drag: Option<selection::SelectDrag>,
    /// Which press of a multi-click the button went down for (1 single,
    /// 2 double...): the release fires `dblclick` after the second.
    press_clicks: u32,
    /// The click count the press or release being dispatched reports as
    /// `detail` (`mousedown`, `mouseup`, `click`, `auxclick`; CH2.E4).
    event_clicks: u32,
    /// What the window was last told about the pointer: the cursor and
    /// the tooltip (CH2.E4, `PageEvent::Cursor` / `Tooltip`).
    hover_reported: Option<HoverFeedback>,
    /// HTML drag and drop: the press's drag candidate, or the drag in
    /// progress (drag_drop.rs).
    drag: drag_drop::DragState,
    /// The press in progress has had its say on the focus (it moved it, or
    /// a listener cancelled the press): the release leaves the focus alone.
    press_settled_focus: bool,
    /// Whether the view itself has focus.
    view_focused: bool,
    /// The view host said the view lost the system focus and has not said
    /// it came back: `document.hasFocus()` is false. A view that was never
    /// told either way (a headless one) reads as focused.
    view_blurred: bool,
    /// Headless bounds (only set for headless views, None for window-based views).
    headless_bounds: Option<Bounds>,
    /// Bounds the view was given since its last layout (`set_view_bounds`):
    /// the next live turn lays out once, at these, and fires `resize`.
    pending_resize: Option<Bounds>,
    /// The viewport last published to the page (`window.innerWidth` /
    /// `innerHeight`). A later resize at this size is not an event, and a
    /// queued size the view has already left is not dispatched.
    announced_viewport: Option<(u32, u32)>,
    /// The view's Inspector record (see `inspector`).
    inspector: Arc<Inspector>,
    /// WEB-STORAGE-ORIGIN: the view's browsing context for web storage. It
    /// outlives navigations: `sessionStorage` is the tab's, per origin.
    storage_tab: web_storage::Tab,
    /// #1839 R2: the app's tab this view shows ([`Engine::set_storage_tab`]).
    /// The app shows every tab in one view, so `sessionStorage` is keyed by
    /// this when it is set, and by the view's own tab otherwise.
    app_storage_tab: Option<u64>,
}

impl Engine {
    /// Whether a panic retired this view's script (`DocState::script_retired`).
    #[cfg(test)]
    pub(crate) fn script_retired(&self, id: EngineViewId) -> bool {
        self.views.get(&id).is_some_and(|view| view.doc.script_retired)
    }
}

impl DocState {
    /// The page's script context, unless a panic retired it (`script_retired`): then none, and every
    /// path that would run page script (input events, `execute_script`, a live turn) sees a document
    /// without one.
    fn live_bindings(&self) -> Option<&DomBindings> {
        if self.script_retired {
            None
        } else {
            self.bindings.as_ref()
        }
    }
}

impl std::ops::Deref for ViewState {
    type Target = DocState;
    fn deref(&self) -> &DocState {
        &self.doc
    }
}

impl std::ops::DerefMut for ViewState {
    fn deref_mut(&mut self) -> &mut DocState {
        &mut self.doc
    }
}

impl ViewState {
    /// WEB-STORAGE-ORIGIN: the store key of the tab this view shows: the
    /// app's tab when the app named one, else the view's own.
    fn storage_key(&self) -> u64 {
        self.app_storage_tab.map_or_else(|| self.storage_tab.id(), web_storage::app_tab_key)
    }

    /// `external_stylesheets` and `external_sheet_owners` from the links
    /// and the fetched sheets, in document order, each sheet under its
    /// link's media (CH2.E20). A new `Rc` each time: the build's sheet
    /// fingerprint tells the lists apart by identity.
    fn rebuild_link_sheets(&mut self) {
        let (owners, sheets) = link_sheets(&self.sheet_links, &self.fetched_sheets);
        self.external_sheet_owners = Rc::new(owners);
        self.external_stylesheets = Rc::new(sheets);
        self.publish_link_sheets();
    }

    /// Row LINK-STYLESHEET-CSSRULES: give the document each stylesheet
    /// link's loaded sheet, so its CSSOM `cssRules` are the sheet's rules
    /// (web_cssom.js parses the text as it does a `<style>`'s). Another
    /// origin's sheet is published without text: its `cssRules` throws.
    fn publish_link_sheets(&self) {
        let Some(document) = self.document.as_deref() else {
            return;
        };
        let sheets = self
            .sheet_links
            .iter()
            .filter_map(|link| {
                let sheet = self.fetched_sheets.get(&link.url)?.as_ref()?;
                Some((link.owner, sheet.cssom_text.clone()))
            })
            .collect();
        document.set_link_sheets(sheets);
    }

    /// What `log`'s writes could restyle, against the rule index this view
    /// was last built with (see `restyle_invalidation`).
    fn dirty_set(&self, log: &rustkit_bindings::MutationLog) -> restyle_invalidation::DirtySet {
        let Some(document) = self.document.as_deref() else {
            return restyle_invalidation::DirtySet::full("no_document");
        };
        let index = self.lay.rule_reads.borrow();
        let trees = self.lay.tree_styles.borrow();
        restyle_invalidation::DirtySet::compute_in_trees(
            log,
            document,
            index.as_deref().map(|ix| &ix.reads.invalidation),
            Some(&*trees as &dyn restyle_invalidation::TreeIndexes),
        )
    }

    /// An empty selector invalidation set alone is insufficient. Only skip a
    /// complete batch of unobserved HTML data or ARIA attributes. No structural
    /// writes, lost records, shadow selectors, inline styles or forced tree
    /// can ride along. The caller still runs observers and follows focus.
    fn only_unread_metadata(&self, log: &rustkit_bindings::MutationLog) -> bool {
        if log.full || log.records.is_empty()
            || !log.records.iter().all(|r| r.kind == rustkit_bindings::MutationKind::Attribute
                && r.attr.as_deref().is_some_and(|name| name.starts_with("data-") || name.starts_with("aria-")))
            || self.layout.is_none() || self.display_list.is_none()
            || self.pending_dirty.is_some() || !self.relayout_pending.is_empty()
            || self.pointer_restyle || self.lay.forced_tree.borrow().is_some()
            || incremental_layout::mode() != incremental_layout::Mode::Off || !retained_styles_off()
            || forced_reuse::animations_refuse(&self.lay).is_some()
        {
            return false;
        }
        let Some(document) = self.document.as_deref() else { return false };
        if document.has_shadow_roots() {
            return false;
        }
        let reads = self.lay.attr_reads.borrow();
        let Some(names) = reads.as_ref() else { return false };
        log.records.iter().all(|r| {
            !names.iter().any(|name| Some(name) == r.attr.as_ref())
                && document.get_node(rustkit_dom::NodeId::new(r.node)).is_some_and(|node| {
                    matches!(&node.node_type, NodeType::Element { namespace, .. }
                        if namespace.is_empty() || namespace == "http://www.w3.org/1999/xhtml")
                        // Plain inline declarations cannot read an attribute.
                        // Keep the conservative path for functions (attr,
                        // var, ...), escapes and unknown substitutions.
                        && node.get_attribute("style").is_none_or(|s| !s.contains(['(', '\\']))
                        && drawing_ancestor(document, r.node).is_none()
                })
        })
    }

    /// Log the outgoing document's relayout totals and start counting
    /// afresh. Both load paths call this before they store the new URL.
    fn summarize_relayouts_for_navigation(&mut self) {
        let stats = std::mem::take(&mut self.relayout_stats);
        self.relayout_pending = PendingCauses::default();
        // FORCED-READ: the outgoing document's forced builds, by stage.
        let (forced_build_ms, forced_layout_ms) = self.lay.forced_stage_ms.take();
        if stats.relayouts == 0 {
            return;
        }
        let url = self
            .url
            .as_ref()
            .map(relayout_cause::summary_url)
            .unwrap_or_default();
        info!(
            "relayout summary url={} relayouts={} by_cause={} causes={} mutations={} trees_reused={} total_ms={:.1} layouts_skipped={} animation_frames_painted={} animation_paint_ms={:.1} forced_layouts={} forced_ms={:.1} forced_build_ms={:.1} forced_layout_ms={:.1} forced_styles={} forced_style_ms={:.1}",
            url,
            stats.relayouts,
            stats.by_first_cause,
            stats.by_cause,
            stats.mutations,
            stats.trees_reused,
            stats.total_ms,
            stats.layouts_skipped,
            stats.animation_frames_painted,
            stats.animation_paint_ms,
            stats.forced_layouts,
            stats.forced_ms,
            forced_build_ms,
            forced_layout_ms,
            stats.forced_styles,
            stats.forced_style_ms
        );
        // LAT22 probe: why the document's forced reads built the tree.
        let reasons = std::mem::take(&mut *self.lay.forced_build_reasons.borrow_mut());
        if !reasons.is_empty() {
            let field = reasons.iter().map(|(why, n)| format!("{why:?}:{n}")).collect::<Vec<_>>().join(",");
            // No URL: the relayout summary just above names the document.
            info!("forced read builds reasons={{{}}}", field);
        }
    }

    /// Drops what belonged to the last document. Both load paths call
    /// this where they store the new one, before anything is laid out.
    fn reset_for_new_document(&mut self) {
        // A new document invalidates every per-node side table. NodeId is
        // PER-DOCUMENT (each Document restarts its counter at 1), so a
        // surviving entry keyed by raw id 4 would be read as the NEW page's
        // node 4: the previous page's typed text painted into a fresh
        // control, with first-focus seeding skipped because the key already
        // exists. The old doc comment claimed reload dropped this map; it
        // did not, and asserting a lifetime the code does not implement is
        // how a silent correctness bug hides in plain sight.
        // (Prometheus, #110 R1 must-fix.)
        svg_prepass::clear_custom();
        self.lay.edit_states.borrow_mut().clear();
        self.lay.tree_styles.borrow_mut().clear();
        self.lay.checked_states.borrow_mut().clear();
        self.lay.shown_images.borrow_mut().clear();
        *self.lay.failed_images.borrow_mut() = layout_ctx::FailedImages::default();
        *self.lay.loaded_images.borrow_mut() = layout_ctx::LoadedImages::default();
        self.lay.select_popup.borrow_mut().take();
        self.lay.select_popup_release.set(false);
        self.lay.select_popup_opening_press.set(false);
        self.lay.element_scrolls.borrow_mut().clear();
        self.lay.scrollbar_marks.borrow_mut().clear();
        self.lay.root_scrollbar.set(false);
        self.lay.container_sizes.borrow_mut().clear();
        *self.lay.container_facts.borrow_mut() = container_query::BuildFacts::default();
        self.lay.container_rules.set(false);
        self.lay.cq_units_seen.set(false);
        self.lay.incremental_layout.borrow_mut().take();
        self.lay.focused_node.set(None);
        // Likewise the old page's transitions and their per-node values.
        self.lay.animations.borrow_mut().reset();
        // LAT14: and the animated-style layer the page's Web Animations
        // wrote, with the CSS animations published to script and script's
        // controls of them: per raw NodeId as well, and shared with every
        // document's bindings. Until 2026-11-08 it survived the swap: the
        // next document's animation frames found a layer entry for a node
        // the new page never captured and every one was laid out in full
        // (`LayoutCtx::animation_frame`), and a new element that took the
        // old node's id painted the old page's animated values.
        *self.lay.animated.borrow_mut() = rustkit_bindings::AnimatedStyles::default();
        self.wheel_gesture = None;
        self.animation_list_behind = false;
        self.scrollbar_drag = None;
        self.scrollbar_hover = None;
        self.scrollbar_pressed = None;
        self.hovered_node = None;
        self.lay.hover_chain.borrow_mut().clear();
        self.lay.active_chain.borrow_mut().clear();
        self.lay.focus_chain.borrow_mut().clear();
        self.lay.focus_visible.set(false);
        self.lay.rule_reads.borrow_mut().take();
        self.pending_dirty = None;
        self.pending_identity.clear();
        self.retained_styles = None;
        self.last_dirty = None;
        self.pointer_restyle = false;
        self.restyle_only = false;
        self.laid_with = None;
        self.pointer_at = None;
        self.hover_hit_at = None;
        self.primary_button_down = false;
        self.press_target = None;
        self.drag = drag_drop::DragState::default();
        self.press_settled_focus = false;
        self.doc_selection = None;
        self.select_drag = None;
        self.compat_mouse_suppressed = false;
        self.script_log.clear();
        self.script_policy = None;
        // The last document's canvases: the next bindings install their own
        // (Prometheus, #905 R1: a failed bindings creation must not leave
        // the old page's canvases painting into same-id nodes).
        self.canvases = None;
        self.canvas_paints.clear();
        // The last document's requests are nobody's now.
        self.live_requests.clear();
        self.live_modules.clear();
        self.live_modules_started = 0;
        self.live_images.clear();
        self.media = media::MediaElements::default();
        self.live_media.clear();
        self.lay.media_sizes.borrow_mut().clear();
        self.live_sheets.clear();
        self.sheet_links.clear();
        self.external_sheet_owners = Rc::default();
        self.fetched_sheets.clear();
        self.sheet_urls_seen.clear();
        self.sheet_link_events.clear();
        self.style_preloads.clear();
        self.sheets_checked_for = None;
        // The previous document's inserted scripts must not run here. A
        // fetch still out is discarded when its result arrives. A load tail
        // parked on that document must not fire `load` on this one.
        if let Some(nav_id) = self.load_tail.take() {
            self.control.end_load(nav_id);
        }
        self.live_inserted.retire(self.nav_id);
        // The last document's sheets, before the first layout of this one.
        // `load_subresources` assigns the new document's when they have
        // been fetched, which is after a document that links none has been
        // laid out; and `load_html` fetches nothing at all.
        self.external_stylesheets = Rc::default();
        // And the parsed `<style>` sheets: correct to keep (they are keyed
        // by text), but the new document is unlikely to share them.
        self.lay.sheet_cache.borrow_mut().clear();
        self.lay.prepared_sheets.borrow_mut().take();
        self.initial_layout_deferred = false;
        self.images_attempted.clear();
        self.stopped_images.clear();
    }
}

/// Engine configuration.
#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// User agent string.
    pub user_agent: String,
    /// Enable JavaScript.
    pub javascript_enabled: bool,
    /// Enable cookies.
    pub cookies_enabled: bool,
    /// Default background color.
    pub background_color: [f64; 4],
    /// Disable animations and transitions for deterministic parity captures.
    /// When true, all CSS animations and transitions are ignored during rendering.
    pub disable_animations: bool,
    /// The page clock has no real time in it (virtual time plus a fixed step per read), so a capture
    /// that steps the timers reproduces every `t`-driven frame. Off by default: a live page reads a
    /// clock that flows. Its own switch, not a side effect of `disable_animations`.
    pub deterministic_page_clock: bool,
    /// The document timeline reads each animation frame's exact grid time, with no real time in it
    /// (TIMELINE1): script animations compute from it, so a capture reads the same animation times
    /// every run, however long its turns take in real time. Frame callbacks' timestamps and
    /// `performance.now()` still flow. Off by default: a live page's timeline is its frames' stamps.
    pub grid_frame_stamps: bool,
    /// The load's timer horizon is cut into frames of virtual time (LOAD-VIRTUAL-TIME): the page is
    /// laid out and its observers are told between timers of different 16 ms frames of the timers'
    /// clock, never inside one. Off, a slice ends once 16 ms of real time has passed, so where the
    /// layouts and observer callbacks fall among the timers depends on how fast the engine runs
    /// (walmart: a faster layout put more timers in a slice, and the page opened a dialog it did not
    /// open at the slower speed). Off by default: a window publishes frames on the real clock.
    pub virtual_load_frames: bool,
    /// How long the page's scripts may execute on the load path. Only
    /// JavaScript counts: a fetch, a module load, or any other network
    /// wait does not. Once the executions so far have used it, a script
    /// not yet started is recorded as over budget. A script already
    /// running is bounded by the loop-iteration limit, and by this only
    /// with `interrupt_scripts_at_budget` (the watchdog is armed for that
    /// one execution: the script, a callback, or a microtask drain).
    /// An external script the page inserted while the document was still
    /// loading does not spend this budget on its fetch, and it does not
    /// delay `DOMContentLoaded`. It does delay `window` `load` and
    /// `readyState` `complete` until that script has run and fired `load`
    /// or `error`.
    pub script_budget_ms: u64,
    /// CAPTURE-SCRIPT-BUDGET: charge the load's `script_budget_ms` in units of JavaScript work
    /// (`rustkit_js::work_units`: one per function call and one per loop back-edge), each counted as
    /// this many nanoseconds, instead of in wall-clock time. Whether a later script runs then depends
    /// on the work the earlier ones did, not on how fast the machine did it (walmart's offline replay,
    /// 2026-11-26: 3.7 s of script idle, 5.3 to 11 s with the memo off or every core busy, the 5 s
    /// budget in between, and its header scripts ran only in the first). `None`, the default and the
    /// app's: wall-clock time. With `interrupt_scripts_at_budget` too (a capture's default,
    /// REPLAY-INTERRUPT-DEFAULT), the units still decide whether a later script runs, and the
    /// watchdog only stops an execution that reaches its stop (`live_script_stop_ms`) in real
    /// time. A live turn's budget stays wall-clock time.
    pub script_budget_unit_ns: Option<u64>,
    /// With `script_budget_unit_ns`: the units of work charged for each element a layout forced by
    /// script lays out (a geometry read after a write in the same execution, which builds the
    /// document's styles and boxes before the script goes on). The units of JavaScript do not see
    /// that work; on a layout-heavy page it is most of the script's time (squarespace's offline
    /// replay, 2026-11-29: with layout uncounted its timers ran on to 405 callbacks and 35 relayouts,
    /// where real time had stopped them at 256 and 9). A count, not a time, so a fixed replay stops
    /// at the same place on every run. 0 leaves layout uncounted.
    pub script_budget_layout_units_per_element: u64,
    /// With `script_budget_unit_ns`: the real time the load's scripts may still take, so a page whose
    /// time goes to work the units do not count (layout, native built-ins) still ends its load. The
    /// load's timers count too: on github's live page (2026-11-27) they ran 10 s of mostly native
    /// work, where the 5 s wall-clock budget had stopped them, and lyft's capture then passed the
    /// board's 30 s timeout. 10 s, twice the default budget: above walmart's script time with every
    /// core busy and the layout memo on (6.2 s), below a capture's timeout.
    pub script_budget_wall_backstop_ms: u64,
    /// How far the page's virtual timer clock runs after `load`.
    pub timer_horizon_ms: u64,
    /// Iterations any single loop in a page script may run before Boa
    /// throws an error the script cannot catch. It is the guard for a config
    /// without `interrupt_scripts_at_budget`; with the watchdog on, the time
    /// budget stops a runaway and this is only a backstop. 10M ended a
    /// legitimate heavy loop in 50 to 70 ms in an optimized build (JS1).
    pub script_loop_iteration_limit: u64,
    /// Device pixel ratio an image's `srcset` is selected for (E54b): 1.0 for the headless and
    /// parity captures, the display's scale in the app. Not a layout scale: boxes stay in CSS px.
    pub device_pixel_ratio: f32,
    /// Wall-clock budget for each subresource phase of a load (stylesheets,
    /// then web fonts, then images). A fetch not finished when its phase's
    /// budget runs out is dropped, and the page renders without it. The
    /// network client's own timeout (30s) equals the real-site board's
    /// whole capture budget, so one stalled stylesheet used to blank the page.
    pub subresource_budget_ms: u64,
    /// Register the script-network bridge on pages loaded from a URL, so
    /// the page's `XMLHttpRequest`/`fetch` (built on the bridge) can reach
    /// the network, always under the page's `FetchPolicy`. Off: those
    /// names do not exist on the page at all.
    pub script_network_enabled: bool,
    /// Rounds of take-requests / fetch / deliver the engine runs after the
    /// page's scripts and after each lifecycle step. A response handler can
    /// start more requests; whatever is still pending after the last round
    /// completes with a network error.
    pub script_network_rounds: u32,
    /// Same-origin `<iframe>` documents (nested browsing contexts, Stage 2
    /// of docs/diagnostics/2026-11-11/nested-browsing-contexts-plan.md).
    /// Off by default: an iframe stays an empty box with `contentWindow`
    /// null, as before.
    pub nested_contexts: bool,
    /// `WebAssembly` in every realm (WASM W1, docs/design/WASM-W1.md). Off
    /// unless `HIWAVE_WEBASSEMBLY=1`: defining it changes what real pages do
    /// (they take their wasm path), and W1 has stated gaps (no memory grow).
    pub webassembly: bool,
    /// With nested contexts on: pre-built spare frames, so a frame inserted
    /// by script has its about:blank document at once (JETSTREAM-IFRAME-SYNC).
    /// On by default; tests can set this to `false` to compare late attach.
    pub frame_spares: bool,
    /// Optional replay proxy URL (test-only, for deterministic HAR replay).
    pub replay_proxy: Option<Url>,
    /// A cookie jar shared with other engines (MULTI-VIEW-TABS: the app's one
    /// jar for every tab). `None`: the engine's loader keeps a jar of its own.
    pub cookie_jar: Option<Arc<rustkit_net::CookieJar>>,
    /// Stop a page script that is still running when `script_budget_ms` is
    /// spent, at its next call into the host (a read or write of the
    /// document: most DOM methods; a property the bindings keep in script
    /// is not one), with an error the script cannot catch. Off by default: the board is
    /// measured with scripts that run to their end, and a script cut at
    /// the budget is a different frame. The live app turns it on, where a
    /// script that does not end is a window that does not answer. With
    /// [`Self::live_script_stop_ms`] set (the app) a started script is
    /// stopped there instead, and the spent budget only keeps the next one
    /// in that phase from starting (each load phase installs its budget).
    pub interrupt_scripts_at_budget: bool,
    /// How long the script of one live-loop turn may execute
    /// (`pump_live`: timer callbacks and response handlers), and how long
    /// the listeners of one input event may (a mouse event, a key, the
    /// `input` of a typed key, a `resize`). Network waits inside the turn
    /// do not count. Read only with `interrupt_scripts_at_budget`; the
    /// watchdog is armed once per execution, and script still running when
    /// its allowance is spent is stopped.
    ///
    /// This is the turn's **allowance**, what frame pacing rests on: once
    /// the turn's JavaScript has spent it, no further callback starts in the
    /// turn (the rest go out on the next turn, after this one's frame). With
    /// [`Self::live_script_stop_ms`] unset it is also where a running script
    /// is stopped.
    pub live_turn_budget_ms: u64,
    /// Where a live script is **stopped**, apart from the allowance (owner,
    /// 2026-11-21: stop a script at 30 s, [`LIVE_SCRIPT_STOP_MS`]; how much
    /// script a turn runs before yielding to rendering stays
    /// [`Self::live_turn_budget_ms`]). With it set, one execution of a live
    /// turn (a timer callback, a response handler, a microtask drain) and
    /// the listeners of one input event may each run this long before they
    /// are stopped, however much of the turn's allowance is left; the turn
    /// still starts no further callback once its allowance is spent. Never
    /// below the allowance: a raised allowance raises the stop with it.
    /// `None` (the engine's default): the stop is the allowance, as before.
    ///
    /// A load's executions are stopped here too, never below
    /// [`Self::script_budget_ms`], which then only decides whether the next
    /// one starts (load budget fix B, owner 2026-12-02).
    pub live_script_stop_ms: Option<u64>,
    /// Copy, cut and paste use the system clipboard (macOS `NSPasteboard`,
    /// CH2.E3; on Windows the Windows clipboard) instead of an in-memory one. Off by default: tests and
    /// captures must not touch the user's clipboard. The app turns it on.
    pub system_clipboard: bool,
    /// The embedder loads the URL a page's script asks for
    /// ([`Engine::take_script_navigation`]), as the live app does. A load
    /// whose scripts have asked to leave then does not wait for the images
    /// those scripts added: nobody will see that page. Off by default: a
    /// capture never follows the page, and shows it as it was.
    pub follows_script_navigation: bool,
    /// What the page asks of the network once its `load` event has fired
    /// (a load handler's `fetch`, an XHR, an `<img>` a beacon appends, and
    /// the same from the load's timers) is left to the live loop
    /// ([`Engine::pump_live`]): the load neither waits for it nor delays
    /// `PageLoaded`. What was asked before `load` keeps the load waiting,
    /// as it does today. The live app turns it on: those requests are
    /// tracking pings that may never stop. Off by default: a capture shows
    /// the page once what it asked for has arrived.
    pub post_load_requests_live: bool,
    /// Whether views keep an Inspector buffer, and how URLs in its events
    /// are shown (see `inspector`). By default a view records nothing until
    /// a panel attaches, then keeps a
    /// [`TAB_RING_CAPACITY`](inspector::TAB_RING_CAPACITY) ring
    /// ([`InspectorConfig::tab`]; `HIWAVE_DEVTOOLS_RING=1` keeps it from
    /// the start); a sink attached with
    /// [`Engine::add_inspector_sink`] turns recording on for its view.
    pub inspector: InspectorConfig,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            // HiWave's one network identity (docs/NETWORK_IDENTITY.md).
            user_agent: rustkit_http::default_user_agent(),
            javascript_enabled: true,
            cookies_enabled: true,
            background_color: [1.0, 1.0, 1.0, 1.0], // White
            disable_animations: false,
            deterministic_page_clock: false,
            grid_frame_stamps: false,
            virtual_load_frames: false,
            script_budget_ms: 5_000,
            script_budget_unit_ns: None,
            script_budget_layout_units_per_element: SCRIPT_LAYOUT_UNITS_PER_ELEMENT,
            script_budget_wall_backstop_ms: 10_000,
            timer_horizon_ms: 5_000,
            script_loop_iteration_limit: 1_000_000_000,
            device_pixel_ratio: 1.0,
            subresource_budget_ms: 8_000,
            script_network_enabled: true,
            script_network_rounds: 8,
            // Off unless `HIWAVE_NESTED_CONTEXTS=1`: the switch for trying
            // frames in a built app or parity-capture before the flip.
            nested_contexts: std::env::var("HIWAVE_NESTED_CONTEXTS").ok().as_deref() == Some("1"),
            webassembly: std::env::var("HIWAVE_WEBASSEMBLY").ok().as_deref() == Some("1"),
            frame_spares: true,
            replay_proxy: None,
            cookie_jar: None,
            interrupt_scripts_at_budget: false,
            live_turn_budget_ms: 5_000,
            live_script_stop_ms: None,
            follows_script_navigation: false,
            post_load_requests_live: false,
            inspector: InspectorConfig::tab(),
            system_clipboard: false,
        }
    }
}

/// Timer callbacks one load may run (a 16ms `requestAnimationFrame` loop
/// across the default 5s horizon is ~300).
const MAX_TIMER_CALLBACKS: u32 = 10_000;

/// Most timer callbacks one turn of the live loop runs (`Engine::pump_live`).
/// A page that owes more keeps them for the next turn, so input and paint
/// get a turn in between.
const MAX_LIVE_TIMER_CALLBACKS: u32 = 1_000;

/// Wall-clock budget of one live turn's timer phase. A rendering update
/// can happen between tasks (HTML event loop): once this much real time
/// has passed, the turn publishes its frame and leaves timers that are
/// still due for the next turn. Callbacks that finish inside the budget
/// still run in the one turn, which is what a pump of a few timers observes.
const LIVE_FRAME_MS: u64 = 16;

thread_local! {
    /// ANIM-UPDATE-ORDER: the frame time this thread's current turn updated its animations to
    /// before its round (`Engine::presample_animations`).
    static PRESAMPLED_FRAME: std::cell::Cell<Option<f64>> = const { std::cell::Cell::new(None) };
    /// Views whose animations were already painted and counted by `presample_animations` in
    /// the current live turn, so a subsequent empty-change post-rAF flush on the same view
    /// does not double-count `layouts_skipped` / `animation_frames_painted`.
    static PRESAMPLED_PAINTED: std::cell::RefCell<std::collections::HashSet<EngineViewId>> =
        std::cell::RefCell::new(std::collections::HashSet::new());
}

/// The animation clock a turn leaves (ANIM-UPDATE-ORDER): the frame's stamp `clock`, or the time
/// the turn updated its animations to before its round (`presampled`) when the stamp is within a
/// millisecond of it (the stamp carries the clock's reads), so the settle does not draw the same
/// frame again. Never below the presampled time: the animations were already drawn at it, and a
/// stamp read lower (a real clock against the grid) would step the painted time back.
fn turn_animation_clock(clock: f64, presampled: Option<f64>) -> f64 {
    match presampled {
        Some(at) if (clock - at).abs() < 1.0 => at,
        Some(at) => clock.max(at),
        None => clock,
    }
}

#[cfg(all(test, feature = "headless"))]
pub(crate) fn turn_animation_clock_for_tests(clock: f64, presampled: Option<f64>) -> f64 {
    turn_animation_clock(clock, presampled)
}

/// What a load lends the engine to at its safe points (LAT15): the content
/// thread's endpoint, which applies the window's commands that may run
/// there. See [`Engine::safe_point`].
pub(crate) type ServeFn<'s> = dyn FnMut(&mut Engine) -> Served + 's;

/// What one safe point's serve did.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Served {
    /// At least one command was applied.
    pub ran: bool,
    /// A command applied asked to leave the page: a followed link, a
    /// submit, a script navigation. The window loads that page next.
    pub leave: bool,
}

thread_local! {
    /// Set while a load has lent the engine out at a safe point.
    static SERVING: Cell<bool> = const { Cell::new(false) };
}

/// A document whose load ended early (Stop, a cancel after the commit)
/// reads `complete`, as Chrome's does after a stop, rather than the
/// `loading` it has read since the commit. No `readystatechange` fires: no
/// page code runs for a stopped load. Not for a runtime that panicked
/// (nothing more runs on it; its `readyState` stays as it was).
fn settle_ready_state(bindings: Option<&DomBindings>) {
    let Some(bindings) = bindings else { return };
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        bindings.host_script("if (document.readyState !== 'complete') { __rk.setDocState(document, 'readyState', 'complete'); }")
    }));
}

/// Whether this thread is inside a load's safe point.
fn serving() -> bool {
    SERVING.with(|s| s.get())
}

/// Marks this thread as inside a safe point until dropped.
struct ServingScope(#[allow(dead_code)] TlsCellGuard<bool>);

impl ServingScope {
    fn enter() -> Self {
        Self(TlsCellGuard::replace(&SERVING, true))
    }
}

/// Longest one turn of the live loop spends on the script requests that are
/// out (XHR, fetch). The loop is the UI thread: a request is started on the
/// turn that finds it and delivered on the turn after its answer comes, and
/// no turn waits for one. Until 2026-10-05 a turn waited up to two seconds
/// for its requests and then failed them, so one slow request stopped
/// input, timers and paint for two seconds and never arrived.
const LIVE_NETWORK_SLICE: std::time::Duration = std::time::Duration::from_millis(2);

/// How long a turn waits for a fetch that was queued while a response was
/// being delivered, so the request is on the wire before a navigation in
/// the same task can drop it. [`script_net::settle_live`] returns as soon
/// as one answer is ready, so a loopback beacon does not wait this long.
const LIVE_HANDOFF_SLICE: std::time::Duration = std::time::Duration::from_millis(50);

/// How long a request started by the live loop may take before the page gets
/// a network error for it.
const LIVE_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// How long one script fetch may wait: a parser script, an inserted script,
/// a module, or an XHR/`fetch` during the load. The same 30 s as
/// [`LIVE_REQUEST_TIMEOUT`]. It is not the script budget. When it runs out
/// that request fails; it never arms the watchdog and never refuses a host
/// call, and a script whose body did arrive still runs.
///
/// These waits already ran on the window thread before the budget counted
/// JavaScript time only: `load_url` is `block_on` there. They were not
/// moved onto that thread. They are no longer cut off by the script
/// budget, so a slow page can hold the thread for the waits plus the
/// JavaScript. Giving the app's chrome a turn during a wait is a
/// follow-up of its own: it needs the window thread's event-loop lock
/// to be re-entrant, which tao's is not.
const SCRIPT_NETWORK_CAP: std::time::Duration = LIVE_REQUEST_TIMEOUT;

/// Most records the live loop adds to a view's script log. A timer that
/// throws on every tick would otherwise grow it for as long as the page is
/// open.
const MAX_LIVE_SCRIPT_RECORDS: usize = 2_000;

/// How long the console line about a stopped script may take
/// ([`end_live_turn`]).
const STOP_NOTE_BUDGET: std::time::Duration = std::time::Duration::from_millis(50);

/// How a page `<script>` is scheduled, per its `type`, `src`, `async`
/// and `defer` attributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScriptTiming {
    /// Parser-blocking: runs in document order.
    Classic,
    /// `defer` external script: after the document is parsed, in order.
    Defer,
    /// `async` external script: when it arrives (here, after the deferred ones).
    Async,
}

/// The largest page script `run_page_scripts` starts. It was 4 MiB while
/// Boa's parse and compile grew with the square of a scope's variables:
/// YouTube's 10.9 MB `kevlar_base` bundle ran for 12.7 s. Since the scope
/// name index (#1376) that bundle parses in about 1.4 s and compiles in about
/// 0.6 s, so the limit now bounds memory, not time: Boa peaks at about 85
/// bytes per source byte, about 1.4 GB for a 16 MiB script.
const MAX_PAGE_SCRIPT_BYTES: usize = 16 * 1024 * 1024;

/// Why an inline HTML load (`load_html`) does not run a script: it runs
/// inline classic scripts only. Every other `Skipped` there is a script it
/// meant to run and could not.
pub const HTML_LOAD_RUNS_INLINE_CLASSIC_ONLY: &str = "an inline HTML load runs inline classic scripts only";

/// One `<script>` after fetching: its log label, then its source text or
/// the reason it will not run.
/// `(label, node id, fetched source or why not, is a module script, its
/// Inspector facts)`. A module's label is the URL it was finally served
/// from (`inline#n` for an inline one).
type FetchedScript = (String, usize, Result<(ScriptTiming, String), ScriptOutcome>, bool, ScriptFetched);

/// The page's `<script>`s as they arrive (LAT17). Each fetch fills its
/// document-order slot when it lands, so the run can start a script as soon
/// as it and the scripts before it are in, instead of after every fetch.
///
/// The driver owns the fetches. Whoever awaits on the load polls it: the
/// subresource phase ([`ScriptFeed::alongside`]), and the script run while
/// it waits for a slot or awaits anything else. Dropping the feed drops
/// every fetch still out.
struct ScriptFeed {
    /// Per script, in document order: its label before any fetch, its
    /// Inspector kind, and its pass (0 classic or not runnable, 1 `defer`
    /// and module, 2 `async`).
    entries: Vec<(String, &'static str, u8)>,
    parser_sheets: Rc<rustkit_dom::ParserSheets>,
    slots: Rc<std::cell::RefCell<Vec<Option<FetchedScript>>>>,
    driver: Option<futures::future::LocalBoxFuture<'static, ()>>,
    prefetch: module_prefetch::ModulePrefetch,
}

impl ScriptFeed {
    /// Poll the fetches once. `true` once they are all in.
    fn poll_driver(&mut self, cx: &mut std::task::Context<'_>) -> bool {
        if let Some(driver) = self.driver.as_mut() {
            if std::future::Future::poll(driver.as_mut(), cx).is_ready() {
                self.driver = None;
            }
        }
        self.driver.is_none()
    }

    /// Script `index`, if it has arrived. A script whose fetch was lost
    /// (the driver ended without it) is reported as skipped.
    fn take(&mut self, index: usize) -> Option<FetchedScript> {
        // The borrow ends with this statement: none is held across a poll.
        let arrived = self.slots.borrow_mut()[index].take();
        if arrived.is_some() {
            return arrived;
        }
        if self.driver.is_some() {
            return None;
        }
        let (label, kind, _) = &self.entries[index];
        Some((
            label.clone(),
            0,
            Err(ScriptOutcome::Skipped("script fetch lost")),
            false,
            ScriptFetched { kind, fetch: None, arrived: None, without_detail: false },
        ))
    }

    fn arrived(&self, index: usize) -> bool {
        self.slots.borrow()[index].is_some()
    }

    /// Wait until script `index` arrives (`true`) or `tick` ends (`false`),
    /// driving every fetch meanwhile.
    async fn wait_for(&mut self, index: usize, tick: impl std::future::Future<Output = ()>) -> bool {
        let mut tick = std::pin::pin!(tick);
        std::future::poll_fn(|cx| {
            let done = self.poll_driver(cx);
            if done || self.arrived(index) {
                return std::task::Poll::Ready(true);
            }
            if std::future::Future::poll(tick.as_mut(), cx).is_ready() {
                return std::task::Poll::Ready(false);
            }
            std::task::Poll::Pending
        })
        .await
    }

    /// Await `fut`, driving the fetches alongside it, so the network does
    /// not stall while the load awaits something else.
    async fn alongside<F: std::future::Future>(&mut self, fut: F) -> F::Output {
        let mut fut = std::pin::pin!(fut);
        std::future::poll_fn(|cx| {
            self.poll_driver(cx);
            std::future::Future::poll(fut.as_mut(), cx)
        })
        .await
    }
}

/// What the Inspector's `script` record says about how a page script was
/// loaded (`inspector::ScriptEnd`).
#[derive(Debug, Clone, Copy)]
struct ScriptFetched {
    /// `parser`, `defer`, `async` or `module`.
    kind: &'static str,
    /// How long its fetch took; `None` for an inline script.
    fetch: Option<std::time::Duration>,
    /// When its body or failure arrived; `None` for an inline script.
    arrived: Option<std::time::Instant>,
    /// Its errors are reported to the page without detail
    /// (`script_error_detail`): every fetched script until its response
    /// says otherwise; never an inline one.
    without_detail: bool,
}

impl ScriptFetched {
    /// Record the end of the script `record` is about. `began`: when it
    /// started running, if it did.
    fn ended(
        &self,
        inspector: &Inspector,
        record: &ScriptRecord,
        began: Option<std::time::Instant>,
        event: Option<&'static str>,
    ) {
        if !inspector.is_active() {
            return;
        }
        let at = began.unwrap_or_else(std::time::Instant::now);
        inspector.script_ended(inspector::ScriptEnd {
            source: &record.source,
            kind: self.kind,
            outcome: &record.outcome,
            started: began.is_some(),
            bytes: record.bytes,
            queued: None,
            fetch: self.fetch,
            waited: self.arrived.map(|arrived| at.saturating_duration_since(arrived)),
            ran_ms: record.elapsed_ms,
            event,
        });
    }

    /// Record that the script labelled `source` will not run: its load was
    /// cancelled first.
    fn cancelled(&self, inspector: &Inspector, source: &str) {
        inspector.script_cancelled(source, self.kind, None);
    }
}

/// What happened to one piece of page script on the load path.
#[derive(Debug, Clone, PartialEq)]
pub enum ScriptOutcome {
    /// Ran to completion.
    Ran,
    /// Threw, with `String(error)` (`TypeError: x is not a function`).
    Threw(String),
    /// Not run, and why (`too large to run inside the script budget`).
    Skipped(&'static str),
    /// A classic `nomodule` script: not run, as module-capable browsers
    /// skip it by design.
    Nomodule,
    /// The external script could not be fetched.
    FetchFailed(FetchFailure),
    /// Not started: the page's script budget was spent.
    OverBudget,
    /// The engine itself failed here, not the page's script. Set only where
    /// the engine raises the failure: whatever page script throws is
    /// [`Threw`](Self::Threw), whatever its text says.
    EngineFailed(EngineFailure),
}

/// A failure of the engine's own (see [`ScriptOutcome::EngineFailed`]).
#[derive(Debug, Clone, PartialEq)]
pub enum EngineFailure {
    /// The JS engine panicked: its state is unknowable, and nothing more
    /// runs on the page.
    Panic,
    /// An import map the engine refused, and why.
    ImportMap(String),
}

impl std::fmt::Display for EngineFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EngineFailure::Panic => f.write_str("JS engine panic"),
            EngineFailure::ImportMap(why) => write!(f, "import map: {why}"),
        }
    }
}

/// Why an external script's fetch failed.
#[derive(Debug, Clone, PartialEq)]
pub enum FetchFailure {
    /// The server answered with this status, not 2xx (404, 410, 5xx).
    /// Chromium does not run the script either.
    Status(u16),
    /// No usable HTTP response: a network-level failure, a request the
    /// page's fetch policy refused, or a body that could not be read.
    Transport(String),
    /// A `crossorigin` script whose response the CORS check refused (the reason). Chrome 148 does not run
    /// it either, and its element hears `error` (SCRIPT-CROSSORIGIN-MODE).
    Cors(String),
}

impl std::fmt::Display for FetchFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FetchFailure::Status(status) => match http::StatusCode::from_u16(*status)
                .ok()
                .and_then(|s| s.canonical_reason())
            {
                Some(reason) => write!(f, "HTTP {status} {reason}"),
                None => write!(f, "HTTP {status}"),
            },
            FetchFailure::Transport(message) => f.write_str(message),
            FetchFailure::Cors(why) => write!(f, "CORS: {why}"),
        }
    }
}

/// One entry in a view's script log: a `<script>` element, or an exception
/// that escaped a lifecycle-event listener or timer callback.
#[derive(Debug, Clone)]
pub struct ScriptRecord {
    /// The script URL, `inline#<n>` (n = position among the page's
    /// scripts), or `event:<type>` / `timers` for async exceptions.
    pub source: String,
    /// Source length in bytes (0 when nothing was fetched or run).
    pub bytes: usize,
    /// Wall time spent running it.
    pub elapsed_ms: u64,
    pub outcome: ScriptOutcome,
}

/// Did the engine lose one of the load's scripts, where Chromium would have
/// run it: stopped or skipped at the script budget, thrown at top level, or
/// not fetched (no HTTP response), parsed or run? Errors that escaped a
/// lifecycle-event listener, a timer or a network callback (`event:*`,
/// `timers`, `network`), and an import map that failed (its module scripts
/// log their own outcome), are not a lost script. Nor is a script Chromium
/// loses too: a `nomodule` script, skipped by design, and one whose server
/// answered with an error status.
fn load_lost_a_script(log: &[ScriptRecord]) -> bool {
    log.iter().any(|record| {
        let callback = record.source.starts_with("event:")
            || matches!(record.source.as_str(), "timers" | "network" | "importmap");
        let lost_in_chromium_too = matches!(
            record.outcome,
            ScriptOutcome::Nomodule
                | ScriptOutcome::FetchFailed(FetchFailure::Status(_) | FetchFailure::Cors(_))
        );
        !callback && !lost_in_chromium_too && record.outcome != ScriptOutcome::Ran
    })
}

/// Which part of a click is moving the focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PointFocus {
    /// The press: the control under the point, else nothing is focused.
    Press,
    /// The release of a press that already moved the focus: a label's
    /// control, else the focus stays.
    Label,
    /// A click with no press before it: the control under the point or
    /// the one its label names, else nothing is focused.
    Click,
}

/// What the window shows for the element under the pointer (CH2.E4): the
/// used `cursor` keyword (`auto` resolved to `text` or `default`) and the
/// nearest `title`, the tooltip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoverFeedback {
    pub cursor: &'static str,
    pub title: Option<String>,
}

/// What a primary-button click did once the page's listeners had run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClickOutcome {
    /// Tag of the element the click focused; `None` means focus was cleared.
    pub focused: Option<String>,
    /// The link to follow: the click hit an `<a href>` and no `click`
    /// listener called `preventDefault()`.
    pub navigate: Option<String>,
}

/// DIALOGS: what shows a page's alert, confirm or prompt
/// ([`Engine::set_dialog_handler`]). It runs on the page's thread, inside the
/// page's script, which waits for its answer: it must not call back into the
/// engine.
pub type EngineDialogHandler = Rc<dyn Fn(EngineViewId, &DialogRequest) -> DialogAnswer>;

/// Wake the window thread when an inserted script's fetch finishes.
///
/// `wake` only posts an event the loop already turns into a live pump. The
/// script runs on that turn, never inside `wake`. One slot for the process:
/// the app has one content loop. Tests leave it unset and call
/// [`Engine::pump_live`](Engine::pump_live) themselves.
pub fn set_live_wake(wake: Arc<dyn Fn() + Send + Sync>) {
    // A BroadcastChannel post wakes the loop the same way: the receiving
    // pages' timer turns deliver it.
    rustkit_bindings::set_broadcast_wake(wake.clone());
    script_net::set_live_wake(wake);
}

/// What one turn of the live loop did for a view (see [`Engine::pump_live`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LivePump {
    /// Timer callbacks that ran.
    pub timers_ran: u32,
    /// Script network requests and module fetches that were answered.
    pub requests: usize,
    /// Script network requests and script-added images that are out. While
    /// there are any, the loop has to keep turning: nothing else wakes it
    /// when one comes. An inserted script's fetch is not counted here. Its
    /// completion wakes the loop, and the next turn runs the script.
    pub in_flight: usize,
    /// The page was laid out again: a callback wrote to the DOM, or an image
    /// it added arrived.
    pub relaid_out: bool,
    /// The turn stopped between timer callbacks because a frame was due
    /// (~16 ms of wall time). Timers still due run on the next turn, and
    /// [`Self::next_timer_ms`] is 0 so that turn is not delayed.
    pub yielded_for_frame: bool,
    /// Milliseconds until the page's next timer is due. `None`: it has none,
    /// and the loop can sleep until the next input.
    pub next_timer_ms: Option<u64>,
    /// LINKS-SLOW: the same wait in whole microseconds, rounded up, when this turn's own timers
    /// set it (`None` otherwise): a timer set in a real turn is due at a fraction of a
    /// millisecond, and the content loop aims its wake at that instant.
    pub next_timer_exact_us: Option<u64>,
}

/// The bindings of view `id`'s document (the drain's `parent_of`, outside it).
fn parent_of_view(engine: &Engine, id: EngineViewId) -> Option<&DomBindings> {
    engine.views.get(&id).and_then(|v| v.doc.live_bindings())
}

/// How many frames deep a page may nest (JETSTREAM-IFRAME-SYNC phase 2a: a
/// frame's own frames are browsing contexts, so a chain must stop). JetStream
/// needs 2, Speedometer 1. A stated deviation from Chrome, which caps the
/// number of frames instead.
pub(crate) const MAX_FRAME_DEPTH: usize = 16;

/// What a frame's response becomes, by its MIME type (IFR-CT), as Chrome
/// for Testing 148 renders a same-origin frame's response: only HTML types
/// are parsed as markup; text and JSON become a text document, an image an
/// image document, and anything else is downloaded (no document).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FrameDocumentKind {
    Html,
    Text,
    Json,
    Image,
    Download,
}

impl FrameDocumentKind {
    /// From the response's MIME essence (`type/subtype`, lowercased).
    fn of(essence: Option<&str>) -> Self {
        let Some(essence) = essence else {
            // No type: sniffed as HTML, as a page with none is.
            return Self::Html;
        };
        let (top, sub) = essence.split_once('/').unwrap_or((essence, ""));
        match (top, sub) {
            ("text", "html") | ("application", "xhtml+xml") => Self::Html,
            ("application", "json") => Self::Json,
            (_, sub) if sub.ends_with("+json") => Self::Json,
            ("text", _) => Self::Text,
            ("application", "javascript" | "ecmascript" | "x-javascript") => Self::Text,
            // An SVG image is shown as an image here (Chrome renders it as
            // an SVG document; a stated deviation).
            ("image", _) => Self::Image,
            _ => Self::Download,
        }
    }

    /// The markup the frame's document is parsed from.
    fn markup(self, body: String, url: &Url) -> String {
        fn escape(text: &str) -> String {
            text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
        }
        match self {
            Self::Html | Self::Download => body,
            Self::Text => format!(
                "<html><head></head><body><pre style=\"word-wrap: break-word; white-space: pre-wrap;\">{}</pre></body></html>",
                escape(&body)
            ),
            Self::Json => format!(
                "<html><head></head><body><pre>{}</pre><div class=\"json-formatter-container\"></div></body></html>",
                escape(&body)
            ),
            Self::Image => {
                let name = url.path_segments().and_then(|mut s| s.next_back()).unwrap_or("").to_string();
                let src = escape(url.as_str()).replace('"', "&quot;");
                format!(
                    "<html><head><title>{}</title></head><body><img style=\"display: block;-webkit-user-select: none;\" src=\"{src}\"></body></html>",
                    escape(&name)
                )
            }
        }
    }
}

/// Fold a later turn of the frames into what the frames' turns so far
/// said: its next timer is the one that stands (the earlier answer's has
/// run or moved), the rest add up.
fn merge_live(into: &mut LivePump, later: LivePump) {
    into.timers_ran += later.timers_ran;
    into.requests += later.requests;
    into.in_flight = later.in_flight;
    into.relaid_out |= later.relaid_out;
    into.yielded_for_frame |= later.yielded_for_frame;
    into.next_timer_ms = later.next_timer_ms;
}

/// How far [`Engine::load_url_yielding`] got before it returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadYield {
    /// `window` `load` has fired and `PageLoaded` was sent.
    Complete,
    /// `DOMContentLoaded` has fired. `readyState` is `interactive`.
    /// Inserted scripts are still arriving; live turns finish the load.
    Yielded,
}

/// The one line that says a script was stopped by the execution deadline
/// (`EngineConfig::interrupt_scripts_at_budget`): which script, how long it
/// had run, and how long it ran on past the budget before the host call
/// that ended it. The window is frozen for all of `elapsed_ms`.
fn log_script_stopped(source: &str, elapsed_ms: u64, late: Option<std::time::Duration>) {
    // What it was stopped at (#1612): the live stop (30 s in the app), the
    // 50 ms grace (a load that already paid its stop, or a spent budget with
    // no stop), or the script budget (no live stop configured).
    let kind = SCRIPT_JS.with(|js| js.stop_kind.get());
    warn!(
        %source,
        elapsed_ms,
        late_ms = late.map(|late| late.as_millis() as u64).unwrap_or(0),
        "Script stopped at the {kind}"
    );
}

thread_local! {
    /// This thread's stamp for the watchdog (`rustkit_js::Watchdog`): which
    /// turn of script it is running and since when. One per thread because
    /// a thread runs one turn at a time, whichever engine or view it is for.
    static SCRIPT_STAMP: Arc<rustkit_js::ThreadStamp> = rustkit_js::Watchdog::shared().thread_stamp();
}

/// The viewport and DPR an image source is selected for (E54b); a free function so a caller
/// holding a view borrow can use it.
fn image_env_of(config: &EngineConfig, viewport: Option<(f32, f32)>) -> image_source::Env {
    let (w, h) = viewport.unwrap_or((800.0, 600.0));
    image_source::Env { viewport_w: w, viewport_h: h, dpr: config.device_pixel_ratio.max(0.1) }
}

/// Opens a turn of script on `bindings` for the watchdog, which stops it
/// past `budget` wherever it is, host call or not (threads plan M1).
fn begin_script_turn(bindings: &DomBindings, budget: std::time::Duration) {
    SCRIPT_STAMP.with(|stamp| bindings.begin_turn(stamp, budget));
}

/// Closes what [`begin_script_turn`] opened.
fn end_script_turn(bindings: &DomBindings) {
    SCRIPT_STAMP.with(|stamp| bindings.end_turn(stamp));
}

/// How many jobs one microtask drain may run before the executor refuses more (H19c).
///
/// The cap exists so a runaway promise recursion cannot hang the page. It is 100 000 always, and
/// the loop limit only WHILE A WATCHDOG TURN IS OPEN (`armed_microtask_job_cap`): the budget
/// interrupt, which Boa reads at every call microtask jobs included, is what bounds the time of an
/// endless chain (measured: ~8.6k jobs in a 400 ms budget), and it only runs inside an armed turn.
/// An evaluation outside one has no deadline, so it keeps the 100 000 cap (Prometheus R1 on
/// #1031). `Engine::execute_script` is no longer such an evaluation: it arms a live turn (JS1), so
/// a promise chain there is bounded by the live-turn time budget, and with the 1G default loop
/// limit by nothing else. What still runs unarmed is what goes straight to the bindings
/// (turn 0, bookkeeping).
fn microtask_job_cap(config: &EngineConfig) -> u64 {
    config.script_loop_iteration_limit.min(100_000)
}

/// The cap while a turn is armed: the loop limit when the engine arms turns at all
/// (`interrupt_scripts_at_budget`), else no raise (0).
fn armed_microtask_job_cap(config: &EngineConfig) -> u64 {
    if config.interrupt_scripts_at_budget {
        config.script_loop_iteration_limit
    } else {
        0
    }
}

/// Where a live script is stopped: `EngineConfig::live_script_stop_ms`, never
/// below the turn's allowance, or the allowance when it is not set.
fn live_stop_ms(config: &EngineConfig) -> u64 {
    config
        .live_script_stop_ms
        .map_or(config.live_turn_budget_ms, |stop| stop.max(config.live_turn_budget_ms))
}

/// Where one execution of a load's script is stopped (load budget fix B, owner 2026-12-02): the
/// live stop, never below the load budget. The load budget then only decides whether the next
/// execution starts (`script_js_exhausted`), as a live turn's allowance does; a script, callback or
/// microtask drain that has started runs to its end or to the stop. Develop stopped it at what was
/// left of the budget, so an async function resumed with a millisecond left was stopped past its
/// own `try`/`catch` and rejected for good ("async function was interrupted", #2358). `None`
/// without `live_script_stop_ms` (the engine's default): the stop is what is left, as before.
///
/// The worst a load can then take in script is its budget plus one live stop: once an execution
/// of the load is ended by force, the load's later executions get `STOP_GRACE` (`LOAD_STOPPED`).
/// In the app that is 15 s + 30 s, plus 50 ms for each lifecycle step after the stop.
fn load_stop(config: &EngineConfig) -> Option<std::time::Duration> {
    config
        .live_script_stop_ms
        .map(|stop| std::time::Duration::from_millis(stop.max(config.script_budget_ms)))
}

/// Starts the live stop ([`live_stop_ms`]) for the script about to run on
/// `bindings` (an input event's listeners), and returns when it started.
/// `None` when scripts are not interrupted (the board).
///
/// The budget is kept twice: by the deadline, which refuses host calls
/// past it, and by the watchdog thread, which sets the view's interrupt
/// word and so also stops script that never calls the host.
fn arm_live_turn(config: &EngineConfig, bindings: &DomBindings) -> Option<std::time::Instant> {
    if !config.interrupt_scripts_at_budget {
        return None;
    }
    let now = std::time::Instant::now();
    let budget = std::time::Duration::from_millis(live_stop_ms(config));
    bindings.set_execution_deadline(Some(now + budget));
    begin_script_turn(bindings, budget);
    Some(now)
}

/// Ends what [`arm_live_turn`] started: lifts the deadline, so the page's
/// later script runs, and returns the record of the script it stopped, if
/// it stopped one. The page's console gets a line too: the stopped script
/// cannot catch the stop, so without it nothing the page's author can read
/// says why a callback ended part-way.
fn end_live_turn(
    config: &EngineConfig,
    armed: Option<std::time::Instant>,
    bindings: &DomBindings,
    source: &str,
) -> Option<ScriptRecord> {
    let started = armed?;
    // Read before the turn ends: the interrupt word stops only its turn.
    let hit = bindings.take_deadline_hit();
    let late = bindings.take_deadline_overrun();
    bindings.set_execution_deadline(None);
    end_script_turn(bindings);
    if !hit {
        return None;
    }
    let elapsed_ms = started.elapsed().as_millis() as u64;
    Some(record_stopped_script(
        config, bindings, source, elapsed_ms, late,
    ))
}

/// The log line and the page's console note for a script the budget
/// stopped, and the record of it.
fn record_stopped_script(
    config: &EngineConfig,
    bindings: &DomBindings,
    source: &str,
    elapsed_ms: u64,
    late: Option<std::time::Duration>,
) -> ScriptRecord {
    log_script_stopped(source, elapsed_ms, late);
    // `console.warn` may be the page's own function by now, so it gets a
    // limit as well. The note is its own execution: the budget it reports
    // is the one the stopped script ran past.
    let limit_ms = if source.starts_with("event:") || source == "timers" || source == "network" {
        live_stop_ms(config)
    } else {
        config.script_budget_ms
    };
    let note = format!("Script stopped: it ran past {limit_ms} ms ({source})");
    bindings.set_execution_deadline(Some(std::time::Instant::now() + STOP_NOTE_BUDGET));
    begin_script_turn(bindings, STOP_NOTE_BUDGET);
    let _ = bindings.evaluate(&format!("console.warn({})", serde_json::Value::String(note)));
    end_script_turn(bindings);
    bindings.set_execution_deadline(None);
    ScriptRecord {
        source: source.to_string(),
        bytes: 0,
        elapsed_ms,
        outcome: ScriptOutcome::OverBudget,
    }
}



/// Where an element sits among its siblings, for the tree-structural
/// pseudo-classes (Selectors 4 §14): `index`/`count` among all element
/// siblings, `type_index`/`type_count` among siblings sharing its tag, and
/// whether it has any element or text child (`:empty`). Counts DOM elements,
/// not layout boxes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SiblingContext {
    pub index: usize,
    pub count: usize,
    pub type_index: usize,
    pub type_count: usize,
    pub has_children: bool,
}

impl SiblingContext {
    /// An element with no siblings and no children (roots, ad-hoc builds).
    pub const SOLE: SiblingContext = SiblingContext {
        index: 0,
        count: 1,
        type_index: 0,
        type_count: 1,
        has_children: false,
    };

    pub fn with_children(mut self, has_children: bool) -> Self {
        self.has_children = has_children;
        self
    }
}

/// The main browser engine.
pub struct Engine {
    config: EngineConfig,
    /// The most timer callbacks a view's live turn runs: one per task while
    /// a frame tree's page runs the tree's timers, none for its frames
    /// (`pump_live`), else the usual cap.
    live_timer_cap: u32,
    /// The window thread's half: view host, compositor, renderer. The
    /// page side (everything below) hands it frames; see `presenter.rs`.
    presenter: Option<Presenter>,
    /// Commits a page engine publishes. A window engine stores them on its presenter.
    page_commits: HashMap<EngineViewId, FrameCommit>,
    /// MEDIA-AVF step 3: the main-thread `MediaHost` that owns the players
    /// (`docs/design/MEDIA_AVF.md` §3.2). `None` (the default until step 6): media
    /// elements load their metadata and nothing more.
    media_backend: Option<Arc<dyn rustkit_media::host::MediaBackend>>,
    /// DIALOGS: what shows the pages' alerts, confirms and prompts
    /// ([`Engine::set_dialog_handler`]); every page's bindings ask it.
    dialogs: Rc<std::cell::RefCell<Option<EngineDialogHandler>>>,
    /// One navigation sequence, shared with the window handle.
    nav_seq: Arc<AtomicU64>,
    /// `Some` replaces Boa's host re-entry cap for runtimes this engine creates.
    /// `None` leaves the default (1024) alone.
    host_reentry_override: Option<usize>,
    /// The clipboard every view's edit commands use (CH2.E1).
    clipboard: SharedClipboard,
    /// Views whose script may read the clipboard (HiWave's own chrome).
    /// Web content may not: the clipboard is shared by every view.
    clipboard_readers: std::collections::HashSet<EngineViewId>,
    loader: Arc<ResourceLoader>,
    views: HashMap<EngineViewId, ViewState>,
    event_tx: mpsc::UnboundedSender<EngineEvent>,
    event_rx: Option<mpsc::UnboundedReceiver<EngineEvent>>,
    /// The style and layout build's own state (`layout_ctx`): trace,
    /// building view and focus, SVG cache.
    lctx: Rc<layout_ctx::LayoutCtx>,
}

/// One element's author SVG paint declarations, as `style` text: `normal`
/// goes before the element's own `style` attribute (which beats it),
/// `important` after it, less any property the own `style` declares
/// `!important` (which beats an author `!important`). `inherit` names the
/// properties whose winning author value is `inherit` (or `unset`, for an
/// inherited one): the declaration is left out and the same-named
/// presentation attribute dropped, so rustkit-svg's parse-time inheritance
/// gives the parent's value.
///
/// A2.2: `transitions` holds the author `transition*` declarations that
/// match the element, as (property, value) in the cascade's order, for the
/// svg paint lane (`LayoutCtx::svg_paint_transitions`); never written into
/// the markup. `animated` is the lane's running values (`fill:rgb(...);`),
/// written after everything else, since a transition beats every origin.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct SvgPaintStyle {
    normal: String,
    important: String,
    inherit: Vec<String>,
    transitions: Vec<(String, String)>,
    animated: String,
    /// SVG-ATTR-VAR: the element's presentation attributes that hold
    /// `var()`, as (name, value after substitution); `None` when the value
    /// is invalid at computed-value time, which is `unset`: the attribute
    /// is left out, so an inherited property takes the parent's value and
    /// another its initial one. Written in place of the attribute.
    attrs: Vec<(String, Option<String>)>,
}

impl SvgPaintStyle {
    /// Whether this changes the element's markup: a style that only names
    /// transitions serializes as no entry, so its cache key stays.
    fn paints(&self) -> bool {
        !self.normal.is_empty()
            || !self.important.is_empty()
            || !self.inherit.is_empty()
            || !self.animated.is_empty()
            || !self.attrs.is_empty()
    }

    /// SVG-ATTR-VAR: presentation attribute `name` as the element has it
    /// after `var()` substitution: `Some(None)` when it is left out,
    /// `None` when this style does not rewrite it.
    pub(crate) fn attr(&self, name: &str) -> Option<Option<&str>> {
        self.attrs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_deref())
    }
}

/// SVG-ATTR-VAR: whether `value`, presentation attribute `name` after
/// `var()` substitution, reads as that property's value. A substituted
/// value that does not (`fill` from `--x: 12px`) is invalid at
/// computed-value time: `unset`, so the attribute is left out (Chrome 148:
/// the parent's fill), where rustkit-svg would paint an unreadable `fill`
/// black. Checked for the paints and colours; other values pass.
fn svg_attr_value_reads(name: &str, value: &str) -> bool {
    if value.is_empty() {
        return false;
    }
    match name {
        "fill" | "stroke" => svg_computed::parse_paint(value, svg_computed::BLACK).is_some(),
        "stop-color" | "flood-color" | "lighting-color" | "color" => {
            value.eq_ignore_ascii_case("currentcolor") || parse_color(value).is_some()
        }
        _ => true,
    }
}

/// SVG-ATTR-VAR: the presentation attributes (SVG 2 §6.6) whose `var()`
/// the svg paint pass substitutes: the CSS properties rustkit-svg reads
/// from attributes. `transform` (its attribute grammar is SVG's own) and
/// the geometry properties are left out.
const SVG_PRESENTATION_ATTRIBUTES: &[&str] = &[
    "clip-path",
    "clip-rule",
    "color",
    "display",
    "fill",
    "fill-opacity",
    "fill-rule",
    "filter",
    "flood-color",
    "flood-opacity",
    "font-family",
    "font-size",
    "font-style",
    "font-weight",
    "letter-spacing",
    "lighting-color",
    "marker-end",
    "marker-mid",
    "marker-start",
    "mask",
    "opacity",
    "paint-order",
    "stop-color",
    "stop-opacity",
    "stroke",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-opacity",
    "stroke-width",
    "text-anchor",
    "text-decoration",
    "visibility",
    "word-spacing",
];

/// The `transition*` properties the svg paint side cascade collects (A2.2).
const SVG_TRANSITION_PROPERTIES: &[&str] = &[
    "transition",
    "transition-property",
    "transition-duration",
    "transition-timing-function",
    "transition-delay",
];

/// Of `SVG_PAINT_PROPERTIES`, the ones that are not inherited (`unset` is
/// `initial` for them).
const SVG_PAINT_NOT_INHERITED: &[&str] = &["stop-color", "stop-opacity"];

/// Lowercased names of the declarations `style` text marks `!important`.
fn style_important_properties(style: &str) -> std::collections::HashSet<String> {
    style
        .split(';')
        .filter_map(|decl| {
            let (property, value) = decl.split_once(':')?;
            split_important(value).1.then(|| property.trim().to_ascii_lowercase())
        })
        .collect()
}

/// The properties rustkit-svg paints with that an author sheet may set
/// (SVG 2 §13 / §14: presentation attributes that are also CSS properties).
const SVG_PAINT_PROPERTIES: &[&str] = &[
    "fill",
    "fill-opacity",
    "fill-rule",
    "stroke",
    "stroke-width",
    "stroke-opacity",
    "stroke-linecap",
    "stroke-linejoin",
    "stop-color",
    "stop-opacity",
];

/// Split a trailing `!important` (ASCII case-insensitive, whitespace allowed
/// between `!` and `important`) off a declaration value. Stylesheet rules get
/// this from the parser; inline `style=` values arrive raw.
fn split_important(value: &str) -> (&str, bool) {
    let trimmed = value.trim_end();
    let bytes = trimmed.as_bytes();
    const KW: &[u8] = b"important";
    if bytes.len() >= KW.len() && bytes[bytes.len() - KW.len()..].eq_ignore_ascii_case(KW) {
        let before = trimmed[..trimmed.len() - KW.len()].trim_end();
        if let Some(rest) = before.strip_suffix('!') {
            return (rest.trim_end(), true);
        }
    }
    (trimmed, false)
}

/// One author declaration that MATCHED an element, win or lose.
///
/// Losers are kept deliberately. "Parsed but dead" is the bug class this
/// exists to catch, and you cannot see that a declaration was overridden by
/// looking at the value that survived — only by seeing what it beat.
#[derive(Debug, Clone)]
pub struct DeclarationRecord {
    /// Property name exactly as authored, so `background` stays `background`
    /// rather than being reported as the longhands it happens to set.
    pub property: String,
    /// Declared value, after CSS-variable substitution.
    pub value: String,
    /// The selector of the rule that carried it — the citable rule.
    pub selector: String,
    /// `(ids, classes, tags)`, as the cascade itself computed it.
    pub specificity: (usize, usize, usize),
    /// `author` or `author-inline`. The UA sheet cannot appear here; it is a
    /// hardcoded Rust `match`, not parsed rules, so it has no selector to cite.
    pub origin: &'static str,
    /// Whether the declaration carried `!important`.
    ///
    /// Honoured since n64: important declarations apply in a second pass
    /// after every normal one (inline included), so they carry a higher
    /// `order`. An `!important` declaration that lost to a normal one is
    /// therefore a real engine bug, and the flag is how the tool shows it.
    pub important: bool,
    /// Position in application order. The highest `order` for a given
    /// property is the winner, because it wrote the field last.
    pub order: usize,
}

/// The subset of selector syntax `export_style_json` accepts as a QUERY.
///
/// Deliberately not the engine's full selector matcher. Matching a descendant
/// or sibling selector needs the tree context the cascade had, which the
/// trace does not keep; accepting `div p` and quietly matching every `p`
/// would answer the wrong question in a way the caller could not see.
/// Refusing what it cannot do is the point.
#[derive(Debug, Default)]
struct SimpleSelector {
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
}

impl SimpleSelector {
    fn parse(input: &str) -> Option<Self> {
        let input = input.trim();
        if input.is_empty() || input.contains([' ', '>', '+', '~', ',', '[', ':', '*']) {
            return None;
        }
        let mut query = SimpleSelector::default();
        // Leading run before any '.'/'#' is the tag name, if present.
        let first_marker = input.find(['.', '#']).unwrap_or(input.len());
        if first_marker > 0 {
            query.tag = Some(input[..first_marker].to_lowercase());
        }
        let mut rest = &input[first_marker..];
        while !rest.is_empty() {
            let kind = rest.as_bytes()[0];
            let end = rest[1..].find(['.', '#']).map(|i| i + 1).unwrap_or(rest.len());
            let name = &rest[1..end];
            if name.is_empty() {
                return None;
            }
            match kind {
                b'.' => query.classes.push(name.to_string()),
                b'#' => query.id = Some(name.to_string()),
                _ => return None,
            }
            rest = &rest[end..];
        }
        if query.tag.is_none() && query.id.is_none() && query.classes.is_empty() {
            return None;
        }
        Some(query)
    }

    fn matches(&self, record: &StyleRecord) -> bool {
        if let Some(tag) = &self.tag {
            if &record.tag != tag {
                return false;
            }
        }
        if let Some(id) = &self.id {
            if record.id.as_deref() != Some(id.as_str()) {
                return false;
            }
        }
        self.classes.iter().all(|c| record.classes.contains(c))
    }
}

/// The cascade as it ran for one element.
#[derive(Debug, Clone)]
pub struct StyleRecord {
    pub tag: String,
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub declarations: Vec<DeclarationRecord>,
    /// Computed values, read back off the `ComputedStyle` this cascade
    /// produced — so the reported value is the one layout actually used.
    pub computed: Vec<(String, String)>,
}

/// The viewport a `resize` event is dispatched against.
///
/// `pending` is the size queued by [`Engine::set_view_bounds`]. `stored` is
/// the viewport the engine last applied. `frame` is the host view's frame
/// when that frame already moved (a sidebar inset while the engine was
/// borrowed). The event follows the frame, otherwise the stored viewport.
/// A queued size the view has left is not what the page hears.
fn resize_dispatch_bounds(_pending: Bounds, stored: Bounds, frame: Option<(u32, u32)>) -> Bounds {
    match frame {
        Some((width, height)) if width > 0 && height > 0 => Bounds {
            x: stored.x,
            y: stored.y,
            width,
            height,
        },
        _ => stored,
    }
}

impl Drop for Engine {
    /// The last visit's hold summary (LAT1): the entries since the last
    /// line, which no navigation or hundredth entry ended. The summary is
    /// the dropping thread's (`wgate` keeps one per thread, and only the
    /// content thread's entries are summarised): an engine dropped off the
    /// thread that ran its entries leaves that thread's partial line
    /// unlogged, and two engines on one thread share one summary, which
    /// the first drop flushes.
    fn drop(&mut self) {
        wgate::end_visits();
    }
}


/// A navigation the page's script asked for ([`Engine::take_script_navigation_detail`]).
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptNavigation {
    /// Where to, absolute.
    pub url: String,
    /// It replaces the current history entry.
    pub replace: bool,
    /// What asked: `link`, `form`, `assign`, `replace`, `reload`, `refresh` or `open`
    /// (`window.open` aimed at this page).
    pub kind: &'static str,
    /// The page's innermost frames when it asked (at most three, innermost first), as
    /// `name@place:line:column` with the place cut to its origin and path.
    pub frames: Vec<String>,
}

impl ScriptNavigation {
    /// For a log line: `kind=assign frames=f@https://site.test/app.js:3:5 < g@...`.
    pub fn initiator(&self) -> String {
        if self.frames.is_empty() {
            format!("kind={}", self.kind)
        } else {
            format!("kind={} frames={}", self.kind, self.frames.join(" < "))
        }
    }
}

/// A tab the page asked the embedder to open ([`Engine::take_open_requests`],
/// WINDOW-OPEN): `window.open`, or a link or form aimed at another target.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenRequest {
    /// Where the tab goes, absolute (`about:blank` for `window.open('')`).
    pub url: String,
    /// The page asked for the new tab to have it as `window.opener`.
    pub opener: bool,
    /// For the log: `kind=open|link|form frames=...`, as [`ScriptNavigation::initiator`].
    pub initiator: String,
    /// A form POST aimed at the new tab: the tab's load must send this body, as
    /// Chrome 148 does, never a GET without it. The engine has already armed it on the
    /// view that asked (the app's single content view loads the new tab next); an
    /// embedder that loads the tab in another view arms it there first
    /// ([`Engine::arm_open_post`]).
    pub post: Option<OpenPost>,
}

/// The POST a form sends to the tab it opens ([`OpenRequest::post`]).
#[derive(Debug, Clone, PartialEq)]
pub struct OpenPost {
    pub body: Vec<u8>,
    pub content_type: String,
    /// The page that submitted the form: the Referer and the Origin.
    pub from: Url,
    /// That page's referrer policy, which the POST follows (POST-FORM-REFERRER).
    pub policy: ReferrerPolicy,
}

/// The `Origin` of a POST from the page at `from` to `to` under `policy` (Fetch "append a request `Origin`
/// header"): `null` for an opaque origin, for `no-referrer`, for `same-origin` to another origin, and for the
/// downgrade-aware policies on https to non-https; else `from`'s origin. A blob: page has its real origin,
/// though it sends no Referer (Chrome 148, chrome-148-post-referrer.json `blob-post-same`).
fn post_origin(policy: ReferrerPolicy, from: &Url, to: &Url) -> String {
    let origin = from.origin();
    let url::Origin::Tuple(scheme, ..) = &origin else {
        return "null".to_string();
    };
    let downgrade = scheme == "https" && to.scheme() != "https";
    let null = match policy {
        ReferrerPolicy::NoReferrer => true,
        ReferrerPolicy::NoReferrerWhenDowngrade
        | ReferrerPolicy::StrictOrigin
        | ReferrerPolicy::StrictOriginWhenCrossOrigin => downgrade,
        ReferrerPolicy::SameOrigin => origin != to.origin(),
        ReferrerPolicy::Origin | ReferrerPolicy::OriginWhenCrossOrigin | ReferrerPolicy::UnsafeUrl => false,
    };
    if null {
        "null".to_string()
    } else {
        origin.ascii_serialization()
    }
}

/// A link's own referrer policy from its `rel` and `referrerpolicy` (None: the page's holds).
fn link_referrer_policy(rel: Option<&str>, referrerpolicy: Option<&str>) -> Option<ReferrerPolicy> {
    if rel.is_some_and(|rel| rel.split_ascii_whitespace().any(|t| t.eq_ignore_ascii_case("noreferrer"))) {
        return Some(ReferrerPolicy::NoReferrer);
    }
    referrerpolicy.and_then(|p| p.trim().parse().ok())
}

/// Whether a tab opened for `target` by a link or form with `rel` gets an opener: none for
/// `_blank` unless `rel=opener`, one for a named target, and none with `noopener` or
/// `noreferrer` (Chrome 148, `window_open_cases.json`).
fn opener_for(target: &str, rel: &str) -> bool {
    let rel = rel.to_ascii_lowercase();
    let has = |word: &str| rel.split_ascii_whitespace().any(|r| r == word);
    !has("noopener")
        && !has("noreferrer")
        && (!target.trim().eq_ignore_ascii_case("_blank") || has("opener"))
}

/// A target that is not this page: anything but none, `_self`, `_top` and `_parent`
/// (a top-level document is its own top and parent).
fn opens_elsewhere(target: &str) -> bool {
    let t = target.trim().to_ascii_lowercase();
    !(t.is_empty() || t == "_self" || t == "_top" || t == "_parent")
}

impl Engine {
    /// Create a new browser engine.
    pub fn new(config: EngineConfig) -> Result<Self, EngineError> {
        Self::with_interceptor(config, None)
    }

    /// Create a new browser engine with an optional request interceptor.
    pub fn with_interceptor(
        config: EngineConfig,
        interceptor: Option<rustkit_net::RequestInterceptor>,
    ) -> Result<Self, EngineError> {
        let presenter = Presenter::new(config.background_color)?;
        Self::assemble(
            config,
            interceptor,
            Some(presenter),
            Arc::new(AtomicU64::new(0)),
        )
    }

    /// A page engine: DOM, script, layout and the network, and no presenter.
    ///
    /// Built on the content thread. `nav_seq` is the navigation identity the
    /// window allocates from. Commits are published for the window to present.
    pub fn new_page(
        config: EngineConfig,
        interceptor: Option<rustkit_net::RequestInterceptor>,
        nav_seq: Arc<AtomicU64>,
    ) -> Result<Self, EngineError> {
        Self::assemble(config, interceptor, None, nav_seq)
    }

    fn assemble(
        config: EngineConfig,
        interceptor: Option<rustkit_net::RequestInterceptor>,
        presenter: Option<Presenter>,
        nav_seq: Arc<AtomicU64>,
    ) -> Result<Self, EngineError> {
        info!("Initializing RustKit Engine");

        // Initialize ResourceLoader
        let loader_config = LoaderConfig {
            user_agent: config.user_agent.clone(),
            cookies_enabled: config.cookies_enabled,
            replay_proxy: config.replay_proxy.clone(),
            cookie_jar: config.cookie_jar.clone(),
            ..Default::default()
        };
        let loader = Arc::new(
            ResourceLoader::with_interceptor(loader_config, interceptor)
                .map_err(EngineError::NetworkError)?,
        );

        // Event channel
        let (event_tx, event_rx) = mpsc::unbounded_channel();

        console_log::install_console_diag();
        let system_clipboard = config.system_clipboard;
        let nested_contexts = config.nested_contexts;
        Ok(Self {
            live_timer_cap: MAX_LIVE_TIMER_CALLBACKS,
            config,
            presenter,
            page_commits: HashMap::new(),
            media_backend: None,
            dialogs: Rc::default(),
            nav_seq,
            host_reentry_override: None,
            clipboard: if system_clipboard {
                text_input::system_clipboard()
            } else {
                MemoryClipboard::shared()
            },
            clipboard_readers: Default::default(),
            loader,
            views: HashMap::new(),
            event_tx,
            event_rx: Some(event_rx),
            lctx: Rc::new({
                let lctx = layout_ctx::LayoutCtx::default();
                lctx.nested_contexts.set(nested_contexts);
                lctx
            }),
        })
    }

    /// Arm or disarm cascade provenance recording.
    ///
    /// Off by default. When on, the cascade records every author declaration
    /// that matched each element — including the ones that lost — so
    /// `export_style_json` can name the winning rule rather than only the
    /// value that survived.
    ///
    /// This is a side table rather than a field on `ComputedStyle` on
    /// purpose: `ComputedStyle` is cloned per box (and per pseudo-element,
    /// and per text child), so hanging a provenance map off it would put the
    /// cost on every page instead of on the pages someone is debugging. The
    /// recording happens inside the ONE real cascade, not a re-implementation
    /// of it — a second cascade written for the exporter could disagree with
    /// the first, and then the tool would be inventing an answer.
    ///
    /// The trace is cleared and refilled on each layout build.
    pub fn set_style_recording(&mut self, on: bool) {
        *self.lctx.style_trace.borrow_mut() = if on { Some(Vec::new()) } else { None };
    }

    /// Take the event receiver.
    pub fn take_event_receiver(&mut self) -> Option<mpsc::UnboundedReceiver<EngineEvent>> {
        self.event_rx.take()
    }

    /// Build a fresh view state shared by windowed (`create_view`) and
    /// offscreen (`insert_offscreen_view`) view constructors.
    fn new_view_state(
        &self,
        viewhost_id: ViewId,
        headless_bounds: Option<Bounds>,
    ) -> ViewState {
        let (nav_tx, nav_rx) = mpsc::unbounded_channel();
        let navigation = NavigationStateMachine::new(nav_tx);
        ViewState {
            frames: HashMap::new(),
            frames_nav: 0,
            doc: DocState {
                base_url_cache: std::cell::RefCell::new(None),
                lay: Rc::default(),
                url: None,
                title: None,
                http_status: None,
                document: None,
                layout: None,
                held_fixed: None,
                display_list: None,
                bindings: None,
                canvases: None,
                canvas_paints: HashMap::new(),
                hovered_node: None,
                pending_dirty: None,
                pending_identity: Vec::new(),
                retained_styles: None,
                title_stale: false,
                last_dirty: None,
                pointer_restyle: false,
                restyle_only: false,
                animation_list_behind: false,
                laid_with: None,
                doc_selection: None,
                scroll_offset: (0.0, 0.0),
                max_scroll_offset: (0.0, 0.0),
                external_stylesheets: Rc::default(),
                initial_layout_deferred: false,
                script_log: Vec::new(),
                script_retired: false,
                header_referrer_policy: None,
                images_attempted: std::collections::HashSet::new(),
                stopped_images: std::collections::HashSet::new(),
                images_planned_for: 0,
                script_policy: None,
                live_requests: Vec::new(),
                live_modules: Vec::new(),
                live_modules_started: 0,
                live_images: Vec::new(),
                media: media::MediaElements::default(),
                live_media: Vec::new(),
                live_sheets: Vec::new(),
                sheet_links: Vec::new(),
                external_sheet_owners: Rc::default(),
                fetched_sheets: std::collections::HashMap::new(),
                sheet_urls_seen: std::collections::HashSet::new(),
                sheet_link_events: std::collections::HashMap::new(),
                style_preloads: Vec::new(),
                sheets_checked_for: None,
                live_inserted: script_net::InsertedScripts::new(),
                load_tail: None,
                armed_post: std::cell::RefCell::new(None),
                nav_initiator: std::cell::RefCell::new(None),
                open_posts: std::cell::RefCell::new(Vec::new()),
                navs_begun: 0,
                relayout_pending: PendingCauses::default(),
                relayout_stats: RelayoutStats::default(),
            },
            control: rustkit_js::Watchdog::shared().view_control(),
            app_owned: false,
            viewhost_id,
            devtools_highlight: None,
            input_pending: Vec::new(),
            inputs_unpresented: 0,
            visit_host: Arc::from("-"),
            frame_generation: 0,
            presented: None,
            frames_presented: 0,
            frames_unchanged: 0,
            navigation,
            nav_id: 0,
            nav_signal: Arc::new(tokio::sync::Notify::new()),
            decode_epoch: 0,
            nav_event_rx: nav_rx,
            compat_mouse_suppressed: false,
            wheel_gesture: None,
            scrollbar_drag: None,
            scrollbar_hover: None,
            scrollbar_pressed: None,
            focus_by_pointer: false,
            space_armed: None,
            keys_held: Vec::new(),
            pointer_at: None,
            hover_hit_at: None,
            primary_button_down: false,
            press_target: None,
            image_click: std::cell::Cell::new(None),
            drag: drag_drop::DragState::default(),
            press_settled_focus: false,
            press_clicks: 1,
            event_clicks: 1,
            hover_reported: None,
            select_drag: None,
            view_focused: false,
            view_blurred: false,
            headless_bounds,
            pending_resize: None,
            announced_viewport: None,
            inspector: Inspector::new(&self.config.inspector),
            storage_tab: web_storage::Tab::new(),
            app_storage_tab: None,
        }
    }

    /// Create a new view.
    #[cfg(target_os = "windows")]
    pub fn create_view(
        &mut self,
        parent: WindowHandle,
        bounds: Bounds,
    ) -> Result<EngineViewId, EngineError> {
        let id = EngineViewId::new();

        debug!(?id, ?bounds, "Creating view");

        // Create viewhost view (using trait method)
        let viewhost_id = self
            .presenter
            .as_mut()
            .unwrap()
            .create_host_view(parent, bounds)?;

        // Create compositor surface
        self.presenter
            .as_mut()
            .unwrap()
            .attach_surface(viewhost_id, bounds)?;

        let view_state = self.new_view_state(viewhost_id, None);
        self.views.insert(id, view_state);

        // Render initial background
        self.presenter
            .as_mut()
            .unwrap()
            .clear_to_background(viewhost_id)?;

        info!(?id, "View created");
        Ok(id)
    }

    /// Create a new view (macOS stub - will be implemented in Phase 3).
    ///
    /// Gated on macOS specifically, not `not(windows)`: the body calls
    /// `ViewHostTrait::get_raw_window_handle` and
    /// `Compositor::create_surface_for_raw_handle`, both of which are
    /// themselves `cfg(target_os = "macos")`. The wider gate promised a
    /// non-Windows build it could not deliver, so the crate failed to compile
    /// anywhere else — including the headless path, which needs no window at
    /// all. No behaviour changes on macOS or Windows: both gates agree there.
    #[cfg(target_os = "macos")]
    pub fn create_view(
        &mut self,
        parent: WindowHandle,
        bounds: Bounds,
    ) -> Result<EngineViewId, EngineError> {
        // TODO: Implement macOS view creation in Phase 3
        // For now, use trait method which will call the stub implementation
        let viewhost_id = self
            .presenter
            .as_mut()
            .unwrap()
            .create_host_view(parent, bounds)?;

        let id = EngineViewId::new();
        let view_state = self.new_view_state(viewhost_id, None);
        self.views.insert(id, view_state);

        // Create compositor surface
        self.presenter
            .as_mut()
            .unwrap()
            .attach_surface(viewhost_id, bounds)?;

        // Render initial background
        self.presenter
            .as_mut()
            .unwrap()
            .clear_to_background(viewhost_id)?;

        info!(?id, "View created (macOS)");
        Ok(id)
    }

    /// A view with no NSView and no GPU surface. The content thread builds
    /// display lists here; the window thread's presenter draws the commits.
    pub fn create_page_view(&mut self, bounds: Bounds) -> Result<EngineViewId, EngineError> {
        self.insert_offscreen_view(bounds)
    }

    /// Create a headless view for offscreen rendering (testing/CI mode).
    ///
    /// This creates a view without requiring a window, perfect for unit tests
    /// and CI environments. Available to unit tests and with the "headless" feature.
    #[cfg(any(test, feature = "headless"))]
    pub fn create_headless_view(&mut self, bounds: Bounds) -> Result<EngineViewId, EngineError> {
        let id = self.insert_offscreen_view(bounds)?;
        let viewhost_id = self.views[&id].viewhost_id;
        self.presenter
            .as_mut()
            .unwrap()
            .create_headless_texture(viewhost_id, bounds)?;
        self.presenter
            .as_mut()
            .unwrap()
            .clear_to_background(viewhost_id)?;
        info!(?id, "Headless view created");
        Ok(id)
    }

    /// The page state of an offscreen view. No texture and no host view.
    fn insert_offscreen_view(&mut self, bounds: Bounds) -> Result<EngineViewId, EngineError> {
        let id = EngineViewId::new();
        let viewhost_id = ViewId::new();

        debug!(?id, ?bounds, "Creating offscreen view");

        let view_state = self.new_view_state(viewhost_id, Some(bounds));
        self.views.insert(id, view_state);
        Ok(id)
    }

    /// Destroy a view.
    pub fn destroy_view(&mut self, id: EngineViewId) -> Result<(), EngineError> {
        let view = self
            .views
            .remove(&id)
            .ok_or(EngineError::ViewNotFound(id))?;
        self.lctx.image_manager.forget_view(id.0);
        self.page_commits.remove(&id);
        forget_load_stop(id);
        // The svg frames this view's transitions parsed (`svg_transient_keys`) leave the
        // shared cache with it: no later pass of this view would evict them.
        let mut svgs = self.lctx.svg_cache.borrow_mut();
        view.lay.svg_transient_keys.take().iter().for_each(|key| drop(svgs.remove(key)));
        drop(svgs);

        if let Some(presenter) = self.presenter.as_mut() {
            presenter.destroy_view(id, view.viewhost_id);
        }

        info!(?id, "View destroyed");
        Ok(())
    }

    /// Resize a view: its surface, its layout and the page's `resize` event,
    /// all now. The app's live loop uses [`Engine::set_view_bounds`] and
    /// lays out once per turn instead.
    pub fn resize_view(&mut self, id: EngineViewId, bounds: Bounds) -> Result<(), EngineError> {
        self.close_select_popup_on_resize(id, bounds);
        self.apply_view_bounds(id, bounds)?;
        if let Some(view) = self.views.get_mut(&id) {
            view.pending_resize = None;
        }
        self.layout_after_resize(id, bounds).map(|_| ())
    }

    /// Give a view its new bounds now (the NSView frame and the GPU surface
    /// follow the window at once) and its layout at the next
    /// [`Engine::flush_pending_resize`], which the live turn runs.
    ///
    /// A live window resize is dozens of `Resized` events a second, and
    /// until 2026-10-06 each one laid the page out in full and fired
    /// `resize` at `window` before the next was read, so the content lagged
    /// the drag by as many layouts as events had queued (hand-test item
    /// H9). The events of one loop turn now cost one layout, at the last
    /// size, and the page hears one `resize`, as in a browser (at most one
    /// per frame).
    /// Platform view pointer for `id` (an `NSView` on macOS). 0 when the
    /// view has none. Reading it does not borrow the page.
    pub fn host_view_raw(&self, id: EngineViewId) -> isize {
        let Some(presenter) = self.presenter.as_ref() else {
            return 0;
        };
        self.views
            .get(&id)
            .map(|view| presenter.raw_view(view.viewhost_id))
            .unwrap_or(0)
    }

    pub fn set_view_bounds(&mut self, id: EngineViewId, bounds: Bounds) -> Result<(), EngineError> {
        self.close_select_popup_on_resize(id, bounds);
        self.apply_view_bounds(id, bounds)?;
        if let Some(view) = self.views.get_mut(&id) {
            view.pending_resize = Some(bounds);
        }
        Ok(())
    }

    /// Lay out a view whose bounds changed since its last layout, and tell
    /// the page. Returns whether the page was told.
    ///
    /// The event is the viewport the view has now, not a size queued earlier
    /// and since left. A repeat of the size the page already reads is not
    /// a `resize`.
    pub fn flush_pending_resize(&mut self, id: EngineViewId) -> Result<bool, EngineError> {
        let _hold = wgate::hold("resize");
        let view = self.views.get_mut(&id).ok_or(EngineError::ViewNotFound(id))?;
        let Some(pending) = view.pending_resize.take() else {
            return Ok(false);
        };
        self.layout_after_resize(id, pending)
    }

    /// The surface half of a resize: the viewhost's bounds and the GPU
    /// surface (or the headless texture) take the new size.
    fn apply_view_bounds(&mut self, id: EngineViewId, bounds: Bounds) -> Result<(), EngineError> {
        let view = self.views.get(&id).ok_or(EngineError::ViewNotFound(id))?;
        let viewhost_id = view.viewhost_id;
        let is_headless = view.headless_bounds.is_some();

        debug!(?id, ?bounds, is_headless, "Resizing view");

        if let Some(presenter) = self.presenter.as_mut() {
            presenter.apply_bounds(viewhost_id, is_headless, bounds)?;
        }

        if is_headless {
            // Update headless_bounds in view state
            let view = self
                .views
                .get_mut(&id)
                .ok_or(EngineError::ViewNotFound(id))?;
            view.headless_bounds = Some(bounds);
        }
        Ok(())
    }

    /// The layout half of a resize: lay the document out at the new size,
    /// let the page's scripts see it and hear `resize` at `window`, as a
    /// browser window resize does. Listener exceptions go to the script log
    /// like the lifecycle events' do.
    ///
    /// Returns whether the page heard `resize`. `false` when `requested`
    /// is a size the view has already left, or the size the page already
    /// reads: neither is dispatched.
    fn layout_after_resize(
        &mut self,
        id: EngineViewId,
        requested: Bounds,
    ) -> Result<bool, EngineError> {
        let stored = self.stored_viewport_bounds(id).unwrap_or(requested);
        let bounds = resize_dispatch_bounds(requested, stored, self.live_frame_size(id));
        if bounds.width != stored.width || bounds.height != stored.height {
            // The host frame already moved (a sidebar inset while this
            // engine was borrowed). The surface follows that frame; the
            // queued size does not.
            self.apply_view_bounds(id, bounds)?;
        }
        if self.views.get(&id).and_then(|view| view.announced_viewport)
            == Some((bounds.width, bounds.height))
        {
            return Ok(false);
        }
        // Re-layout if we have content
        if self
            .views
            .get(&id)
            .ok_or(EngineError::ViewNotFound(id))?
            .document
            .is_some()
        {
            self.relayout_for(id, RelayoutCause::Resize)?;
        }

        if let Some(view) = self.views.get_mut(&id) {
            // As `fire_mouse`: a document being left hears no `resize`;
            // `innerWidth`/`innerHeight` are kept current all the same.
            let leaving = view.control.stops_all();
            if let Some(bindings) = view.doc.bindings.as_ref().filter(|_| !view.doc.script_retired) {
                let sized = bindings.set_dimensions(bounds.width as f64, bounds.height as f64);
                if leaving {
                    debug!(?id, "Resize event not dispatched: the document is being left");
                } else {
                    let _turn = rustkit_js::DiagTurn::enter("live");
                    let armed = arm_live_turn(&self.config, bindings);
                    let fired = sized.and_then(|()| {
                        bindings.fire_lifecycle_event(
                            rustkit_bindings::LifecycleTarget::Window,
                            "resize",
                        )
                    });
                    // Then the media query lists whose answer flipped hear
                    // `change` (after `resize`, as in the rendering update).
                    let fired = fired.and_then(|()| bindings.fire_media_query_changes().map(|_| ()));
                    let stopped = end_live_turn(&self.config, armed, bindings, "event:resize");
                    // A stopped listener's error is the stop itself, which has
                    // its own record.
                    let fired = if stopped.is_some() { Ok(()) } else { fired };
                    view.doc.script_log.extend(stopped);
                    if let Err(e) = fired {
                        let record = ScriptRecord {
                            source: "event:resize".into(),
                            bytes: 0,
                            elapsed_ms: 0,
                            outcome: ScriptOutcome::Threw(e.to_string()),
                        };
                        inspector_glue::log_script(&mut view.doc.script_log, &view.inspector, record);
                    }
                    inspector_glue::drain_reports(bindings, &view.inspector, &mut view.doc.script_log, "event:resize", 0);
                }
            }
        }

        // Emit event
        let _ = self.event_tx.send(EngineEvent::ViewResized {
            view_id: id,
            width: bounds.width,
            height: bounds.height,
        });
        if let Some(view) = self.views.get_mut(&id) {
            view.announced_viewport = Some((bounds.width, bounds.height));
        }

        Ok(true)
    }

    /// The viewport `set_view_bounds` last stored. A headless view keeps
    /// its own; a windowed view reads the host.
    fn stored_viewport_bounds(&self, id: EngineViewId) -> Option<Bounds> {
        let view = self.views.get(&id)?;
        if let Some(bounds) = view.headless_bounds {
            return Some(bounds);
        }
        self.presenter
            .as_ref()
            .and_then(|presenter| presenter.host_bounds(view.viewhost_id).ok())
    }

    /// The host view's frame as the window has it now. `None` for a
    /// headless view and on platforms without that frame.
    fn live_frame_size(&self, id: EngineViewId) -> Option<(u32, u32)> {
        #[cfg(target_os = "macos")]
        {
            return rustkit_viewhost::raw_view_content_size(self.host_view_raw(id));
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = id;
            None
        }
    }


}

impl Engine {

    /// The HTTP status the view's document came with: 200 for an ordinary
    /// page, 403 or 404 for a server's error page shown as the page. None
    /// for a document that came from no response.
    pub fn http_status(&self, id: EngineViewId) -> Option<u16> {
        self.views.get(&id).and_then(|v| v.http_status)
    }

    /// Live value + caret for a control in a SPECIFIC view.
    pub fn edit_value_in(&self, id: EngineViewId, node_raw: usize) -> Option<(String, usize)> {
        self.views
            .get(&id)?
            .lay.edit_states.borrow()
            .get(&node_raw)
            .map(|s| (s.value(), s.caret_position()))
    }

    /// Make a view's NATIVE view the window's first responder so the OS
    /// routes keyboard events to it. Engine-side focus (focused_node) decides
    /// which element gets the keys; this decides whether the keys arrive at
    /// all. Two systems, both required.
    pub fn grab_keyboard(&self, id: EngineViewId) {
        let Some(presenter) = self.presenter.as_ref() else {
            return;
        };
        if let Some(view) = self.views.get(&id) {
            presenter.grab_keyboard(view.viewhost_id);
        }
    }

    /// The DOM node currently holding focus in a view, if any.
    pub fn focused_node(&self, id: EngineViewId) -> Option<rustkit_dom::NodeId> {
        self.views.get(&id).and_then(|v| v.lay.focused_node.get())
    }

    /// Whether the focused element is a text field: a text-like `<input>`
    /// (number included), a `<textarea>`, or editable content
    /// (`contenteditable`). The window sends the editing chords (Cmd+A/C/V/
    /// X/Z, Cmd+arrows) to the page only then; with a link, button or
    /// `<select>` focused they stay menu shortcuts (CH2.E1 R1).
    pub fn focused_is_text_control(&self, id: EngineViewId) -> bool {
        let Some(view) = self.views.get(&id) else {
            return false;
        };
        let Some(doc) = view.document.as_ref() else {
            return false;
        };
        let Some(node) = view.lay.focused_node.get().and_then(|n| doc.get_node(n)) else {
            return false;
        };
        is_text_field(&node)
    }


    /// Set view visibility.
    pub fn set_view_visible(&self, id: EngineViewId, visible: bool) -> Result<(), EngineError> {
        let view = self.views.get(&id).ok_or(EngineError::ViewNotFound(id))?;

        debug!(?id, visible, "Setting view visibility");

        self.presenter
            .as_ref()
            .unwrap()
            .set_visible(view.viewhost_id, visible)?;

        Ok(())
    }

    /// Whether a page's script navigation is followed (and, on the content
    /// thread, ends the load that asked for it; LAT17).
    pub(crate) fn follows_script_navigation(&self) -> bool {
        self.config.follows_script_navigation
    }

    /// Load a URL in a view.
    /// What the current document's scripts did on load: one record per
    /// `<script>` in execution order, then any exception that escaped a
    /// lifecycle listener or timer callback.
    pub fn script_log(&self, id: EngineViewId) -> Option<&[ScriptRecord]> {
        self.views.get(&id).map(|v| v.script_log.as_slice())
    }

    /// The view's Inspector: its event buffer and sinks. The handle can be
    /// kept and read from any thread, including while the page's script is
    /// running ([`Inspector::snapshot_since`]); reading runs no script.
    pub fn inspector(&self, id: EngineViewId) -> Option<Arc<Inspector>> {
        self.views.get(&id).map(|v| v.inspector.clone())
    }

    /// Send the view's Inspector events to `sink` from now on (this turns
    /// recording on for the view). Console capture and rejection tracking
    /// are set up when a document is committed, so attach before loading.
    pub fn add_inspector_sink(
        &mut self,
        id: EngineViewId,
        sink: Box<dyn InspectorSink>,
    ) -> Result<(), EngineError> {
        let view = self.views.get(&id).ok_or(EngineError::ViewNotFound(id))?;
        view.inspector.add_sink(sink);
        Ok(())
    }

}





impl Engine {
    /// Get the current URL of a view.
    pub fn get_url(&self, id: EngineViewId) -> Option<Url> {
        self.views.get(&id).and_then(|v| v.url.clone())
    }

    /// Get the title of a view.
    pub fn get_title(&self, id: EngineViewId) -> Option<String> {
        self.views.get(&id).and_then(|v| v.title.clone())
    }

    /// Check if a view can go back.
    pub fn can_go_back(&self, id: EngineViewId) -> bool {
        self.views
            .get(&id)
            .map(|v| v.navigation.can_go_back())
            .unwrap_or(false)
    }

    /// Check if a view can go forward.
    pub fn can_go_forward(&self, id: EngineViewId) -> bool {
        self.views
            .get(&id)
            .map(|v| v.navigation.can_go_forward())
            .unwrap_or(false)
    }

    /// Get the number of views.
    pub fn view_count(&self) -> usize {
        self.views.len()
    }

    /// Forget every cookie this engine's requests and `document.cookie`
    /// use (clearing browsing data, CLEAR-DATA-COOKIES). Whether it has a jar.
    pub fn clear_cookies(&self) -> bool {
        let Some(jar) = self.loader.cookie_jar() else {
            return false;
        };
        jar.clear();
        true
    }

    /// Get the download manager.
    pub fn download_manager(&self) -> Arc<rustkit_net::DownloadManager> {
        self.loader.download_manager()
    }

    /// Get GPU info.
    pub fn gpu_info(&self) -> String {
        match self.presenter.as_ref() {
            Some(presenter) => presenter.gpu_info(),
            None => "page".to_string(),
        }
    }


    /// Load an image from a URL.
    pub async fn load_image(&self, view_id: EngineViewId, url: Url) -> Result<(), EngineError> {
        let image_manager = self.lctx.image_manager.clone();
        let event_tx = self.event_tx.clone();
        let referrer = self.subresource_referrer(view_id);

        let inspector = self.views.get(&view_id).map(|v| v.inspector.clone());
        let deadline = self.subresource_deadline();
        let load = fetch_raster_image(
            &self.loader,
            &image_manager,
            &referrer,
            url.clone(),
            self.decode_nav(view_id),
            inspector.as_ref().map(|i| (i, "script", deadline)),
        );
        let loaded = tokio::time::timeout_at(deadline, load)
            .await
            .unwrap_or_else(|_| {
                Err(rustkit_image::ImageError::FetchError(
                    "over the subresource budget".into(),
                ))
            });
        match loaded {
            Ok(image) => {
                let _ = event_tx.send(EngineEvent::ImageLoaded {
                    view_id,
                    url,
                    width: image.natural_width,
                    height: image.natural_height,
                });
                Ok(())
            }
            Err(e) => {
                let error = e.to_string();
                let _ = event_tx.send(EngineEvent::ImageError {
                    view_id,
                    url: url.clone(),
                    error: error.clone(),
                });
                Err(EngineError::RenderError(format!(
                    "Image load failed: {}",
                    error
                )))
            }
        }
    }

    /// Preload an image (non-blocking).
    pub fn preload_image(&self, url: Url) {
        self.lctx.image_manager.preload(url);
    }

    /// Check if an image is cached.
    pub fn is_image_cached(&self, url: &Url) -> bool {
        self.lctx.image_manager.is_cached(url)
    }

    /// Get a cached image's dimensions.
    pub fn get_image_dimensions(&self, url: &Url) -> Option<(u32, u32)> {
        self.lctx.image_manager
            .get_cached(url)
            .map(|img| (img.natural_width, img.natural_height))
    }

    /// Get the image manager for direct access.
    pub fn image_manager(&self) -> Arc<ImageManager> {
        self.lctx.image_manager.clone()
    }

    /// The navigation counter this engine allocates from.
    pub fn nav_sequence(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.nav_seq)
    }

    /// Replace the host re-entry cap for JavaScript runtimes created after
    /// this call. The frame limit and the operand-stack limit stay as they
    /// are. Production leaves this unset.
    pub fn set_host_reentry_limit(&mut self, limit: usize) {
        self.host_reentry_override = Some(limit);
    }

    /// Install `__rk_reenter` on the view's runtime. Tests only call this.
    pub fn install_reentry_probe(&mut self, id: EngineViewId) -> Result<(), EngineError> {
        let view = self.views.get(&id).ok_or(EngineError::ViewNotFound(id))?;
        let bindings = view
            .bindings
            .as_ref()
            .ok_or_else(|| EngineError::JsError("JavaScript not initialized".into()))?;
        bindings.install_reentry_probe();
        Ok(())
    }

    fn apply_host_reentry_limit(&self, runtime: &mut rustkit_js::JsRuntime) {
        if let Some(limit) = self.host_reentry_override {
            runtime.set_host_reentry_limit(limit);
        }
    }

    /// Clear the image cache.
    pub fn clear_image_cache(&self) {
        self.lctx.image_manager.clear_cache();
    }
}


/// Builder for Engine.
pub struct EngineBuilder {
    config: EngineConfig,
    interceptor: Option<rustkit_net::RequestInterceptor>,
    /// MEDIA-AVF step 3 (`avfoundation_media`).
    #[cfg(target_os = "macos")]
    avf_media: bool,
}

impl EngineBuilder {
    /// Create a new builder.
    pub fn new() -> Self {
        Self {
            config: EngineConfig::default(),
            interceptor: None,
            #[cfg(target_os = "macos")]
            avf_media: false,
        }
    }

    /// Set a request interceptor for filtering network requests.
    pub fn request_interceptor(mut self, interceptor: rustkit_net::RequestInterceptor) -> Self {
        self.interceptor = Some(interceptor);
        self
    }

    /// Set the user agent.
    pub fn user_agent(mut self, user_agent: impl Into<String>) -> Self {
        self.config.user_agent = user_agent.into();
        self
    }

    /// Enable or disable JavaScript.
    pub fn javascript_enabled(mut self, enabled: bool) -> Self {
        self.config.javascript_enabled = enabled;
        self
    }

    /// Enable or disable cookies.
    pub fn cookies_enabled(mut self, enabled: bool) -> Self {
        self.config.cookies_enabled = enabled;
        self
    }

    /// Set the default background color.
    pub fn background_color(mut self, color: [f64; 4]) -> Self {
        self.config.background_color = color;
        self
    }

    /// Set the entire configuration at once.
    pub fn with_config(mut self, config: EngineConfig) -> Self {
        self.config = config;
        self
    }

    /// Disable animations for deterministic parity testing.
    pub fn disable_animations(mut self, disable: bool) -> Self {
        self.config.disable_animations = disable;
        self
    }

    /// Set the wall-clock budget for a page's scripts on the load path
    /// (`EngineConfig::script_budget_ms`).
    pub fn script_budget_ms(mut self, ms: u64) -> Self {
        self.config.script_budget_ms = ms;
        self
    }

    /// How far the page's virtual timer clock runs after `load` (`EngineConfig::timer_horizon_ms`;
    /// `LIVE_TIMER_HORIZON_MS` for a page that runs live).
    pub fn timer_horizon_ms(mut self, ms: u64) -> Self {
        self.config.timer_horizon_ms = ms;
        self
    }

    /// Iterations one loop may run (`EngineConfig::script_loop_iteration_limit`).
    pub fn script_loop_iteration_limit(mut self, limit: u64) -> Self {
        self.config.script_loop_iteration_limit = limit;
        self
    }

    /// Stop a script still running when the budget is spent
    /// (`EngineConfig::interrupt_scripts_at_budget`).
    pub fn interrupt_scripts_at_budget(mut self, interrupt: bool) -> Self {
        self.config.interrupt_scripts_at_budget = interrupt;
        self
    }

    /// Budget for the script of one live turn or one input event
    /// (`EngineConfig::live_turn_budget_ms`).
    pub fn live_turn_budget_ms(mut self, ms: u64) -> Self {
        self.config.live_turn_budget_ms = ms;
        self
    }

    /// Where a live script is stopped, apart from the turn's allowance
    /// (`EngineConfig::live_script_stop_ms`).
    pub fn live_script_stop_ms(mut self, ms: u64) -> Self {
        self.config.live_script_stop_ms = Some(ms);
        self
    }

    /// Copy, cut and paste use the system clipboard
    /// (`EngineConfig::system_clipboard`).
    pub fn system_clipboard(mut self, on: bool) -> Self {
        self.config.system_clipboard = on;
        self
    }

    /// The embedder follows a page's own navigations
    /// (`EngineConfig::follows_script_navigation`).
    pub fn follows_script_navigation(mut self, follows: bool) -> Self {
        self.config.follows_script_navigation = follows;
        self
    }

    /// Requests made after the `load` event go to the live loop
    /// (`EngineConfig::post_load_requests_live`).
    /// Load same-origin `<iframe>` documents (`EngineConfig::nested_contexts`).
    pub fn nested_contexts(mut self, on: bool) -> Self {
        self.config.nested_contexts = on;
        self
    }

    pub fn post_load_requests_live(mut self, live: bool) -> Self {
        self.config.post_load_requests_live = live;
        self
    }

    /// The configuration the engine will be built with.
    pub fn config(&self) -> &EngineConfig {
        &self.config
    }

    /// Set an optional replay proxy URL for deterministic testing (test-only).
    pub fn replay_proxy(mut self, proxy: Option<Url>) -> Self {
        self.config.replay_proxy = proxy;
        self
    }

    /// Share `jar` with other engines instead of a jar of this engine's own
    /// (MULTI-VIEW-TABS: one jar for every tab).
    pub fn cookie_jar(mut self, jar: Arc<rustkit_net::CookieJar>) -> Self {
        self.config.cookie_jar = Some(jar);
        self
    }

    /// MEDIA-AVF step 3: media elements play through AVFoundation, on the main-thread
    /// `MediaHost` (`rustkit_media::avf_host`). The main thread's queue has to drain
    /// (AppKit's does in the app).
    #[cfg(target_os = "macos")]
    pub fn avfoundation_media(mut self, on: bool) -> Self {
        self.avf_media = on;
        self
    }

    /// Build the engine.
    pub fn build(self) -> Result<Engine, EngineError> {
        let media = self.media_backend();
        let mut engine = Engine::with_interceptor(self.config, self.interceptor)?;
        engine.media_backend = media;
        Ok(engine)
    }

    /// Build a page engine on the caller. The content thread calls this on
    /// itself; the window does not.
    pub fn build_page(self, nav_seq: Arc<AtomicU64>) -> Result<Engine, EngineError> {
        let media = self.media_backend();
        let mut engine = Engine::new_page(self.config, self.interceptor, nav_seq)?;
        engine.media_backend = media;
        Ok(engine)
    }

    fn media_backend(&self) -> Option<Arc<dyn rustkit_media::host::MediaBackend>> {
        #[cfg(target_os = "macos")]
        if self.avf_media {
            return Some(Arc::new(rustkit_media::avf_host::AvfHost::new()));
        }
        None
    }
}

impl Default for EngineBuilder {
    fn default() -> Self {
        Self::new()
    }
}


#[cfg(test)]
#[path = "tests/lib_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/grad_suffix_tests.rs"]
mod grad_suffix_tests;

#[cfg(test)]
#[path = "tests/element_identity_tests.rs"]
mod element_identity_tests;

#[cfg(test)]
#[path = "tests/scroll_wiring_tests.rs"]
mod scroll_wiring_tests;

#[cfg(test)]
#[path = "tests/button_children_tests.rs"]
mod button_children_tests;

// Needs a headless view: `cargo test -p rustkit-engine --features headless`.
#[cfg(all(test, feature = "headless"))]
#[path = "tests/background_image_fetch_tests.rs"]
mod background_image_fetch_tests;

#[cfg(test)]
#[path = "tests/svg_image_tests.rs"]
mod svg_image_tests;

#[cfg(test)]
#[path = "tests/link_click_tests.rs"]
mod link_click_tests;

#[cfg(test)]
#[path = "tests/web_font_tests.rs"]
mod web_font_tests;

#[cfg(test)]
#[path = "tests/node_identity_tests.rs"]
mod node_identity_tests;

#[cfg(test)]
#[path = "tests/form_typing_tests.rs"]
mod form_typing_tests;

#[cfg(test)]
#[path = "tests/form_submit_tests.rs"]
mod form_submit_tests;

#[cfg(test)]
#[path = "tests/edit_state_lifecycle_tests.rs"]
mod edit_state_lifecycle_tests;

#[cfg(test)]
#[path = "tests/relative_url_tests.rs"]
mod relative_url_tests;


#[cfg(test)]
#[path = "tests/visual_rect_tests.rs"]
mod visual_rect_tests;

#[cfg(test)]
thread_local! {
    /// How many elements a script query asked the matcher about (see
    /// `SelectorMatcher::node_matches`).
    static QUERY_NODE_VISITS: Cell<u64> = const { Cell::new(0) };
    /// How many times the full selector matcher ran on this thread.
    static FULL_SELECTOR_MATCHES: Cell<u64> = const { Cell::new(0) };
    /// How many times a script query built an element's ancestor and
    /// sibling context (see `SelectorMatcher::node_matches`).
    static QUERY_CONTEXT_BUILDS: Cell<u64> = const { Cell::new(0) };
    /// How many of its parent's children a script query read to place an
    /// element among its siblings (see `SelectorMatcher::node_matches`).
    static QUERY_SIBLING_VISITS: Cell<u64> = const { Cell::new(0) };
    /// How many times a script query copied an element's tag name to lowercase it
    /// (`SelectorMatcher::node_matches`; ALLOC-SOURCES).
    static QUERY_TAG_COPIES: Cell<u64> = const { Cell::new(0) };
    /// How many ancestor and sibling keys a script query built: each copies an
    /// element's tag name, classes and id (`SelectorMatcher::node_matches`;
    /// NODE-MATCHES-NO-COPY).
    static QUERY_KEY_BUILDS: Cell<u64> = const { Cell::new(0) };
    /// How many rule-index candidates were tried against an element on this
    /// thread (the cascade's and the `::before`/`::after` lists').
    static CANDIDATE_VISITS: Cell<u64> = const { Cell::new(0) };
    /// How many times a selector string was tokenized on this thread.
    static SELECTOR_TOKENIZATIONS: Cell<u64> = const { Cell::new(0) };
    /// How many selectors the ancestor filter rejected on this thread.
    static ANCESTOR_FILTER_REJECTS: Cell<u64> = const { Cell::new(0) };
}

/// Pure `SelectorMatcher` pins that do not need a GPU / compositor. Kept
/// off the macOS-only `rule_prefilter_tests` gate so Linux CI exercises them.
#[cfg(test)]
#[path = "tests/selector_is_escape_tests.rs"]
mod selector_is_escape_tests;

/// Portable pins for `pseudo_list_base` (#684). Headless
/// `box_sizing_inherit_tests` cover the full cascade; these prove the
/// selector-list half without a GPU.
#[cfg(test)]
#[path = "tests/pseudo_list_base_tests.rs"]
mod pseudo_list_base_tests;

// The cascade tests use a real Engine, also available in headless builds.
#[cfg(all(test, any(target_os = "macos", feature = "headless")))]
#[path = "tests/rule_prefilter_tests.rs"]
mod rule_prefilter_tests;

// ── ported from hiwave-windows (transform/animation/position/overflow/
//    text-decoration/flex wiring tests, #48-#50, #62, #64, #66) ──
//
// The Windows tree called a receiver-less `Engine::apply_declaration`; here
// the production path is `Engine::apply_style_property(&self, ..)`, so each
// test builds its own Engine. `Engine::new` takes the GPU test guard
// (`test_gpu`), which already keeps wgpu adapter init from running
// concurrently (hiwave-windows #51). A module mutex around it is a second
// lock taken in the other order: a test that builds two engines holds the
// guard and waits for the mutex, while its neighbour holds the mutex and
// waits for the guard.
#[cfg(test)]
#[path = "tests/cascade_wire_tests.rs"]
mod cascade_wire_tests;

// Needs Engine::create_headless_view, which only exists with the
// `headless` feature (cargo test --workspace enables it via parity-capture;
// a bare `-p rustkit-engine` does not).
#[cfg(all(test, feature = "headless"))]
#[path = "tests/history_traversal_tests.rs"]
mod history_traversal_tests;

// Needs Engine::create_headless_view, which only exists with the
// `headless` feature (cargo test --workspace enables it via parity-capture;
// a bare `-p rustkit-engine` does not).
#[cfg(all(test, feature = "headless"))]
#[path = "tests/stop_navigation_tests.rs"]
mod stop_navigation_tests;

// Needs a headless view: `cargo test -p rustkit-engine --features headless`.
#[cfg(all(test, target_os = "macos", feature = "headless"))]
#[path = "tests/remote_font_tests.rs"]
mod remote_font_tests;

#[cfg(all(test, feature = "headless"))]
#[path = "tests/page_script_tests.rs"]
mod page_script_tests;



#[cfg(test)]
#[path = "tests/style_share_tests.rs"]
mod style_share_tests;

#[cfg(test)]
#[path = "tests/incremental_restyle_tests.rs"]
mod incremental_restyle_tests;

// ── ported from hiwave-windows: paint-order / border-radius / display-list
//    reftest control / descendant selectors / UA heading scale / external
//    CSS lifetime (#54, #59, #60, #62, #68, #74, #75) ──
//
// Each test drives the real engine paths (build_layout_from_document +
// DisplayList::build, selector_matches, compute_style_for_element,
// load_html) on one Engine; `Engine::new` takes the GPU test guard
// (hiwave-windows #51).
#[cfg(all(test, windows, feature = "headless"))]
#[path = "tests/windows_clipboard_tests.rs"]
mod windows_clipboard_tests;
#[cfg(test)]
#[path = "tests/windows_engine_pins.rs"]
mod windows_engine_pins;

// ── ported from hiwave-windows `a_leg_engine_path_guards` (#73): the A-leg
//    cascade contracts guarded at the ENGINE path — custom properties, canvas
//    background propagation, background-clip:text, inherited text-align,
//    whitespace between block siblings, and line-height:normal. ──
#[cfg(test)]
#[path = "tests/windows_a_leg_pins.rs"]
mod windows_a_leg_pins;

// ── css-logical-1 margin / padding / inset (realsite B3): the flow-relative
//    names had no arms, so they were dropped. ──
#[cfg(test)]
#[path = "tests/logical_property_tests.rs"]
mod logical_property_tests;

// `gap` is `<row-gap> <column-gap>?`: one value sets both, two set each.
// The two-value form was handed whole to `parse_length`, which fails on
// it, so `gap: 10px 20px` set neither (nested layout matrix,
// `gap-two-value-shorthand-dropped`).
#[cfg(test)]
#[path = "tests/gap_shorthand_tests.rs"]
mod gap_shorthand_tests;

// ── float / clear (realsite B3). Nothing parsed the two properties, and
//    the main flow loop never placed a float, so every float laid out as a
//    block and every clearfix did nothing. ──
#[cfg(test)]
#[path = "tests/float_clear_tests.rs"]
mod float_clear_tests;

// An empty block whose only size is `aspect-ratio` (css-sizing-4 §5): its
// width fills the line and its height follows from the ratio, so it is not
// an empty block and must stay in the tree. It was dropped as one, with
// its height and everything below it (nested layout matrix,
// `aspect-ratio-only-empty-block-dropped`).
#[cfg(test)]
#[path = "tests/aspect_ratio_empty_block_tests.rs"]
mod aspect_ratio_empty_block_tests;

// ── url() in an external stylesheet resolves against THAT SHEET's URL
//    (CSS Values 4 §4.2), not the document's. github's fonts live beside
//    its CSS on github.githubassets.com and were fetched from github.com. ──
#[cfg(test)]
#[path = "tests/css_url_base_tests.rs"]
mod css_url_base_tests;

#[cfg(all(test, feature = "headless"))]
#[path = "tests/css_url_base_engine_tests.rs"]
mod css_url_base_engine_tests;

// Needs a headless view: `cargo test -p rustkit-engine --features headless`.
#[cfg(all(test, target_os = "macos", feature = "headless"))]
#[path = "tests/web_font_format_tests.rs"]
mod web_font_format_tests;

// Needs a headless view: `cargo test -p rustkit-engine --features headless`.
#[cfg(all(test, target_os = "macos", feature = "headless"))]
#[path = "tests/rounded_paint_frame_tests.rs"]
mod rounded_paint_frame_tests;

// Needs a headless view: `cargo test -p rustkit-engine --features headless`.
#[cfg(all(test, target_os = "macos", feature = "headless"))]
#[path = "tests/referrer_tests.rs"]
mod referrer_tests;

// Needs a headless view: `cargo test -p rustkit-engine --features headless`.
#[cfg(all(test, target_os = "macos", feature = "headless"))]
#[path = "tests/image_loader_routing_tests.rs"]
mod image_loader_routing_tests;

// ── A document that is not UTF-8 (NAV-UTF8-REFUSED, WEB-1000 12-04: vk.com,
//    vk.ru, netease, userapi). The navigation read the body as strict UTF-8 and
//    failed the load ("body is not UTF-8"); Chrome decodes it by the HTML
//    encoding sniffing algorithm: BOM, then the Content-Type charset, then a
//    <meta> in the first 1024 bytes, then a default. ──
#[cfg(all(test, feature = "headless"))]
#[path = "tests/document_encoding_tests.rs"]
mod document_encoding_tests;

// Needs a headless view: `cargo test -p rustkit-engine --features headless`.
#[cfg(all(test, feature = "headless"))]
#[path = "tests/svg_content_type_tests.rs"]
mod svg_content_type_tests;

// ── grid-template-areas / grid-area / grid-template (wikipedia's page grid).
//    Layout resolved named areas already, but no arm parsed any of the three
//    properties, named lines parsed as `auto`, and `minmax(0,1fr)` / `rem`
//    tracks were dropped, so every Vector 2022 grid stacked as one column. ──
#[cfg(test)]
#[path = "tests/grid_template_areas_tests.rs"]
mod grid_template_areas_tests;

#[cfg(all(test, feature = "headless"))]
#[path = "tests/script_dom_flush_tests.rs"]
mod script_dom_flush_tests;

#[cfg(all(test, feature = "headless"))]
#[path = "tests/script_selector_tests.rs"]
mod script_selector_tests;

// CSS Color 5 `light-dark()`. linkedin's layered bundle defines every theme
// colour as `light-dark(var(--a), var(--b))` in a custom property; none of
// them applied, so links painted UA blue and buttons UA grey.
#[cfg(test)]
#[path = "tests/light_dark_tests.rs"]
mod light_dark_tests;

#[cfg(test)]
#[path = "tests/pseudo_inheritance_tests.rs"]
mod pseudo_inheritance_tests;

#[cfg(test)]
#[path = "tests/blockify_tests.rs"]
mod blockify_tests;

#[cfg(test)]
#[path = "tests/grid_relative_size_contribution_tests.rs"]
mod grid_relative_size_contribution_tests;

#[cfg(test)]
#[path = "tests/flex_relative_length_tests.rs"]
mod flex_relative_length_tests;

// HTML §15.3.1 (the rendering section's UA sheet): `[hidden]`, a closed
// `<dialog>`, a popover that is not showing, and `<template>` generate no
// box. RustKit painted all four (shopify's "Choose a region & language"
// popover sat over its hero). They are UA rules, so author `display` wins.
#[cfg(all(test, feature = "headless"))]
#[path = "tests/ua_hidden_tests.rs"]
mod ua_hidden_tests;

// With scripting on, the contents of `<noscript>` are text, not elements
// (HTML 13.2.6.4.4 and 13.2.6.4.7), so a `<style>` or `<link rel=stylesheet>`
// written there is no sheet. Our parser builds the elements either way, and
// the sheet collectors took them: google's results page ships
// `<noscript><style>table,div,span,p{display:none}</style></noscript>` and
// painted nothing at all (hand test H14).
#[cfg(all(test, feature = "headless"))]
#[path = "tests/noscript_style_tests.rs"]
mod noscript_style_tests;

// An id followed by more of the compound (`#x.c`, `#x:hover`, `#x[a]`) never
// matched: all three subject matchers took the whole remainder after `#` as
// the id. linkedin's layered bundle and many real sheets write these.
#[cfg(all(test, feature = "headless"))]
#[path = "tests/id_compound_selector_tests.rs"]
mod id_compound_selector_tests;

#[cfg(test)]
#[path = "tests/flex_zero_size_tests.rs"]
mod flex_zero_size_tests;

// css-transforms-2 §5/§6: `translate`, `rotate` and `scale` are properties
// of their own, applied in that order ahead of `transform`. RustKit dropped
// all three, and Tailwind v4 writes every translate/rotate/scale utility
// through them (shopify's skip link, `translate: 0 -200%`, painted top-left).
#[cfg(test)]
#[path = "tests/individual_transform_tests.rs"]
mod individual_transform_tests;

#[cfg(test)]
#[path = "tests/grid_fixed_track_tests.rs"]
mod grid_fixed_track_tests;

#[cfg(test)]
#[path = "tests/flex_empty_item_cross_tests.rs"]
mod flex_empty_item_cross_tests;

#[cfg(test)]
#[path = "tests/flex_indefinite_column_grow_tests.rs"]
mod flex_indefinite_column_grow_tests;

#[cfg(test)]
#[path = "tests/empty_formatting_root_margin_tests.rs"]
mod empty_formatting_root_margin_tests;

#[cfg(test)]
#[path = "tests/pseudo_element_display_tests.rs"]
mod pseudo_element_display_tests;

#[cfg(test)]
#[path = "tests/text_provenance_tests.rs"]
mod text_provenance_tests;

#[cfg(test)]
#[path = "tests/control_semantics_tests.rs"]
mod control_semantics_tests;

#[cfg(test)]
#[path = "tests/walk_smalls_tests.rs"]
mod walk_smalls_tests;

// ── sticky-scroll `.overflow-content`: a percentage inset inside a grid
//    item's child, measured through the real cascade. ──
#[cfg(test)]
#[path = "tests/grid_item_child_abspos_tests.rs"]
mod grid_item_child_abspos_tests;

// Needs a headless view: `cargo test -p rustkit-engine --features headless`.
#[cfg(all(test, target_os = "macos", feature = "headless"))]
#[path = "tests/error_response_tests.rs"]
mod error_response_tests;

#[cfg(test)]
#[path = "tests/scroll_extent_tests.rs"]
mod scroll_extent_tests;

// ── `<style>` sheet cache and O(1) rule-index reuse (`RUSTKIT_SHEET_CACHE`) ──
#[cfg(test)]
#[path = "tests/sheet_cache_tests.rs"]
mod sheet_cache_tests;

// `clip-path` basic shapes (CSS Masking 1 §5.1) were parsed by nothing and
// painted by nothing: every clipped box painted whole. Reduced page:
// docs/diagnostics/2026-10-23/css_clip_path.html.
#[cfg(test)]
#[path = "tests/clip_path_pins.rs"]
mod clip_path_pins;

#[cfg(test)]
#[path = "tests/filter_pins.rs"]
mod filter_pins;

#[cfg(all(test, windows))]
mod windows_live_input_tests;
