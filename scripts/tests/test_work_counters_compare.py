"""
test_work_counters_compare.py: tools/work_counters/compare.py, the counter gate (report-first, P5).

It compares a base and a candidate counter set (tools/work_counters/run_set.py) from the same
machine and flags, per input and counter:
- bytecode_ops and the allocation counters above +0.5%;
- gc_final_live_bytes and gc_peak_survivor_bytes above +5% and +1 MB;
- the style, layout and display-list counters above +1%;
the same moves downward as improvements; a missing input or counter; and, report-only, a peak RSS
25% and 64 MB above the base. Its exit code is 0 with flags (report only, until the acceptance
replay); it refuses (exit 2) sets from two machines, or without a hw_id.

The fixture pair (tools/work_counters/fixtures/) moves some counters over their thresholds and
others just under. Run as `python3 scripts/tests/test_work_counters_compare.py` (the script
guards, gate stage 3).
"""

import copy
import importlib.util
import json
import pathlib
import subprocess
import sys
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
COMPARE = ROOT / "tools" / "work_counters" / "compare.py"
FIXTURES = ROOT / "tools" / "work_counters" / "fixtures"


def load_compare():
    spec = importlib.util.spec_from_file_location("work_counters_compare", COMPARE)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def fixture(name):
    return json.loads((FIXTURES / name).read_text(encoding="utf-8"))


def write(doc):
    f = tempfile.NamedTemporaryFile("w", suffix=".json", delete=False)
    json.dump(doc, f)
    f.close()
    return f.name


def run_cli(*args):
    return subprocess.run([sys.executable, str(COMPARE), *args], capture_output=True, text=True, encoding="utf-8")


