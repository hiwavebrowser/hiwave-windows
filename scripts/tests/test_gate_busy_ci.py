#!/usr/bin/env python3
"""CI-OVERLAP-DETECT, the gate side: scripts/gate/gate_busy.sh (sourced by every timed job on Aftermath) reads the
CI runners' job records over each timed run's window with tools/stress/ci_windows.py when the run's watch stops.

- A CI job in the window, or a check that could not be made (the checker missing, or its exit 2), goes into the
  run's flag file, so the run is set aside: "CI NOT CHECKED" is never judged by the 5 s samples alone (R2 on #2002).
- Each not-checked run is also logged ($GATE_CI_UNCHECKED_LOG), and `gate_ci_unchecked_summary <since>` prints how
  many there were, for the gate's summary: a setting that makes every run "not checked" (a removed runner still
  named, a glob that stops matching, a stray bad record, unreadable records) is seen the same day (R1 on #2002).
- The host's own values (which folders, which account) come from a host-local file ($GATE_BUSY_ENV), never from
  the repo, so the script itself names no machine or account.

Pure Python standard library plus bash (script-guards CI lane).
Run: python3 scripts/tests/test_gate_busy_ci.py
"""
import os
import re
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
GATE_BUSY = ROOT / "scripts" / "gate" / "gate_busy.sh"
CHECKER = ROOT / "tools" / "stress" / "ci_windows.py"


def runner_diag(root, start=None, end=None):
    """A runner's `_diag` with its listener log, and one job record from start to end if given (epoch seconds)."""
    diag = Path(root) / "actions-runner-3" / "_diag"
    diag.mkdir(parents=True, exist_ok=True)
    (diag / "Runner_20251217-000000-utc.log").write_text("listener\n", encoding="utf-8")
    if start is not None:
        rec = diag / ("Worker_%s-utc.log" % time.strftime("%Y%m%d-%H%M%S", time.gmtime(start)))
        rec.write_text("[x INFO Worker] Job completed.\n", encoding="utf-8")
        os.utime(rec, (end, end))
    return diag


class GateBusyCiRecords(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)
        self.flag = self.dir / "run.ci"
        self.log = self.dir / "ci-not-checked.log"
        self.envfile = self.dir / "gate_busy.env"
        self.envfile.write_text("", encoding="utf-8")

    def tearDown(self):
        self.tmp.cleanup()

    def stop(self, diag=None, checker=CHECKER, t0=None, extra=""):
        """Source gate_busy.sh, then do what a timed job's watch stop does over [t0, now]."""
        env = {k: v for k, v in os.environ.items() if k != "HIWAVE_CI_DIAG"}
        env.update(GATE_BUSY_ENV=str(self.envfile), GATE_BUSY_DIR=str(self.dir / "markers"),
                   GATE_CI_WINDOWS=str(checker), GATE_CI_UNCHECKED_LOG=str(self.log), HOME=str(self.dir))
        if diag is not None:
            env["HIWAVE_CI_DIAG"] = str(diag)
        t0 = int(time.time()) - 5 if t0 is None else t0
        script = ('. "%s" >/dev/null 2>&1; GATE_BUSY_FLAG="%s"; GATE_BUSY_T0=%d; GATE_BUSY_WHAT="b9 sp-head-1"; '
                  'gate_busy_watch_stop; echo "rc=$?"; %s' % (GATE_BUSY, self.flag, t0, extra))
        return subprocess.run(["bash", "-c", script], env=env, capture_output=True, text=True, timeout=60, encoding="utf-8")

    def test_a_ci_job_in_the_window_sets_the_run_aside(self):
        now = int(time.time())
        p = self.stop(runner_diag(self.dir, now - 40, now - 2), t0=now - 50)
        self.assertIn("rc=1", p.stdout, p.stderr)
        self.assertIn("CI job on actions-runner-3", self.flag.read_text(encoding="utf-8"))
        self.assertFalse(self.log.exists())

    def test_a_short_ci_job_the_sampler_saw_keeps_the_run(self):
        # NIGHTLY-CONTAM-MIN: a job under the checker's MIN_OVERLAP_S (30 s) does not set the run aside, though the
        # 5 s sampler caught its process; the runners' records are what says how long it ran. A build or app
        # outside the caller, seen by the sampler, still does.
        now = int(time.time())
        self.flag.write_text("[00:00:01] CI: ci.busy.1.f1 \n", encoding="utf-8")
        p = self.stop(runner_diag(self.dir, now - 4, now - 2), t0=now - 50)
        self.assertIn("rc=0", p.stdout, p.stderr)
        self.assertFalse(self.flag.exists())
        self.flag.write_text("[00:00:01] CI: ci.busy.1.f1 \n[00:00:06] 4242 cargo build --release\n", encoding="utf-8")
        p = self.stop(runner_diag(self.dir, now - 4, now - 2), t0=now - 50)
        self.assertIn("rc=1", p.stdout, p.stderr)
        self.assertEqual(self.flag.read_text(encoding="utf-8"), "[00:00:06] 4242 cargo build --release\n")

    def test_a_clean_window_keeps_the_run(self):
        p = self.stop(runner_diag(self.dir))
        self.assertIn("rc=0", p.stdout, p.stderr)
        self.assertFalse(self.flag.exists())

    def test_records_that_cannot_be_read_set_the_run_aside_and_are_logged(self):
        p = self.stop(None)  # HIWAVE_CI_DIAG unset: the checker exits 2
        self.assertIn("rc=1", p.stdout, p.stderr)
        self.assertIn("CI NOT CHECKED (exit 2)", self.flag.read_text(encoding="utf-8"))
        self.assertIn("b9 sp-head-1", self.log.read_text(encoding="utf-8"))

    def test_a_missing_checker_sets_the_run_aside_and_is_logged(self):
        p = self.stop(runner_diag(self.dir), checker=self.dir / "nope.py")
        self.assertIn("rc=1", p.stdout, p.stderr)
        self.assertIn("CI NOT CHECKED", self.flag.read_text(encoding="utf-8"))
        self.assertEqual(len(self.log.read_text(encoding="utf-8").splitlines()), 1)

    def test_the_summary_counts_the_runs_not_checked_since_a_time(self):
        since = int(time.time()) - 60
        self.log.write_text("%d old-run reason\n" % (since - 100), encoding="utf-8")
        p = self.stop(None, extra="gate_ci_unchecked_summary %d" % since)
        self.assertRegex(p.stdout, r"CI NOT CHECKED: 1 timed run since ")
        p = self.stop(runner_diag(self.dir), extra="gate_ci_unchecked_summary %d" % (int(time.time()) + 5))
        self.assertIn("CI: every timed run since", p.stdout)

    def test_host_values_come_from_the_host_local_file(self):
        diag = runner_diag(self.dir)
        self.envfile.write_text('HIWAVE_CI_DIAG="%s"\nGATE_BUSY_CI_USER=nobody-here\n' % diag, encoding="utf-8")
        p = self.stop(None, extra='echo "diag=$HIWAVE_CI_DIAG user=$GATE_BUSY_CI_USER"')
        self.assertIn("rc=0", p.stdout, p.stderr)
        self.assertIn("diag=%s user=nobody-here" % diag, p.stdout)

    def test_the_script_names_no_account_or_home_folder(self):
        text = GATE_BUSY.read_text(encoding="utf-8")
        self.assertEqual(re.findall(r"/Users/(?!Shared\b)\w+", text), [])
        self.assertNotIn("-u \"${GATE_BUSY_CI_USER:-", text)


if __name__ == "__main__":
    unittest.main()
