# Engine sync, refresh #26, 2026-12-21

Source: hiwave-macos develop `d32ea6471`, the tip on the day (813 commits past refresh #25's
`8ad46e977`). Windows base: develop `52402dd5`. I did not check whether the macOS gate ran on this commit.

## What was done

1. Replaced every `crates/rustkit-*` and `third_party/` whole from the `d32ea6471` tree.
2. `parity-capture` (`main.rs`, `Cargo.toml`) taken whole from the same commit: the Windows file was an
   unmodified older macOS version. Patch 660 re-applied on top.
3. `hiwave-shield-intercept` and the app's `shield_adapter.rs`: the new request destinations (iframe,
   video, audio) and `Request` fields, as upstream maps them.
4. `scripts/sync_engine_fixtures.py` (14 added, 1 refreshed) and `scripts/sync_parity_tooling.py` (400
   files). `websuite/micro/panel-scroll` copied by hand: parity-capture includes it, and the fixture
   script only follows `crates/rustkit-*`.
5. A Windows Chrome 148 baseline for the new `panel-scroll` case.

## Windows patches

Upstream moved the engine tests to `src/tests/` and split `lib.rs`, so paths changed in
`apply_windows_patches.py` and in 645, 654, 661, 663 and 665.

- **641** ported to `engine_input.rs`; **650** ported to `paint_list_tests.rs`.
- **642-643** retired: both fixes are upstream.
- **668** new: `media_fetches_carry_chrome_148s_media_metadata` needs a media backend (as 661).

## Gates (Windows 11, RTX 4090)

- Workspace crates without the engine: 4,233 passed, 2 failed, 45 ignored. The two are
  `web_worker_tests::worker_timers_fire_in_chromes_order` and
  `the_worker_scope_error_handler_sees_nothing_when_nothing_throws`; the worker's message had not arrived
  when the test gave up. Both pass 20 of 20 alone. The first also failed once under load in refresh #25.
- rustkit-engine (`--features headless`, 4 threads): 3,456 passed, 1 failed, 128 ignored. The one is patch
  668. The suite was not repeated after it.
- Native shell (`-p hiwave-app --features native-win32`): 162 passed.
- Parity campaign: 27/27, mean 0.824%. On refresh #25's 26 cases the mean is 0.817%, unchanged, and no
  case moved by 0.1 points. `panel-scroll` is 1.01%.
- Chrome board: 36/36 rows green, 0 geometry diffs, worst pixel diff 0.950%.

## Not ported

The app's cookie clearing and "keep cookies across restarts" setting (`settings.html`, `ipc`, `state.rs`):
they need code in the macOS `main.rs`, and the checkboxes would do nothing here.

## Not run

The real-window driver and the live-site boards.
