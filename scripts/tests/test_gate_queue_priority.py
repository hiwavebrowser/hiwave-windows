#!/usr/bin/env python3
"""GATE-QUEUE-PRIORITY (review/gate redesign, 2026-12-21): the Aftermath serial runner (scripts/gate/aftermath_runner.sh)
starts a routine job (c2x-periodic-*, periodic-*, lb-weekly-*) only when nothing else is queued, and a routine job
that calls gate_yield_point (scripts/gate/routine_yield.sh) between its steps pauses there while the runner runs the
gate jobs queued meanwhile. Batch 265 waited an hour behind a c2x-periodic job.

Each case starts the runner with a throwaway queue and reads the order the jobs wrote into one file.

Pure Python standard library only (script-guards CI lane).
Run: python3 scripts/tests/test_gate_queue_priority.py
"""
import os
import shutil
import signal
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

GATE = Path(__file__).resolve().parents[1] / "gate"
RUNNER = GATE / "aftermath_runner.sh"
YIELD = GATE / "routine_yield.sh"


class QueuePriority(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="gate_prio_"))
        self.queue = self.tmp / "state" / "queue"
        (self.queue / "done").mkdir(parents=True)
        self.order = self.tmp / "order.txt"
        env = {k: v for k, v in os.environ.items() if not k.startswith("GATE_")}
        env.update(HOME=str(self.tmp), GATE_STATE_DIR=str(self.tmp / "state"), GATE_LEGACY_QUEUE_LINK="",
                   GATE_BUSY_DIR=str(self.tmp / "share"), AFTERMATH_RUNNER_RESUME_S="1")
        (self.tmp / "share").mkdir()
        self.env = env
        self.p = None

    def tearDown(self):
        if self.p:
            self.p.send_signal(signal.SIGTERM)
            self.p.wait(timeout=10)
        shutil.rmtree(self.tmp, ignore_errors=True)

    def start(self):
        self.p = subprocess.Popen(["bash", str(RUNNER)], env=self.env, cwd=str(self.tmp),
                                  stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def queue_job(self, name, body, mtime=None):
        tmp = self.queue / (name + ".cmd.tmp")
        tmp.write_text(body, encoding="utf-8")
        os.rename(tmp, self.queue / (name + ".cmd"))
        if mtime is not None:
            os.utime(self.queue / (name + ".cmd"), (mtime, mtime))

    def mark(self, what):
        return 'echo %s >> "%s"\n' % (what, self.order)

    def wait_done(self, *names, timeout=60):
        deadline = time.time() + timeout
        while time.time() < deadline:
            if all((self.queue / "done" / (n + ".cmd")).exists() for n in names):
                return
            time.sleep(0.2)
        self.fail("not done: %s; runner.log:\n%s" % (names, (self.queue / "runner.log").read_text(encoding="utf-8")))

    def lines(self):
        return self.order.read_text(encoding="utf-8").split()

    def test_a_gate_job_queued_after_a_routine_job_runs_first(self):
        now = time.time()
        self.queue_job("c2x-periodic-1", self.mark("routine"), mtime=now - 60)
        self.queue_job("a-gate1", self.mark("gate"), mtime=now)
        self.start()
        self.wait_done("c2x-periodic-1", "a-gate1")
        self.assertEqual(self.lines(), ["gate", "routine"])

    def test_two_plain_jobs_still_run_oldest_first(self):
        now = time.time()
        self.queue_job("x-two", self.mark("two"), mtime=now)
        self.queue_job("x-one", self.mark("one"), mtime=now - 60)
        self.start()
        self.wait_done("x-one", "x-two")
        self.assertEqual(self.lines(), ["one", "two"])

    def test_a_routine_job_yields_between_steps_to_a_gate_job_queued_meanwhile(self):
        started = self.tmp / "routine-started"
        body = '. "%s"\n%s: > "%s"\nwhile [ ! -e "%s" ]; do sleep 0.2; done\ngate_yield_point\n%s' % (
            YIELD, self.mark("step1"), started, self.queue / "yield", self.mark("step2"))
        self.queue_job("periodic-2026-12-21-02", body)
        self.start()
        deadline = time.time() + 30
        while not started.exists() and time.time() < deadline:
            time.sleep(0.2)
        self.assertTrue(started.exists(), "the routine job never started")
        self.queue_job("a-gate2", self.mark("gate"))
        self.wait_done("periodic-2026-12-21-02", "a-gate2")
        self.assertEqual(self.lines(), ["step1", "gate", "step2"])
        self.assertIn("EXIT 0", (self.queue / "done" / "periodic-2026-12-21-02.log").read_text(encoding="utf-8"))
        log = (self.queue / "runner.log").read_text(encoding="utf-8")
        self.assertIn("routine periodic-2026-12-21-02 paused", log)
        self.assertFalse((self.queue / "yield").exists())

    def test_a_routine_job_queued_past_the_age_cap_runs_before_a_newer_gate_job(self):
        now = time.time()
        self.queue_job("c2x-periodic-1", self.mark("routine"), mtime=now - 5 * 3600)
        self.queue_job("a-gate1", self.mark("gate"), mtime=now - 60)
        self.start()
        self.wait_done("c2x-periodic-1", "a-gate1")
        self.assertEqual(self.lines(), ["routine", "gate"])

    def test_a_file_in_the_cwd_named_like_a_pattern_does_not_change_the_classes(self):
        (self.tmp / "c2x-periodic-77").write_text("", encoding="utf-8")
        now = time.time()
        self.queue_job("c2x-periodic-1", self.mark("routine"), mtime=now - 60)
        self.queue_job("a-gate1", self.mark("gate"), mtime=now)
        self.start()
        self.wait_done("c2x-periodic-1", "a-gate1")
        self.assertEqual(self.lines(), ["gate", "routine"])

    def test_a_name_that_only_starts_like_a_routine_job_is_not_routine(self):
        now = time.time()
        self.queue_job("periodic-probe", self.mark("probe"), mtime=now - 60)   # not periodic-<date>
        self.queue_job("a-gate1", self.mark("gate"), mtime=now)
        self.start()
        self.wait_done("periodic-probe", "a-gate1")
        self.assertEqual(self.lines(), ["probe", "gate"])

    def test_stopping_the_runner_stops_the_routine_jobs_children(self):
        pidf = self.tmp / "child.pid"
        self.queue_job("c2x-periodic-1", 'sleep 300 & echo $! > "%s"; wait\n' % pidf)
        self.start()
        deadline = time.time() + 30
        while not pidf.exists() and time.time() < deadline:
            time.sleep(0.2)
        child = int(pidf.read_text(encoding="utf-8"))
        self.p.send_signal(signal.SIGTERM)
        self.p.wait(timeout=10)
        self.p = None
        deadline = time.time() + 10
        alive = True
        while alive and time.time() < deadline:
            try:
                os.kill(child, 0)
                time.sleep(0.2)
            except OSError:
                alive = False
        self.assertFalse(alive, "the routine job's child outlived the runner's stop")

    def test_a_routine_job_holding_gate_busy_releases_it_for_the_pause_and_takes_it_again(self):
        share, started = self.tmp / "share", self.tmp / "routine-started"
        stubs = ('gate_busy_end() { rm -f "%s/gate.busy"; }\n'
                 'gate_busy() { echo "$1 since now pid $$" > "%s/gate.busy"; }\n') % (share, share)
        body = ('. "%s"\n%sgate_busy periodic\n: > "%s"\nwhile [ ! -e "%s" ]; do sleep 0.2; done\ngate_yield_point\n%s'
                'grep -q " pid $$$" "%s/gate.busy" && %s') % (
            YIELD, stubs, started, self.queue / "yield", self.mark("step2"), share, self.mark("retaken"))
        self.queue_job("periodic-2026-12-21-02", body)
        gate = 'if [ -e "%s/gate.busy" ]; then echo held; else echo free; fi >> "%s"\n' % (share, self.order)
        self.start()
        deadline = time.time() + 30
        while not started.exists() and time.time() < deadline:
            time.sleep(0.2)
        self.queue_job("a-gate2", gate)
        self.wait_done("periodic-2026-12-21-02", "a-gate2")
        self.assertEqual(self.lines(), ["free", "step2", "retaken"])

    def test_a_yield_point_with_no_runner_asking_returns_at_once(self):
        r = subprocess.run(["bash", "-c", '. "%s"; gate_yield_point; echo ok' % YIELD], env=self.env,
                           capture_output=True, text=True, timeout=10, encoding="utf-8")
        self.assertEqual(r.stdout.strip(), "ok")


if __name__ == "__main__":
    unittest.main()
