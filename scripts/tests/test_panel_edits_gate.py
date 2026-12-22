"""PANEL-COVERAGE: a case that expects panel edits is refused when the capture took none.

`websuite/micro/panel-scroll` scrolls an overflow panel from script. It only tests the engine's
panel-edit path if the engine took that path, so a registry case with `expect_panel_edits` is not
scored when the capture's `panel_edits` is 0 or absent: a pass would say nothing about the path.

The case is registered (scope `coverage`, test_coverage_scope.py); these guards register it again in
memory so they hold whatever the registry says.
"""

import json
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import parity_lib  # noqa: E402
import parity_test  # noqa: E402

HTML = "websuite/micro/panel-scroll/index.html"
CASE = {
    "html": HTML,
    "width": 800,
    "height": 600,
    "scope": "coverage",
    "capture_args": ["--run-inline-scripts", "--live-ms", "400"],
    "expect_panel_edits": True,
}


def _registered(test):
    """Run `test` with the case in the registry, and take it out again: other guards read the real one."""

    def run():
        had = parity_lib.CASE_REGISTRY["cases"].get("panel-scroll")
        parity_lib.CASE_REGISTRY["cases"]["panel-scroll"] = CASE
        try:
            test()
        finally:
            if had is None:
                parity_lib.CASE_REGISTRY["cases"].pop("panel-scroll", None)
            else:
                parity_lib.CASE_REGISTRY["cases"]["panel-scroll"] = had

    run.__name__ = test.__name__
    return run


def _result(**fields):
    return json.dumps({"status": "ok", **fields})


@_registered
def test_a_case_that_got_panel_edits_is_not_refused():
    assert parity_lib.panel_edits_problem(HTML, _result(panel_edits=3)) is None
    assert parity_lib.panel_edits_problem(HTML, "noise\n" + _result(panel_edits=1) + "\n") is None


@_registered
def test_a_case_with_no_panel_edits_is_refused_and_says_why():
    problem = parity_lib.panel_edits_problem(HTML, _result(panel_edits=0))
    assert problem and problem.startswith("PANEL:") and "panel_edits=0" in problem


@_registered
def test_a_capture_that_does_not_say_is_refused_too():
    for out in ("", "not json", _result(), _result(panel_edits=None), _result(panel_edits=True)):
        assert parity_lib.panel_edits_problem(HTML, out), out


@_registered
def test_a_case_that_does_not_ask_is_never_refused():
    assert parity_lib.panel_edits_problem("websuite/micro/bg-solid/index.html", _result(panel_edits=0)) is None
    assert parity_lib.panel_edits_problem("not/a/case.html", "") is None


def _runner_with(stdout, run):
    """Run `run()` with the capture stubbed to succeed, printing `stdout`, and a frame on disk."""
    real = subprocess.run

    def fake_run(cmd, **_kw):
        for i, a in enumerate(cmd):
            if a == "--dump-frame":
                Path(cmd[i + 1]).parent.mkdir(parents=True, exist_ok=True)
                Path(cmd[i + 1]).write_bytes(b"P6\n1 1\n255\n\0\0\0")
        return subprocess.CompletedProcess(cmd, 0, stdout, "")

    subprocess.run = fake_run
    try:
        return run()
    finally:
        subprocess.run = real


@_registered
def test_both_runners_refuse_a_case_without_panel_edits_and_pass_one_with():
    with tempfile.TemporaryDirectory() as tmp:
        for edits, ok in ((0, False), (3, True)):
            lib = _runner_with(
                _result(panel_edits=edits),
                lambda: parity_lib.run_rustkit_capture(HTML, 800, 600, Path(tmp) / "f.ppm", Path(tmp) / "l.json"),
            )
            assert lib["success"] is ok, lib
            if not ok:
                assert lib["error"].startswith("PANEL:"), lib
            old_dir = parity_test.OUTPUT_DIR
            parity_test.OUTPUT_DIR = Path(tmp)
            try:
                test = _runner_with(
                    _result(panel_edits=edits),
                    lambda: parity_test.run_rustkit_capture("panel-scroll", HTML, 800, 600),
                )
            finally:
                parity_test.OUTPUT_DIR = old_dir
            assert test["success"] is ok, test
            if not ok:
                assert test["error"].startswith("PANEL:"), test


if __name__ == "__main__":
    # CI's guard loop runs `python3 <file>`: run every test_* function and
    # fail loudly (see test_worst_first_is_worst.py).
    failed = 0
    for _name, _fn in sorted(globals().items()):
        if _name.startswith("test_") and callable(_fn):
            try:
                _fn()
                print(f"ok {_name}")
            except AssertionError:
                import traceback
                traceback.print_exc()
                print(f"FAIL {_name}")
                failed = 1
    raise SystemExit(failed)
