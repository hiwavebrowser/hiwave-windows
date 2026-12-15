"""LINUX-HEADLESS-OFFLOAD: the engine's headless suite from the Linux stage's verdict.

The Linux lane machine runs every batch candidate's engine and library suites on hiwave-linux (the Linux stage,
LINUX-GATE-STAGES) and posts a `linux-verdict` on the org exchange: the candidate's sha and tree,
GREEN / RED / STOPPED, per-suite passes and new failures, and the names of the engine tests it ran.
When a batch config names `linux_seat`, the `engine` stage takes that verdict instead of running the
Mac's ~20 min `headless` + `r1` suites:

- a verdict for the candidate's TREE, RED: the batch fails (a Linux test failed);
- GREEN: the Mac runs only the tests the Linux port does not have (its `--list` minus the verdict's,
  run with --exact): the macOS-only modules (text and font metrics) and any single cfg(macos) test;
- STOPPED (the Linux side could not test: its apply or its worktree failed): not final; the wait
  goes on to `linux_wait_s` for a later verdict for the same tree, which replaces it;
- no verdict within `linux_wait_s`, only a STOPPED one by then, or a Mac-only set empty or above
  `linux_mac_only_max` (a stale list): the Mac runs its full suites, as without the offload, and
  says so (FALLBACK). A STOPPED verdict with nothing after it (say a real apply conflict in the
  candidate) therefore costs the full `linux_wait_s` before the fallback; `linux_wait_s` is the
  knob if that ever hurts.
"""
import base64
import gzip
import json
import shutil
import subprocess
import time
from pathlib import Path

import flaky

HEADLESS = "test -p rustkit-engine --features headless --lib"
FULL = (("headless", HEADLESS + " -- --skip computed_read_tests::r1_cases", 5400),
        ("r1", HEADLESS + " computed_read_tests::r1_cases", 1800))


def find_verdict(streams_dir, seat: str, tree: str) -> dict | None:
    """The latest `linux-verdict` that `seat` posted for `tree`, or None."""
    path = Path(streams_dir) / (seat + ".jsonl")
    found = None
    try:
        lines = path.read_text(errors="replace", encoding="utf-8").splitlines()
    except OSError:
        return None
    for line in lines:
        try:
            ev = json.loads(line)
        except ValueError:
            continue
        data = ev.get("data") if isinstance(ev, dict) else None
        if isinstance(data, dict) and data.get("type") == "linux-verdict" and data.get("candidate_tree") == tree:
            found = data
    return found


def verdict_tests(verdict: dict) -> set:
    """The engine test names the Linux stage ran (gzip + base64 in `engine_tests_gz_b64`)."""
    raw = verdict.get("engine_tests_gz_b64") or ""
    if not raw:
        return set()
    return {n for n in gzip.decompress(base64.b64decode(raw)).decode().splitlines() if n}


def parse_list(text: str) -> set:
    """Test names from `cargo test -- --list` (lines `name: test`)."""
    return {line[: -len(": test")] for line in text.splitlines() if line.endswith(": test")}


def mac_only(mac: set, linux_names: set, bound: int):
    """(sorted names the Mac must run itself, "") or (None, why the difference is not trusted)."""
    diff = sorted(mac - linux_names)
    if not diff:
        return None, "the Mac-only set is empty (the Linux list covers the Mac's: a stale Mac list?)"
    if len(diff) > bound:
        return None, "the Mac-only set is %d > %d (a stale or partial Linux list?)" % (len(diff), bound)
    return diff, ""