class CompareTests(unittest.TestCase):
    def setUp(self):
        self.compare = load_compare()
        self.base, self.cand = fixture("base.json"), fixture("cand.json")
        self.report = self.compare.compare(self.base, self.cand)

    def kinds(self, kind):
        return {(f["input"], f["counter"]) for f in self.report["flags"] if f["kind"] == kind}

    def test_counters_over_their_threshold_are_flagged_and_those_under_are_not(self):
        self.assertEqual(self.kinds("regression"), {
            ("campaign/settings", "elements_restyled"),        # +1.46% > 1%
            ("jsbench/ic-site-retention", "gc_final_live_bytes"),  # +7.3 MB, > 5% and > 1 MB
            ("jsbench/ic-site-retention", "gc_allocations"),   # +0.6% > 0.5%
            ("jsbench/ic-site-retention", "load_bytecode_ops"),  # the load's ops, +0.96%
            ("frame-churn", "bytecode_ops"),                   # +1.0%
        })
        # Under: settings ops +0.4%, boxes +0.93%, peak survivors +5.0% but +27 kB; gc_collections
        # 1 -> 5 is reported, never flagged.

    def test_a_move_down_past_the_threshold_is_an_improvement(self):
        self.assertEqual(self.kinds("improvement"), {("frame-churn", "gc_final_live_bytes")})

    def test_a_missing_input_is_flagged(self):
        self.assertEqual(self.kinds("missing"), {("campaign/about", "*")})

    def test_peak_rss_is_flagged_at_25_percent_and_64_mb_report_only(self):
        # settings: +33% but +50 MB; churn: +10%; ic: +50% and +100 MB.
        self.assertEqual(self.kinds("rss"), {("jsbench/ic-site-retention", "peak_rss_bytes")})

    def test_every_counter_of_every_input_is_in_the_table(self):
        rows = {(r["input"], r["counter"]) for r in self.report["rows"]}
        self.assertIn(("campaign/settings", "gc_collections"), rows)
        self.assertIn(("frame-churn", "display_items"), rows)
        # The 13 counters and the peak RSS.
        self.assertEqual(len([r for r in rows if r[0] == "campaign/settings"]), 14)

    def test_a_counter_that_was_zero_and_grew_is_flagged(self):
        base = copy.deepcopy(self.base)
        base["inputs"]["campaign/settings"]["counters"]["bytecode_ops"] = 0
        flags = self.compare.compare(base, self.base)["flags"]
        self.assertIn(("campaign/settings", "bytecode_ops", "regression"),
                      {(f["input"], f["counter"], f["kind"]) for f in flags})

    def test_base_against_itself_flags_nothing(self):
        self.assertEqual(self.compare.compare(self.base, copy.deepcopy(self.base))["flags"], [])

    def test_peak_rss_missing_on_one_side_is_flagged(self):
        cand = copy.deepcopy(self.base)
        del cand["inputs"]["frame-churn"]["peak_rss_bytes"]
        flags = self.compare.compare(self.base, cand)["flags"]
        self.assertIn(("frame-churn", "peak_rss_bytes", "missing"),
                      {(f["input"], f["counter"], f["kind"]) for f in flags})

    def test_a_counter_null_on_one_side_is_flagged_and_null_on_both_is_not(self):
        cand = copy.deepcopy(self.base)
        cand["inputs"]["frame-churn"]["counters"]["gc_final_live_bytes"] = None
        flags = self.compare.compare(self.base, cand)["flags"]
        self.assertEqual({(f["input"], f["counter"], f["kind"]) for f in flags},
                         {("frame-churn", "gc_final_live_bytes", "missing")})
        base = copy.deepcopy(cand)
        self.assertEqual(self.compare.compare(base, cand)["flags"], [])

    def test_an_os_change_on_the_same_machine_is_a_warning(self):
        cand = copy.deepcopy(self.base)
        cand["host"]["os"] = "26.0.0"
        report = self.compare.compare(self.base, cand)
        self.assertTrue(any("os" in w for w in report["warnings"]), report["warnings"])
        self.assertEqual(self.compare.compare(self.base, self.base)["warnings"], [])
        p = run_cli(str(FIXTURES / "base.json"), write(cand))
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertIn("warning", p.stdout)

    def test_strict_exits_1_on_a_regression_and_0_without_flags(self):
        p = run_cli("--strict", str(FIXTURES / "base.json"), str(FIXTURES / "cand.json"))
        self.assertEqual(p.returncode, 1, p.stderr)
        p = run_cli("--strict", str(FIXTURES / "base.json"), str(FIXTURES / "base.json"))
        self.assertEqual(p.returncode, 0, p.stderr)

    def test_gc_allocations_is_flagged_but_report_only_under_strict(self):
        # The acceptance replay's Air move (#1558's pair): real, small, and not a reason to block a
        # fix that freed 41 MB. Flagged and ranked; --strict does not fail on it.
        base, cand = copy.deepcopy(self.base), copy.deepcopy(self.base)
        base["inputs"]["jsbench/Air"] = {"status": "ok", "peak_rss_bytes": 147636224,
                                         "counters": {"gc_allocations": 1233104, "bytecode_ops": 1000}}
        cand["inputs"]["jsbench/Air"] = {"status": "ok", "peak_rss_bytes": 147636224,
                                         "counters": {"gc_allocations": 1243168, "bytecode_ops": 1000}}
        flags = self.compare.compare(base, cand)["flags"]
        air = [f for f in flags if f["input"] == "jsbench/Air"]
        self.assertEqual([(f["counter"], f["kind"], f["blocking"]) for f in air],
                         [("gc_allocations", "regression", False)])
        p = run_cli("--strict", write(base), write(cand))
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertIn("gc_allocations", p.stdout)
        self.assertIn("report-only", p.stdout)
        # bytecode_ops past +0.5% still blocks under --strict.
        cand["inputs"]["jsbench/Air"]["counters"]["bytecode_ops"] = 1006
        p = run_cli("--strict", write(base), write(cand))
        self.assertEqual(p.returncode, 1, p.stdout + p.stderr)

    def test_gc_allocated_bytes_is_flagged_but_report_only_under_strict(self):
        # Allocation volume is a symptom; live and survivor bytes are what matter.
        base, cand = copy.deepcopy(self.base), copy.deepcopy(self.base)
        base["inputs"]["jsbench/Air"] = {"status": "ok", "peak_rss_bytes": 147636224,
                                         "counters": {"gc_allocated_bytes": 100000000}}
        cand["inputs"]["jsbench/Air"] = {"status": "ok", "peak_rss_bytes": 147636224,
                                         "counters": {"gc_allocated_bytes": 101000000}}
        air = [f for f in self.compare.compare(base, cand)["flags"] if f["input"] == "jsbench/Air"]
        self.assertEqual([(f["counter"], f["kind"], f["blocking"]) for f in air],
                         [("gc_allocated_bytes", "regression", False)])
        p = run_cli("--strict", write(base), write(cand))
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)

    def strict_on(self, counter, base_value, cand_value):
        """compare --strict's exit code and the flag's `blocking` when only `counter` moves."""
        base, cand = copy.deepcopy(self.base), copy.deepcopy(self.base)
        base["inputs"]["jsbench/Air"] = {"status": "ok", "peak_rss_bytes": 1, "counters": {counter: base_value}}
        cand["inputs"]["jsbench/Air"] = {"status": "ok", "peak_rss_bytes": 1, "counters": {counter: cand_value}}
        air = [f for f in self.compare.compare(base, cand)["flags"] if f["input"] == "jsbench/Air"]
        self.assertEqual([(f["counter"], f["kind"]) for f in air], [(counter, "regression")])
        return run_cli("--strict", write(base), write(cand)).returncode, air[0]["blocking"]

    def test_an_allocation_move_past_10_percent_blocks_under_strict(self):
        # Churn that retains nothing shows only in the allocation counters: a large move blocks.
        self.assertEqual(self.strict_on("gc_allocations", 1233104, 1381077), (1, True))       # +12%
        self.assertEqual(self.strict_on("load_gc_allocations", 1000, 1120), (1, True))
        self.assertEqual(self.strict_on("gc_allocations", 1233104, 1343000), (0, False))      # +8.9%

    def test_allocated_bytes_blocks_past_10_percent_or_past_5_percent_and_10_mb(self):
        self.assertEqual(self.strict_on("gc_allocated_bytes", 100000000, 112000000), (1, True))  # +12%
        self.assertEqual(self.strict_on("gc_allocated_bytes", 200000000, 212000000), (1, True))  # +6%, +12 MB
        self.assertEqual(self.strict_on("gc_allocated_bytes", 100000000, 106000000), (0, False))  # +6%, +6 MB
        self.assertEqual(self.strict_on("gc_allocated_bytes", 10000000, 10900000), (0, False))    # +9%, +0.9 MB

    def test_the_first_line_names_the_mode(self):
        plain = run_cli(str(FIXTURES / "base.json"), str(FIXTURES / "base.json")).stdout.splitlines()[0]
        strict = run_cli("--strict", str(FIXTURES / "base.json"), str(FIXTURES / "base.json")).stdout.splitlines()[0]
        self.assertIn("report only", plain)
        self.assertNotIn("report only", strict)
        self.assertIn("--strict", strict)

    def test_the_cli_reports_and_exits_0_with_flags(self):
        p = run_cli(str(FIXTURES / "base.json"), str(FIXTURES / "cand.json"))
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertIn("regression", p.stdout)
        self.assertIn("frame-churn", p.stdout)
        self.assertIn("report only", p.stdout)

    def test_the_cli_refuses_two_machines(self):
        other = copy.deepcopy(self.cand)
        other["host"]["hw_id"] = "fedcba9876543210"
        p = run_cli(str(FIXTURES / "base.json"), write(other))
        self.assertEqual(p.returncode, 2)
        self.assertIn("same machine", p.stderr)

    def test_the_cli_refuses_a_set_without_a_hw_id(self):
        other = copy.deepcopy(self.cand)
        other["host"]["hw_id"] = None
        p = run_cli(str(FIXTURES / "base.json"), write(other))
        self.assertEqual(p.returncode, 2)
        self.assertIn("hw_id", p.stderr)


