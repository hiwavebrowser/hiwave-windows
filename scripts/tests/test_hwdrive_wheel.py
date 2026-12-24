"""EVERYDAY-TASKS SCROLL-FRAMES: `hwdrive wheel` posts a steady wheel gesture in one process.

`hwdrive scroll` posts one wheel per launch (plus a 30 ms post sleep), so a gesture built from it
arrives at the spawn's pace, not the display's, and HiWave's frame log would read the gaps as
dropped frames (tools/everyday_tasks/frames.py). `wheel` posts `steps` continuous wheel events
`interval_ms` apart on a fixed schedule, phased as a trackpad's: began, changed..., then an ended
event with no delta. `plan` prints that schedule without posting anything, so this test needs no
grant, no window and no app: it compiles tools/real_window/hwdrive.swift and reads the plan.

Run by the script guards (`python3 scripts/tests/test_hwdrive_wheel.py` and `pytest scripts/tests`, CI
and the gate's scripts stage). hwdrive.swift imports AppKit, so off macOS (CI's script guards run on
Linux, which has swiftc but no AppKit) or without swiftc it says SKIP and passes.
"""
import json
import pathlib
import shutil
import subprocess
import sys
import tempfile

SWIFT = pathlib.Path(__file__).resolve().parents[2] / "tools" / "real_window" / "hwdrive.swift"
_EXE = []


def cannot_build():
    """hwdrive.swift needs swiftc and AppKit: macOS only."""
    return sys.platform != "darwin" or not shutil.which("swiftc")


def hwdrive():
    if not _EXE:
        d = pathlib.Path(tempfile.mkdtemp())
        exe = d / "hwdrive"
        r = subprocess.run(["swiftc", "-O", "-o", str(exe), str(SWIFT)], capture_output=True, text=True, timeout=600, encoding="utf-8")
        assert r.returncode == 0, r.stderr[-2000:]
        _EXE.append(exe)
    return _EXE[0]


def run(*argv):
    p = subprocess.run([str(hwdrive())] + [str(a) for a in argv], capture_output=True, text=True, timeout=60, encoding="utf-8")
    return p.returncode, json.loads(p.stdout.strip().splitlines()[-1])


def test_the_wheel_plan_is_a_steady_phased_gesture():
    if cannot_build():
        return
    code, out = run("wheel", 1, 100, 100, -40, 5, 16.667, "plan")
    assert code == 0, out
    events = out["plan"]
    assert [e["phase"] for e in events] == ["began", "changed", "changed", "changed", "changed", "ended"]
    assert [e["dy"] for e in events] == [-40, -40, -40, -40, -40, 0]
    assert [round(e["t_ms"], 2) for e in events] == [round(i * 16.667, 2) for i in range(6)]


def test_a_wheel_gesture_needs_two_steps_and_a_positive_interval():
    if cannot_build():
        return
    for argv in (("wheel", 1, 100, 100, -40, 1, 16), ("wheel", 1, 100, 100, -40, 5, 0), ("wheel", 1, 100, 100)):
        code, out = run(*argv, "plan")
        assert code == 2 and "error" in out, (argv, code, out)


def run_env(env, *argv):
    import os
    p = subprocess.run([str(hwdrive())] + [str(a) for a in argv], capture_output=True, text=True, timeout=60,
                       env={**os.environ, **env}, encoding="utf-8")
    return p.returncode, json.loads(p.stdout.strip().splitlines()[-1])


def test_every_step_is_checked_before_it_is_posted():
    """#1952 R2: frontmost and the cursor before every post, the window owner under the point at the first
    step and every OWNER_EVERY (5) steps after it."""
    if cannot_build():
        return
    code, out = run("wheel", 1, 100, 100, -40, 12, 16.667, "plan")
    assert code == 0, out
    checks = [e["checks"] for e in out["plan"]]
    assert all("frontmost" in c and "cursor" in c for c in checks), checks
    assert [i for i, c in enumerate(checks) if "owner" in c] == [0, 5, 10], checks


