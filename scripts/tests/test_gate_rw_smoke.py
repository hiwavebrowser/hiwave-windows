#!/usr/bin/env python3
"""The real-window SMOKE set in the gate tool (rw_set = "smoke"): one pass of scripts/gate/rw_smoke.txt, handed to
the driver through HIWAVE_RW_CHECKS; a smoke pass is valid with every smoke check present and nothing NOT RUN.

Pure Python standard library only (script-guards CI lane). Run: python3 scripts/tests/test_gate_rw_smoke.py
"""
import os
import sys
import unittest
from pathlib import Path

GATE = Path(__file__).resolve().parents[1] / "gate"
sys.path.insert(0, str(GATE))
sys.path.insert(0, str(GATE.parents[1] / "tools" / "real_window"))
import config  # noqa: E402
import driver  # noqa: E402
import stages  # noqa: E402

SEAT = {"display_asleep": False, "screen_locked": False}


def batch(extra=""):
    return config.parse('number = 1\nbase = "%s"\nbase_tree = "%s"\nworktree = "/x"\n%s\n[[member]]\npr = 1\nhead = "%s"\n'
                        % ("a" * 40, "b" * 40, extra, "c" * 40))


class Smoke(unittest.TestCase):
    def test_the_smoke_set_is_known_to_the_driver(self):
        smoke = stages.rw_smoke_checks()
        self.assertGreaterEqual(len(smoke), 8)
        self.assertEqual([c for c in smoke if c not in driver.Driver.CHECKS], [])

    def test_rw_set_parses_and_defaults_to_full(self):
        self.assertEqual(batch().rw_set, "full")
        self.assertEqual(batch('rw_set = "smoke"').rw_set, "smoke")
        with self.assertRaises(config.ConfigError):
            batch('rw_set = "some"')

    def test_smoke_validity_wants_every_smoke_check_and_nothing_not_run(self):
        b = batch('rw_set = "smoke"')
        all_ran = {"seat": SEAT, "tally": {"PASS": 80, "FAIL": 1},
                   "assertions": [{"check": c, "status": "PASS"} for c in stages.rw_smoke_checks()]}
        self.assertEqual(stages.rw_invalid(b, all_ran), "")
        short = dict(all_ran, assertions=all_ran["assertions"][1:])
        self.assertIn("smoke checks missing", stages.rw_invalid(b, short))
        self.assertIn("NOT RUN", stages.rw_invalid(b, dict(all_ran, tally={"PASS": 79, "NOT RUN": 1})))
        self.assertIn("display", stages.rw_invalid(b, dict(all_ran, seat={"display_asleep": True})))

    def test_full_validity_still_counts_every_assertion(self):
        b = batch()
        self.assertEqual(stages.rw_invalid(b, {"seat": SEAT, "tally": {"PASS": 572, "FAIL": 1}}), "")
        self.assertIn("!= 573", stages.rw_invalid(b, {"seat": SEAT, "tally": {"PASS": 80}}))

    def test_the_stage_hands_the_smoke_set_to_the_driver_and_runs_one_pass(self):
        calls = []

        class Ctx:
            def __init__(self, b):
                self.batch, self.notes = b, []

            def note(self, m):
                self.notes.append(m)

            def log(self, m, stamp=True):
                self.notes.append(m)
        orig = stages.rw_pass
        stages.rw_pass = lambda ctx, k: calls.append((k, os.environ.get("HIWAVE_RW_CHECKS"))) or "ok"
        try:
            self.assertTrue(stages.stage_realwindow(Ctx(batch('rw_set = "smoke"'))))
            self.assertEqual(calls, [(1, ",".join(stages.rw_smoke_checks()))])
            calls.clear()
            self.assertTrue(stages.stage_realwindow(Ctx(batch())))
            self.assertEqual(calls, [(1, None), (2, None)])
        finally:
            stages.rw_pass = orig
            os.environ.pop("HIWAVE_RW_CHECKS", None)


if __name__ == "__main__":
    unittest.main()
