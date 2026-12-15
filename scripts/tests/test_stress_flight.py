"""
test_stress_flight.py: tools/stress/run.py records the FLIGHT-RECORDER timeline of a headless run.

FLIGHT-RECORDER follow-up (Atlas, 2026-11-29): with HIWAVE_FLIGHT_RECORDER=1 a hiwave-headless
run passes parity-capture `--flight-log <work>/flight.jsonl`, and the run's record carries a
`flight` summary (events by kind, dropped, the dump's path); the gate read it from app.log by hand.
Without the switch nothing changes. Run as `python3 scripts/tests/test_stress_flight.py` (CI's
script-guards job runs every scripts/tests/test_*.py; nothing in CI runs tools/stress/tests/).
"""

import importlib.util
import json
import pathlib
import shutil
import sys
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
RUN = ROOT / "tools" / "stress" / "run.py"


def load_run():
    if str(RUN.parent) not in sys.path:
        sys.path.insert(0, str(RUN.parent))
    spec = importlib.util.spec_from_file_location("stress_run", RUN)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class FlightLog(unittest.TestCase):
    def setUp(self):
        self.run = load_run()
        self.work = pathlib.Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.work, True)

    def argv(self, flight):
        return self.run.headless_argv("parity-capture", "http://127.0.0.1:1/", self.work, 10, None, flight=flight)

    def test_the_flag_is_passed_only_while_recording(self):
        on = self.argv(True)
        self.assertIn("--flight-log", on)
        self.assertEqual(on[on.index("--flight-log") + 1], str(self.work / "flight.jsonl"))
        self.assertNotIn("--flight-log", self.argv(False))

    def test_the_switch_is_read_from_the_engine_environment(self):
        self.assertTrue(self.run.flight_on({"HIWAVE_FLIGHT_RECORDER": "1"}))
        for env in ({}, {"HIWAVE_FLIGHT_RECORDER": "0"}, {"HIWAVE_FLIGHT_RECORDER": "yes"}):
            self.assertFalse(self.run.flight_on(env))

    def test_the_record_summarises_the_dump(self):
        lines = [
            {"seq": 0, "thread": "page", "wall_ns": 1, "virtual_us": -1, "kind": "relayout_start", "a": 1, "b": 1, "detail": "initial_load"},
            {"seq": 1, "thread": "page", "wall_ns": 2, "virtual_us": -1, "kind": "relayout_end", "a": 1, "b": 900, "detail": ""},
            {"seq": 2, "thread": "page", "wall_ns": 3, "virtual_us": 0, "kind": "timer_fired", "a": 4, "b": 0, "detail": "script"},
            {"seq": 3, "thread": "worker", "wall_ns": 4, "virtual_us": 0, "kind": "timer_fired", "a": 5, "b": 0, "detail": "script"},
            {"dropped": 7, "thread": "page"},
        ]
        (self.work / "flight.jsonl").write_text("".join(json.dumps(l) + "\n" for l in lines), encoding="utf-8")
        summary = self.run.flight_summary(self.work / "flight.jsonl")
        self.assertEqual(summary["events"], 4)
        self.assertEqual(summary["by_kind"], {"relayout_end": 1, "relayout_start": 1, "timer_fired": 2})
        self.assertEqual(summary["dropped"], 7)
        self.assertEqual(summary["threads"], ["page", "worker"])
        self.assertEqual(summary["path"], "flight.jsonl")

    def test_a_line_that_is_not_an_event_is_skipped(self):
        (self.work / "flight.jsonl").write_text('3\n[1, 2]\n{"seq": 0, "thread": "page", "kind": "mark"}\n', encoding="utf-8")
        self.assertEqual(self.run.flight_summary(self.work / "flight.jsonl")["by_kind"], {"mark": 1})

    def test_the_dump_outlives_the_work_directory(self):
        # Prometheus R1 HOLD: the dump was written into the work directory, which the run
        # deletes, and the files it kept did not include it, even with --keep.
        out = pathlib.Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, out, True)
        for f in ("app.log", "events.jsonl", "flight.jsonl"):
            (self.work / f).write_text(f, encoding="utf-8")
        self.assertEqual(self.run.keep_work(self.work, out, "run1", keep=False), ["flight.jsonl"])
        self.assertEqual((out / "run1.work" / "flight.jsonl").read_text(encoding="utf-8"), "flight.jsonl")
        self.assertFalse((out / "run1.work" / "app.log").exists())
        kept = self.run.keep_work(self.work, out, "run2", keep=True)
        self.assertEqual(kept, ["app.log", "events.jsonl", "flight.jsonl"])
        # With no dump and no --keep, nothing is kept (as before).
        (self.work / "flight.jsonl").unlink()
        self.assertEqual(self.run.keep_work(self.work, out, "run3", keep=False), [])
        self.assertFalse((out / "run3.work").exists())

    def test_no_dump_is_no_summary(self):
        self.assertIsNone(self.run.flight_summary(self.work / "flight.jsonl"))


if __name__ == "__main__":
    unittest.main()
