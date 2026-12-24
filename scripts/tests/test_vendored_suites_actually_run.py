#!/usr/bin/env python3
"""The vendored crates' own suites must actually EXECUTE in CI.

WHAT THIS GUARDS
----------------
A crate vendored under third_party/ with its own Cargo.toml (regress since
#1537, boa_gc when it lands) is excluded from the workspace, so `cargo test -p`
never reaches it: regress's 546 upstream tests, the check on its patched
matcher, ran nowhere (rule 13). This guard holds the `vendored-suites` lane
(F2d) to:

1. It exists, runs `cargo test --manifest-path` over `third_party/*/Cargo.toml`
   (every vendored crate, found, not listed) and does not pass `--no-run`.
2. regress also runs with `--features utf16`, the feature Boa builds it with.
3. Every vendored crate with its own Cargo.toml is reached: only the vendored
   Boa (boa_engine, boa_parser, boa_ast) may be skipped, and only by name.
4. It is BLOCKING, publishes receipts to
   `$GITHUB_STEP_SUMMARY`, and keeps the did-not-run guard.
5. It is not conditioned away beyond the batch-level rule.

Run: python3 scripts/tests/test_vendored_suites_actually_run.py
"""
import re
import sys
from pathlib import Path

import yaml

REPO_ROOT = Path(__file__).resolve().parents[2]
WORKFLOW = REPO_ROOT / ".github" / "workflows" / "parity.yml"
BOA = {"boa_engine", "boa_parser", "boa_ast"}


def _lane():
    jobs = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]
    assert "vendored-suites" in jobs, (
        "no `vendored-suites` job in parity.yml: the vendored crates' own suites must run in CI"
    )
    return jobs["vendored-suites"]


def _run():
    steps = [s for s in _lane()["steps"] if "run" in s]
    assert len(steps) == 1, f"expected one run step in vendored-suites, got {len(steps)}"
    return steps[0]["run"]


def test_the_lane_runs_every_vendored_manifest():
    run = _run()
    assert "third_party/*/Cargo.toml" in run, "the lane does not find the vendored crates by their manifests"
    assert "cargo test --manifest-path" in run, "the lane does not run cargo test through each manifest"
    assert "--no-run" not in run, "the lane passes --no-run: tests would never execute"


def test_regress_also_runs_with_the_feature_boa_uses():
    assert re.search(r'regress\)\s*feature_sets=\([^)]*--features utf16', _run()), (
        "regress is not run with --features utf16"
    )


def test_only_the_vendored_boa_is_skipped():
    skipped = set()
    for m in re.finditer(r"^\s*([\w|]+)\)\s*continue\s*;;", _run(), re.M):
        skipped |= set(m.group(1).split("|"))
    assert skipped <= BOA, f"the lane skips more than the vendored Boa: {sorted(skipped - BOA)}"
    present = {p.parent.name for p in (REPO_ROOT / "third_party").glob("*/Cargo.toml")}
    assert present - BOA, "no vendored crate other than Boa has its own Cargo.toml; nothing for the lane to run"


def test_the_lane_is_blocking_and_reports():
    lane, run = _lane(), _run()
    assert not lane.get("continue-on-error"), "vendored-suites has continue-on-error; it must be blocking"
    assert not any(s.get("continue-on-error") for s in lane["steps"]), "a vendored-suites step has continue-on-error"
    assert "$GITHUB_STEP_SUMMARY" in run, "vendored-suites does not write receipts to $GITHUB_STEP_SUMMARY"
    assert "DID NOT RUN" in run and "^test result:" in run, "the did-not-run guard is missing"


def test_the_lane_condition_is_the_tip_report_rule():
    cond = str(_lane().get("if", "")).strip()
    # TIP-REPORT (review/gate redesign, 2026-12-21): batches ended; the lane runs on develop's tip, master/main,
    # the schedule and dispatch, never on a PR.
    allowed = "github.event_name != 'pull_request'"
    assert cond in ("", allowed), f"lane condition changed from the batch-level rule (if: {cond})"


if __name__ == "__main__":
    assert WORKFLOW.exists(), f"no workflow at {WORKFLOW}"
    failed = 0
    for name, fn in sorted(globals().items()):
        if name.startswith("test_") and callable(fn):
            try:
                fn()
                print(f"ok  {name}")
            except AssertionError as exc:
                failed = 1
                print(f"FAIL {name}: {exc}")
    if failed:
        sys.exit(1)
    print("PASS: the vendored crates' own suites execute and block in CI")
