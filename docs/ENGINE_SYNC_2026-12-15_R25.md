# Engine sync, refresh #25, 2026-12-15

Source: hiwave-macos develop `8ad46e977` (batches 125-221 since refresh #24's `92d783a6`; batch 221 is
the newest). Windows base: develop `95b14145` (refresh #24 merged).

## What was done

1. Replaced every `crates/rustkit-*` and `third_party/` whole from the `8ad46e977` tree. Two new crates
   came with it: `rustkit-flight` and `rustkit-wasm`.
2. `Cargo.toml`: the two crates as workspace members, `rustkit-wasm` as a workspace dependency, the
   wasmi dev-profile block, `third_party/regress` and `boa_gc` as excludes, and `[patch.crates-io]`
   entries for `regress` and `boa_gc` (the vendored boa needs `boa_gc::gc_epoch`). `Cargo.lock`: wasmi
   2.0.0 is yanked on crates.io, so its entries were seeded from upstream's lock to keep the same pin.
3. `scripts/apply_windows_patches.py`: patch 649 retired (upstream landed it as a ratio test,
   HOSTED-LAYER-BUDGET); new 664 and 665 (below).
4. `scripts/sync_engine_fixtures.py` (44 added, 2 refreshed) and `scripts/sync_parity_tooling.py` (420
   files). The fixture script does not follow a `format!()` path, so `fixtures/media/mse/` (read at run
   time by rustkit-media and rustkit-bindings) was copied by hand from the same commit.

## New Windows patches

- **664**: `word_shape_cache_tests::a_run_longer_than_core_text_kerns_is_shaped_whole` asserts a run past
  10,240 units is not kerned. That is Core Text; Windows kerns the whole run (6.265 against 7.230).
- **665**: 39 `rustkit-engine` media tests added upstream are ignored on Windows: 36 need a media
  backend (as 661/663), 3 `media_controls_tests` differ in text width against the receipt
  (time-remaining 36.21 against 35.03). Those 3 are **not root-caused**; they are ignored, not explained.

## Gates (Windows 11, RTX 4090)

- Workspace crates without the engine, one at a time: 4,041 passed, 26 failed, 44 ignored on the first
  pass. 18 of the 26 were the missing MSE fixtures (17) and the Core Text assertion (1) and pass now
  (media and bindings re-run; layout test re-run). `worker_timers_fire_in_chromes_order` failed once under
  load and passes alone. **8 remain: `rustkit-renderer` gradient_bake_tests, below.**
- rustkit-engine (`--features headless`): first run 3,323 passed, 39 failed, 89 ignored; the 39 are the
  patch-665 tests. After 665 the `media_` subset re-ran 55 passed, 0 failed, 61 ignored. The full engine
  run was not repeated.
- Parity campaign (26 cases, `baselines/chrome-148`): 26/26 within threshold, mean 0.817%
  (refresh #24: 0.823%). Worst: article-typography 3.83%, form-controls 2.69%, about 2.06%.
- Chrome board (36 rows; the inspector rows are not shipped on Windows): 15/36 green. Every `shelf`,
  `settings` and `report` row is scored and green or ok; **all 21 `chrome` rows are `rustkit_failed`**.
  Cause: the board fixture calls `chrome.setSidebarState(...)`, which the Windows fork of
  `crates/hiwave-app/src/ui/chrome.html` does not define ("chrome.setSidebarState is not a function",
  Chromium and RustKit both). Not an engine regression; the rows cannot run. Refresh #24 had them green
  with the older fixture. Needs a Windows `chrome.html` row.

## Open, not patched

- **gradient_bake_tests, 8 failing on the RTX 4090.** The bake and the quad reference differ by 1 level
  on about 5,000 pixels per case at whole pixels, where upstream asserts 0, and by 2 levels on one
  fractional-origin case (`parity linear 0 fraction`, 301 pixels past the 1-level bar). Probably hardware
  GPU rounding; not confirmed (a forced software adapter was inconclusive). Upstream's own CI uses a
  software adapter. The tests were not loosened.

## Not run

The real window and the live-site boards; `collect-metrics` on the PR is the CI run.
