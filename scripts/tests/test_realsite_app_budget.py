#!/usr/bin/env python3
"""RS-PAIR-APP-BUDGET-ARM: the real-site board's app-budget arm.

The board's primary bar is measured at the engine's 5 s script budget, on purpose (a page that needs more
script than that is a slow page; Atlas 2026-12-06). The app gives content views more
(`LIVE_SCRIPT_BUDGET_MS` in crates/hiwave-app/src/webview_rustkit.rs): microsoft.com was blank at 5 s and
whole at the app's budget. With `--app-budget-arm`, a site whose 5 s capture ran a script over budget is
captured again at the app's budget and scored against the same Chrome reference, under `app_budget`.
The primary score is unchanged.

1. The app's budget is read from the app's source, so the two cannot drift.
2. Only a capture that ran a script over budget gets the second capture.
3. The second capture passes --script-budget-ms with the app's budget; the primary capture passes none.
4. The arm is scored like the primary, beside it; the primary points don't change.
5. Without the flag nothing changes.

No browser, no network: captures are stubbed. Run: python3 scripts/tests/test_realsite_app_budget.py
"""
import json
import re
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parent.parent.parent
sys.path.insert(0, str(REPO / "scripts"))

import realsite_board  # noqa: E402

APP_SOURCE = REPO / "crates" / "hiwave-app" / "src" / "webview_rustkit.rs"


def write_ppm(path, w=4, h=4):
    Path(path).write_bytes(b"P6\n%d %d\n255\n" % (w, h) + bytes(3 * w * h))


class Budget(unittest.TestCase):
    def test_the_app_budget_is_read_from_the_apps_source(self):
        m = re.search(r"const LIVE_SCRIPT_BUDGET_MS: u64 = ([0-9_]+);", APP_SOURCE.read_text(encoding="utf-8"))
        self.assertIsNotNone(m, "the constant moved: the board's reader must follow it")
        self.assertEqual(realsite_board.app_budget_ms(), int(m.group(1).replace("_", "")))
        self.assertGreater(realsite_board.app_budget_ms(), 5000, "the arm exists because the app's is larger")

    def test_only_a_capture_with_a_script_over_budget_gets_the_arm(self):
        self.assertTrue(realsite_board.ran_over_budget({"script_stats": {"over_budget": 133}}))
        self.assertFalse(realsite_board.ran_over_budget({"script_stats": {"over_budget": 0}}))
        self.assertFalse(realsite_board.ran_over_budget({"script_stats": None}))
        self.assertFalse(realsite_board.ran_over_budget({}))
        self.assertFalse(realsite_board.ran_over_budget(None))


def stubs(over_budget, captures, blank_at_5s=False):
    """Stubbed chrome / parity-capture: the 5 s capture reports `over_budget`; the app-budget one none."""
    def fake_chrome(url, png, text_json, width, height, env, har_path=None):
        Path(png).write_bytes(b"png")
        Path(text_json).write_text(json.dumps({"url": url, "text": "hello world"}), encoding="utf-8")
        return {"status": "ok", "http_status": 200, "final_url": url}

    def fake_run_json(cmd, timeout, env=None):
        captures.append(cmd)
        write_ppm(cmd[cmd.index("--dump-frame") + 1])
        Path(cmd[cmd.index("--dump-display-list") + 1]).write_text("[]", encoding="utf-8")
        if "--dump-har" in cmd:
            Path(cmd[cmd.index("--dump-har") + 1]).write_text(json.dumps({"log": {"entries": []}}), encoding="utf-8")
        app = "--script-budget-ms" in cmd
        return {"status": "ok", "script_stats": {"over_budget": 0 if app else over_budget}}, None, 0

    def fraction(path):
        if str(path).endswith(".png"):  # Chrome's own frame of the site (the LOADS blank rule)
            return 0.5
        return 0.001 if (blank_at_5s and "app-budget" not in str(path)) else 0.5

    return [
        mock.patch.object(realsite_board, "chrome_capture", side_effect=fake_chrome),
        mock.patch.object(realsite_board, "run_json", side_effect=fake_run_json),
        mock.patch.object(realsite_board, "pixel_diff", return_value={"diffPercent": 1.0}),
        mock.patch.object(realsite_board, "non_background_fraction", side_effect=fraction),
        mock.patch.object(realsite_board, "probe_access",
                          return_value={"status": 200, "vendor": None, "blocked": False}),
        mock.patch.object(realsite_board, "rustkit_viewport_text", return_value="hello world"),
        mock.patch.dict("os.environ", {"REALSITE_ARCHIVE_INPUTS": "0"}),
    ]


def score(over_budget, app_budget, blank_at_5s=False):
    captures = []
    with tempfile.TemporaryDirectory() as td:
        patches = stubs(over_budget, captures, blank_at_5s)
        for p in patches:
            p.start()
        try:
            rec = realsite_board.score_site({"id": "s", "url": "https://a.test/"}, "parity-capture",
                                            Path(td), 4, 4, {}, app_budget=app_budget)
        finally:
            for p in reversed(patches):
                p.stop()
    return rec, captures