RUN_SET = ROOT / "tools" / "work_counters" / "run_set.py"
HOST = ROOT / "tools" / "work_counters" / "host.py"


class HostTests(unittest.TestCase):
    """host.py never writes: with no salt it records no hw_id and makes none."""

    def test_without_a_salt_no_hw_id_is_recorded_and_none_is_made(self):
        spec = importlib.util.spec_from_file_location("work_counters_host", HOST)
        host = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(host)
        with tempfile.TemporaryDirectory() as home:
            host.SALT_FILE = pathlib.Path(home) / ".config" / "hiwave" / "hwid-salt"
            # A stand-in for #1623's tools/stress/run.py, whose host_info() makes the salt when
            # it is missing: host.py must not call it.
            fake = pathlib.Path(home) / "fake_stress_run.py"
            fake.write_text(
                "import pathlib\n"
                "SALT = pathlib.Path(%r)\n"
                "def host_info():\n"
                "    SALT.parent.mkdir(parents=True, exist_ok=True)\n"
                "    SALT.write_text('0' * 64)\n"
                "    return {'hw_id': 'made-a-salt'}\n" % str(host.SALT_FILE), encoding="utf-8")
            host.STRESS_RUN = fake
            info = host.host_info()
            self.assertIsNone(info["hw_id"])
            self.assertIn("no-salt", info.get("hw_id_problem", ""))
            self.assertFalse(host.SALT_FILE.exists())
            self.assertEqual(sorted(p.name for p in pathlib.Path(home).iterdir()), ["fake_stress_run.py"])


class PeakRssTests(unittest.TestCase):
    """run_set.py reads each input's peak resident set from the kernel's rusage for that process."""

    def setUp(self):
        spec = importlib.util.spec_from_file_location("work_counters_run_set", RUN_SET)
        self.run_set = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.run_set)

    def measure(self, megabytes):
        code = "b = bytearray(%d * 1000000); b[::4096] = b'x' * len(b[::4096]); print('{}')" % megabytes
        return self.run_set.run_measured([sys.executable, "-c", code], None, None, 60)

    def test_a_process_that_touches_200_mb_peaks_above_200_mb_and_one_that_does_not_stays_below(self):
        rc, out, big = self.measure(200)
        self.assertEqual((rc, out.strip()), (0, "{}"))
        _, _, small = self.measure(1)
        self.assertGreaterEqual(big, 200 * 1000000)
        self.assertLess(small, 200 * 1000000)

    def test_a_process_past_its_time_limit_is_killed_and_reported(self):
        rc, _, _ = self.run_set.run_measured([sys.executable, "-c", "import time; time.sleep(30)"],
                                             None, None, 0.5)
        self.assertIsNone(rc)


if __name__ == "__main__":
    unittest.main()
