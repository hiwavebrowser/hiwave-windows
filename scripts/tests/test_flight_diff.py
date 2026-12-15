"""
test_flight_diff.py: tools/flight/diff.py names the first event where two FLIGHT-RECORDER dumps part.

The fixture is two real dumps from the engine (rustkit-engine's flight_recorder_tests, rewritten
with FLIGHT_WRITE_FIXTURE=1): the same page twice, with its two timers' delays swapped (A: 30 and 60 ms,
B: 60 and 30), so the runs part where timer 1 is set, and A fires timer 1 then 2 while B fires 2 then 1. Run as `python3 scripts/tests/test_flight_diff.py`.
"""

import importlib.util
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
DIFF = ROOT / "tools" / "flight" / "diff.py"
FIXTURES = ROOT / "tools" / "flight" / "fixtures"


def load_diff():
    spec = importlib.util.spec_from_file_location("flight_diff", DIFF)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def event(seq, kind, a=0, b=0, detail="", thread="page", virtual_us=-1, wall_ns=None):
    return {"seq": seq, "thread": thread, "wall_ns": seq * 1000 if wall_ns is None else wall_ns,
            "virtual_us": virtual_us, "kind": kind, "a": a, "b": b, "detail": detail}


def write(events, extra=()):
    f = tempfile.NamedTemporaryFile("w", suffix=".jsonl", delete=False)
    for e in list(events) + list(extra):
        f.write(json.dumps(e) + "\n")
    f.close()
    return f.name


class FirstDivergence(unittest.TestCase):
    def setUp(self):
        self.diff = load_diff()

    def test_the_planted_timer_swap_is_the_first_divergence(self):
        a = self.diff.load(FIXTURES / "a.jsonl")
        b = self.diff.load(FIXTURES / "b.jsonl")
        found = self.diff.first_divergence(a, b)
        self.assertIsNotNone(found)
        thread, index, ea, eb = found
        # The plant swaps the delays, so the runs part where timer 1 is set (30 ms vs 60 ms),
        # before either fires; past it, the timers fire in the swapped order.
        self.assertEqual((ea["kind"], ea["a"], ea["b"]), ("timer_scheduled", 1, 30))
        self.assertEqual((eb["kind"], eb["a"], eb["b"]), ("timer_scheduled", 1, 60))
        fired = lambda d: [e["a"] for e in d[thread] if e["kind"] == "timer_fired"]
        self.assertEqual((fired(a), fired(b)), ([1, 2], [2, 1]))
        # Everything before it matched, though the second run's seq numbers and wall times differ.
        self.assertEqual([self.diff.key(e) for e in a[thread][:index]], [self.diff.key(e) for e in b[thread][:index]])

    def test_wall_time_and_durations_are_not_compared(self):
        a = [event(0, "relayout_start", 1, 1, "initial_load"), event(1, "relayout_end", 1, 1198)]
        b = [event(7, "relayout_start", 1, 1, "initial_load", wall_ns=9), event(8, "relayout_end", 1, 2210)]
        self.assertIsNone(self.diff.first_divergence(self.diff.load(write(a)), self.diff.load(write(b))))

    def test_a_different_argument_or_virtual_time_is_a_divergence(self):
        a = [event(0, "timer_scheduled", 1, 30, virtual_us=0)]
        for b in ([event(0, "timer_scheduled", 1, 31, virtual_us=0)], [event(0, "timer_scheduled", 1, 30, virtual_us=5)]):
            self.assertIsNotNone(self.diff.first_divergence(self.diff.load(write(a)), self.diff.load(write(b))))

    def test_threads_align_by_name_and_a_missing_tail_is_a_divergence(self):
        a = [event(0, "turn_start", thread="page"), event(1, "mark", thread="ThreadId(7)"), event(2, "turn_end", thread="page")]
        b = [event(0, "mark", thread="ThreadId(3)"), event(1, "turn_start", thread="page")]
        thread, index, ea, eb = self.diff.first_divergence(self.diff.load(write(a)), self.diff.load(write(b)))
        self.assertEqual((thread, index, ea["kind"], eb), ("page", 1, "turn_end", None))

    def test_the_command_line_names_the_divergence_and_exits_one(self):
        out = subprocess.run([sys.executable, str(DIFF), str(FIXTURES / "a.jsonl"), str(FIXTURES / "b.jsonl")],
                             capture_output=True, text=True, encoding="utf-8")
        self.assertEqual(out.returncode, 1, out.stderr)
        self.assertIn("first divergence", out.stdout)
        self.assertIn("A ->    timer_scheduled a=1 b=30", out.stdout)
        self.assertIn("B ->    timer_scheduled a=1 b=60", out.stdout)
        same = subprocess.run([sys.executable, str(DIFF), str(FIXTURES / "a.jsonl"), str(FIXTURES / "a.jsonl")],
                              capture_output=True, text=True, encoding="utf-8")
        self.assertEqual(same.returncode, 0, same.stdout + same.stderr)

    def test_dropped_lines_are_reported_not_compared(self):
        a = [event(0, "mark")]
        path = write(a, [{"dropped": 5, "thread": "page"}])
        dump = self.diff.load(path)
        self.assertEqual(len(dump["page"]), 1)
        self.assertEqual(self.diff.load_dropped(path), {"page": 5})


if __name__ == "__main__":
    unittest.main()