class Arm(unittest.TestCase):
    def test_an_over_budget_site_is_captured_again_at_the_apps_budget(self):
        rec, captures = score(133, 15000)
        self.assertEqual(len(captures), 2)
        self.assertNotIn("--script-budget-ms", captures[0], "the primary capture keeps the engine's 5 s")
        self.assertEqual(captures[1][captures[1].index("--script-budget-ms") + 1], "15000")
        self.assertIn("app-budget", captures[1][captures[1].index("--dump-frame") + 1], "its own files")
        # The app stops a script still running at its budget (interrupt_scripts_at_budget(true)); the
        # arm must too, or it is more generous than what a user sees. The primary capture doesn't.
        self.assertIn("--interrupt-scripts", captures[1])
        self.assertNotIn("--interrupt-scripts", captures[0])
        arm = rec["app_budget"]
        self.assertEqual(arm["budget_ms"], 15000)
        for check in ("loads", "readable", "looks_right"):
            self.assertIn("pass", arm[check])
        self.assertEqual(arm["points"], 3)

    def test_the_primary_score_is_the_5s_one(self):
        # microsoft's shape: blank at 5 s, the whole page at the app's budget.
        rec, _ = score(133, 15000, blank_at_5s=True)
        self.assertFalse(rec["loads"]["pass"])
        self.assertEqual(rec["points"], 0, "the primary bar is the 5 s capture's")
        self.assertTrue(rec["app_budget"]["loads"]["pass"])
        self.assertEqual(rec["app_budget"]["points"], 3)

    def test_no_script_over_budget_no_arm(self):
        rec, captures = score(0, 15000)
        self.assertEqual(len(captures), 1)
        self.assertNotIn("app_budget", rec)

    def test_without_the_flag_nothing_changes(self):
        rec, captures = score(133, None)
        self.assertEqual(len(captures), 1)
        self.assertNotIn("app_budget", rec)

    def test_the_flag_is_checked_against_the_binary_when_the_arm_is_on(self):
        self.assertIn("--script-budget-ms", realsite_board.capture_flags(False, app_budget=True))
        self.assertNotIn("--script-budget-ms", realsite_board.capture_flags(False))
        self.assertIn("--interrupt-scripts", realsite_board.capture_flags(False, app_budget=True))
        self.assertNotIn("--interrupt-scripts", realsite_board.capture_flags(False))

    def test_the_app_stops_a_running_script_at_its_budget(self):
        # Why the arm passes --interrupt-scripts: the app's content engine is built with it. If the app
        # stops doing so, the arm must follow.
        self.assertIn(".interrupt_scripts_at_budget(true)", APP_SOURCE.read_text(encoding="utf-8"))



class Main(unittest.TestCase):
    """The board stops before any capture when the arm is on and the app's budget can't be read: no
    silent fallback to the engine's 5 s (Prometheus's R1 nit on #1712)."""

    def run_main(self, source_text, flag=True):
        with tempfile.TemporaryDirectory() as td:
            src = Path(td) / "webview_rustkit.rs"
            if source_text is not None:
                src.write_text(source_text, encoding="utf-8")
            argv = ["realsite_board.py", "--out", td] + (["--app-budget-arm"] if flag else [])
            with mock.patch.object(sys, "argv", argv), \
                    mock.patch.object(realsite_board, "APP_BUDGET_SOURCE", src), \
                    mock.patch.object(realsite_board, "score_site") as scored, \
                    mock.patch.object(realsite_board, "OracleSession") as oracle, \
                    mock.patch.dict("os.environ", {"PARITY_CHROME_PATH": str(Path(td) / "no-chrome")}):
                with self.assertRaises(SystemExit) as cm:
                    realsite_board.main()
            self.assertFalse(scored.called, "no site is scored")
            self.assertFalse(oracle.called, "no oracle is started")
            return str(cm.exception.code)

    def test_a_renamed_constant_is_instrument_broken(self):
        msg = self.run_main("const LIVE_SCRIPT_BUDGET: u64 = 15_000;\n")
        self.assertIn("INSTRUMENT BROKEN", msg)
        self.assertIn("app-budget arm: LIVE_SCRIPT_BUDGET_MS not found", msg)

    def test_a_missing_source_is_instrument_broken(self):
        msg = self.run_main(None)
        self.assertIn("INSTRUMENT BROKEN", msg)
        self.assertIn("app-budget arm:", msg)

    def test_without_the_flag_the_source_is_not_read(self):
        # Falsifier for the two above: the same broken source, no flag, and the only problems are the
        # environment's (no Chrome here), not the arm's.
        msg = self.run_main(None, flag=False)
        self.assertIn("INSTRUMENT BROKEN", msg)
        self.assertNotIn("app-budget arm", msg)


if __name__ == "__main__":
    unittest.main()