def wait_for_verdict(ctx, tree: str, poll_s: float) -> dict | None:
    b = ctx.batch
    streams = Path(b.linux_exchange).expanduser() / "streams"
    t0 = time.monotonic()
    deadline = t0 + b.linux_wait_s
    pull_fails = 0
    while True:
        v = find_verdict(streams, b.linux_seat, tree)
        # A STOPPED verdict (the Linux side could not test: its apply or its worktree failed) is not
        # final: a later verdict for the same tree replaces it (find_verdict takes the latest), so the
        # wait goes on to the deadline for one; at the deadline the STOPPED one is returned and the
        # stage falls back as before (batch 151).
        final = v is not None and v.get("status") != "STOPPED"
        if final or time.monotonic() >= deadline:
            waits = getattr(ctx, "_waits", None)
            if isinstance(waits, dict):  # booked as a wait in timing.jsonl (linux_wait_s), not as the gate's run time
                waits["linux"] = waits.get("linux", 0.0) + time.monotonic() - t0
            what = "found" if final else ("STOPPED (no later verdict by the deadline)" if v is not None else "NOT found")
            ctx.note("engine: Linux verdict %s after %ds" % (what, time.monotonic() - t0))
            return v
        if shutil.which("null"):  # the daemon normally fetches on a ring; this is the fallback
            subprocess.run(["null", "exchange", "sync"], capture_output=True, timeout=120)
        elif (Path(b.linux_exchange).expanduser() / ".git").exists():  # no Null (Aftermath): a read-only clone
            try:
                r = subprocess.run(["git", "-C", str(Path(b.linux_exchange).expanduser()), "pull", "-q", "--ff-only"],
                                   capture_output=True, text=True, timeout=120, encoding="utf-8")
                rc, err = r.returncode, (r.stderr or "").strip()
            except subprocess.TimeoutExpired:
                rc, err = 124, "timed out after 120 s"
            if rc:
                pull_fails += 1
                ctx.log("NOTE engine: exchange pull failed (rc %d, %d in a row): %s" % (rc, pull_fails, err[:200]))
                if pull_fails >= PULL_FAILS_MAX:  # a broken clone is not "no verdict yet": stop waiting, fall back
                    ctx.note("engine: %d exchange pulls failed in a row; no verdict can arrive" % pull_fails)
                    return find_verdict(streams, b.linux_seat, tree)
            else:
                pull_fails = 0
        time.sleep(poll_s)


PULL_FAILS_MAX = 3


def run_full(ctx, why: str) -> bool:
    ctx.note("engine: FALLBACK to the full Mac suites: %s" % why)
    ok = True
    for name, args, secs in FULL:
        flaky.clear(ctx, name)
        rc = ctx.cargo(name, args, timeout_s=secs)
        ok = ok and (rc == 0 or flaky.rerun(ctx, name, args))
    return ok


def stage_engine(ctx, tree: str, poll_s: float = 60.0) -> bool:
    b = ctx.batch
    v = wait_for_verdict(ctx, tree, poll_s)
    if v is None:
        return run_full(ctx, "no linux-verdict from %s for tree %s within %d s" % (b.linux_seat, tree[:8], b.linux_wait_s))
    (ctx.dir / "linux-verdict.json").write_text(json.dumps(v, indent=1) + "\n", encoding="utf-8")
    status = v.get("status")
    if status == "STOPPED":
        return run_full(ctx, "the Linux stage did not apply the candidate (%s)" % (v.get("detail") or "STOPPED"))
    if status != "GREEN":
        new = {k: s.get("new") for k, s in (v.get("suites") or {}).items() if s.get("new")}
        ctx.note("engine: Linux verdict %s for tree %s: new failures %s" % (status, tree[:8], new))
        return False
    if ctx.cargo("headless-mac-list", HEADLESS + " -- --list", timeout_s=5400):
        return run_full(ctx, "the Mac's --list did not build")
    names, why = mac_only(parse_list(ctx.logtext("headless-mac-list")), verdict_tests(v), b.linux_mac_only_max)
    if names is None:
        return run_full(ctx, why)
    ctx.note("engine: Linux verdict GREEN for tree %s (engine %s passed); the Mac runs its %d Mac-only tests"
             % (tree[:8], (v.get("suites") or {}).get("engine", {}).get("passed"), len(names)))
    args = HEADLESS + " -- --exact " + " ".join(names)
    flaky.clear(ctx, "headless-mac")
    return ctx.cargo("headless-mac", args, timeout_s=1800) == 0 or flaky.rerun(ctx, "headless-mac", args)