def test_a_failed_check_mid_gesture_aborts_before_the_next_post():
    """`dry` runs the gesture's loop and checks without posting; HWDRIVE_DRY_FAIL=<step>:<check> makes that
    check fail at that step. The gesture stops there with code 5: nothing from that step on is posted."""
    if cannot_build():
        return
    for fail, posted in (("7:frontmost", 7), ("10:owner", 10), ("3:cursor", 3), ("0:frontmost", 0)):
        code, out = run_env({"HWDRIVE_DRY_FAIL": fail}, "wheel", 1, 100, 100, -40, 12, 16.667, "dry")
        assert code == 5, (fail, code, out)
        assert out["posted"] == posted and out["aborted_at"] == posted, (fail, out)
        assert fail.split(":")[1] in out["check"], (fail, out)
        # #1952 R2 PASS item: a gesture cut off after a wheel was posted ends it (phase ended, no delta), so
        # HiWave does not keep a scroll under way; one cut off before anything was posted sends nothing.
        assert out["ended_sent"] is (posted > 0), (fail, out)


def test_frontmost_and_the_cursor_are_checked_again_right_before_each_post():
    """#1952 R2 (6369669794): the slow window check stays before the wait; the cheap frontmost and cursor checks
    are repeated right before each post. HWDRIVE_DRY_FAIL=<step>:<check>:post fails that re-check."""
    if cannot_build():
        return
    code, out = run("wheel", 1, 100, 100, -40, 12, 16.667, "plan")
    assert all(e["post_checks"] == ["frontmost", "cursor"] for e in out["plan"]), out["plan"]
    for fail in ("7:frontmost:post", "4:cursor:post"):
        code, out = run_env({"HWDRIVE_DRY_FAIL": fail}, "wheel", 1, 100, 100, -40, 12, 16.667, "dry")
        step = int(fail.split(":")[0])
        assert code == 5 and out["posted"] == step and out["aborted_at"] == step, (fail, out)


def test_the_abort_sends_ended_only_when_frontmost_and_the_window_still_pass():
    """#1952 R2 (6369669794): right before the abort's "ended", frontmost and the window owner are checked again;
    if either fails it is skipped (it would land in another app). HWDRIVE_DRY_END_FAIL=<check> fails that one."""
    if cannot_build():
        return
    for end_fail in ("frontmost", "owner"):
        code, out = run_env({"HWDRIVE_DRY_FAIL": "7:cursor", "HWDRIVE_DRY_END_FAIL": end_fail},
                            "wheel", 1, 100, 100, -40, 12, 16.667, "dry")
        assert code == 5 and out["ended_sent"] is False, (end_fail, out)
        assert end_fail in out["ended_skipped"], (end_fail, out)
    code, out = run_env({"HWDRIVE_DRY_FAIL": "7:cursor"}, "wheel", 1, 100, 100, -40, 12, 16.667, "dry")
    assert out["ended_sent"] is True and "ended_skipped" not in out, out


def test_the_checks_run_before_the_wait_so_they_do_not_delay_a_post():
    """#1952 R2 PASS item: each step's checks run before it waits for its due time, so a slow check (the window
    list, every 5th step) cannot push that post late. HWDRIVE_DRY_CHECK_MS makes the dry window-owner check take that
    long: with a 10 ms owner check on a 16.667 ms schedule the posts stay on time."""
    if cannot_build():
        return
    code, out = run_env({"HWDRIVE_DRY_CHECK_MS": "10"}, "wheel", 1, 100, 100, -40, 12, 16.667, "dry")
    assert code == 0, out
    assert out["interval_max_ms"] < 16.667 + 3, out


def test_a_dry_gesture_with_no_failure_reports_every_step_time():
    """The real-window leg marks the gesture's end right after the last wheel, from these times."""
    if cannot_build():
        return
    code, out = run_env({}, "wheel", 1, 100, 100, -40, 6, 16.667, "dry")
    assert code == 0, out
    assert out["posted"] == 7 and out["dry"] is True, out
    assert len(out["step_epochs"]) == 7 and out["step_epochs"] == sorted(out["step_epochs"]), out
    assert out["last_wheel_epoch"] == out["step_epochs"][-2], out


if __name__ == "__main__":
    if cannot_build():
        print("SKIP: needs macOS and swiftc")
        sys.exit(0)
    for name, fn in list(globals().items()):
        if name.startswith("test_"):
            fn()
    for exe in _EXE:
        shutil.rmtree(exe.parent, ignore_errors=True)
    print("ok")
