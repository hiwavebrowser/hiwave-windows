#!/usr/bin/env python3
"""scripts/gate/smoke_poll.py: the pre-merge smoke's per-PR trigger (one poll per launchd run).

It queues one smoke lane job per new head of an open, non-draft, same-repository PR with no `aftermath-smoke`
status, newest first, up to the cap; a newer head replaces its PR's job still waiting in the queue. Also: smoke.py
--remove-after deletes a run's own checkout, target and tool copy after its last phase.

Pure Python standard library plus bash (script-guards CI lane).
Run: python3 scripts/tests/test_gate_smoke_poll.py
"""
import argparse
import fcntl
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "scripts" / "gate"))
import smoke  # noqa: E402
import smoke_poll as sp  # noqa: E402

A = "a" * 40
B = "b" * 40
C = "c" * 40


def pr(n, sha, draft=False, fork=False, labels=(), updated="2026-12-21T08:00:00Z"):
    return {"number": n, "sha": sha, "draft": draft, "fork": fork, "labels": list(labels), "updated": updated}


class Plan(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="smoke_poll_"))
        (self.tmp / "lanes" / "running").mkdir(parents=True)

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def waiting(self, n, sha):
        f = self.tmp / "lanes" / (sp.job_name(n, sha) + ".cmd")
        f.write_text("x --sha %s\n" % sha, encoding="utf-8")
        return f

    def test_drafts_forks_no_check_and_heads_with_a_status_are_skipped(self):
        prs = [pr(1, A, draft=True), pr(2, B, fork=True), pr(3, C, labels=["no-check"]), pr(4, A), pr(5, B)]
        queue, drop = sp.plan(prs, lambda sha: sha == A, {}, set(), cap=5)
        self.assertEqual([p["number"] for p in queue], [5])
        self.assertEqual(drop, [])

    def test_the_cap_counts_jobs_queued_and_running(self):
        (self.tmp / "lanes" / "running" / (sp.job_name(9, C) + ".cmd")).write_text("", encoding="utf-8")
        waiting, running = sp.ours(self.tmp)
        queue, _ = sp.plan([pr(1, A), pr(2, B)], lambda sha: False, waiting, running, cap=2)
        self.assertEqual([p["number"] for p in queue], [1])   # one slot left; PR 2 waits for the next poll

    def test_a_newer_head_replaces_its_prs_waiting_job(self):
        old = self.waiting(7, A)
        waiting, running = sp.ours(self.tmp)
        queue, drop = sp.plan([pr(7, B)], lambda sha: False, waiting, running, cap=1)
        self.assertEqual(([p["sha"] for p in queue], drop), ([B], [old]))

    def test_a_head_already_queued_or_running_is_not_queued_again(self):
        self.waiting(7, A)
        (self.tmp / "lanes" / "running" / (sp.job_name(8, B) + ".cmd")).write_text("", encoding="utf-8")
        waiting, running = sp.ours(self.tmp)
        queue, drop = sp.plan([pr(7, A), pr(8, B)], lambda sha: False, waiting, running, cap=5)
        self.assertEqual((queue, drop), ([], []))

    def test_other_smk_jobs_are_not_this_pollers(self):
        (self.tmp / "lanes" / "smk-pr2107.cmd").write_text("", encoding="utf-8")   # a hand-queued trial
        (self.tmp / "lanes" / "running" / "smk-pr2113.cmd").write_text("", encoding="utf-8")
        self.assertEqual(sp.ours(self.tmp), ({}, set()))

    def test_a_stale_jobs_slot_counts_only_when_it_is_dropped(self):
        (self.tmp / "lanes" / "running" / (sp.job_name(9, C) + ".cmd")).write_text("", encoding="utf-8")
        self.waiting(7, A)
        self.waiting(8, A)
        waiting, running = sp.ours(self.tmp)   # cap 2, three jobs hold slots: one over
        queue, drop = sp.plan([pr(7, B), pr(8, B)], lambda sha: False, waiting, running, cap=2)
        self.assertEqual((queue, drop), ([], []))   # each drop frees one slot, which the over-count already took

    def test_a_smoke_waiting_for_its_window_phase_holds_a_slot(self):
        q = self.tmp
        (q / "done").mkdir()
        (q / "smoke5-aaaaaaaa-w.cmd").write_text("", encoding="utf-8")   # queued, or running: the runner runs it in place
        (q / "done" / "smoke6-bbbbbbbb-w.log").write_text("starting\n", encoding="utf-8")   # its log, mid-run
        (q / "smoke6-bbbbbbbb-w.cmd").write_text("", encoding="utf-8")
        (q / "done" / "smoke4-cccccccc-w.cmd").write_text("", encoding="utf-8")   # finished: moved after EXIT
        (q / "done" / "smoke4-cccccccc-w.log").write_text("x\nEXIT 0 2026-12-21 08:00:00\n", encoding="utf-8")
        self.assertEqual(sp.ours(q)[1], {"smoke5-aaaaaaaa-w", "smoke6-bbbbbbbb-w"})
        queue, _ = sp.plan([pr(1, A)], lambda sha: False, *sp.ours(q), cap=2)
        self.assertEqual(queue, [])

    def test_a_running_job_whose_pid_is_dead_holds_no_slot(self):
        run = self.tmp / "lanes" / "running"
        p = subprocess.Popen(["true"])
        p.wait()
        (run / (sp.job_name(9, C) + ".cmd")).write_text("", encoding="utf-8")
        (run / (sp.job_name(9, C) + ".pid")).write_text("1 %d" % p.pid, encoding="utf-8")
        (run / (sp.job_name(8, B) + ".cmd")).write_text("", encoding="utf-8")
        (run / (sp.job_name(8, B) + ".pid")).write_text("2 %d" % os.getpid(), encoding="utf-8")
        self.assertEqual(sp.ours(self.tmp)[1], {sp.job_name(8, B)})

    def test_every_status_page_is_read(self):
        other = [{"context": "ci-%d" % i, "state": "success"} for i in range(100)]
        pages = {1: other, 2: [{"context": sp.CONTEXT, "state": "pending"}]}
        gh = lambda path: {"statuses": pages.get(int(path.rsplit("page=", 1)[1]), [])}
        self.assertEqual(sp.status_of(A, gh)["state"], "pending")
        self.assertIsNone(sp.status_of(A, lambda path: {"statuses": other if path.endswith("page=1") else []}))

    def test_a_job_that_cannot_start_posts_error_before_it_exits(self):
        home = self.tmp / "home"   # no ~/repos/hiwave-macos: the clone fails
        gh = home / ".venvs/gate/bin/gh"
        gh.parent.mkdir(parents=True)
        gh.write_text('#!/bin/bash\necho "$@" >> %s\n' % (self.tmp / "gh.log"), encoding="utf-8")
        gh.chmod(0o755)
        (self.tmp / "art").mkdir()
        env = dict(os.environ, HOME=str(home), GATE_ARTIFACT_DIR=str(self.tmp / "art"), LANE_SLOT="1")
        r = subprocess.run(["bash", "-c", sp.job_body(2107, A, B, post=True)], env=env, capture_output=True, text=True, encoding="utf-8")
        self.assertEqual(r.returncode, 4, r.stderr)
        self.assertIn("smoke job could not start: clone", r.stdout)
        posted = (self.tmp / "gh.log").read_text(encoding="utf-8")
        self.assertIn("statuses/%s" % A, posted)
        self.assertIn("state=error", posted)
        self.assertIn("description=smoke job could not start: clone", posted)
        self.assertEqual(sorted(p.name for p in (self.tmp / "art").iterdir()), [])

    def test_the_job_is_valid_bash_and_cleans_up_after_itself(self):
        body = sp.job_body(2107, A, B, post=True)
        self.assertEqual(subprocess.run(["bash", "-n"], input=body, text=True, encoding="utf-8").returncode, 0)
        for want in ("--sha " + A, "checkout -q --detach " + B, " --post", '--remove-after "$J-wt"',
                     '--remove-after "$J-target"', '--remove-after "$J-tool"'):
            self.assertIn(want, body)


class Poll(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="smoke_poll_"))
        (self.tmp / "q" / "lanes" / "running").mkdir(parents=True)
        self.env = {k: os.environ.get(k) for k in ("GATE_QUEUE_DIR", "GATE_STATE_DIR")}
        os.environ.update(GATE_QUEUE_DIR=str(self.tmp / "q"), GATE_STATE_DIR=str(self.tmp))
        self.statuses = {}

    def tearDown(self):
        for k, v in self.env.items():
            os.environ.pop(k, None) if v is None else os.environ.__setitem__(k, v)
        sp.DISK_FLOOR_GB = 170
        shutil.rmtree(self.tmp, ignore_errors=True)

    def gh(self, path):
        if "/pulls?" in path:
            return [{"number": 11, "draft": False, "labels": [], "updated_at": "2026-12-21T08:00:00Z",
                     "head": {"sha": A, "repo": {"full_name": sp.REPO_SLUG}}},
                    {"number": 12, "draft": False, "labels": [], "updated_at": "2026-12-21T07:00:00Z",
                     "head": {"sha": B, "repo": {"full_name": "someone/fork"}}}]
        if "/status?" in path:
            return {"statuses": self.statuses.get(path.split("/commits/")[1].split("/")[0], [])}
        raise AssertionError(path)

    def test_a_poll_queues_the_new_same_repo_head_only(self):
        sp.DISK_FLOOR_GB = 0
        sp.poll(post=False, dry=False, gh=self.gh, develop=C)
        self.assertEqual(sorted(f.name for f in (self.tmp / "q" / "lanes").iterdir() if f.is_file()),
                         [sp.job_name(11, A) + ".cmd"])

    def test_a_head_with_a_status_is_left_alone(self):
        sp.DISK_FLOOR_GB = 0
        self.statuses[A] = [{"context": sp.CONTEXT, "state": "success"}]
        sp.poll(post=False, dry=False, gh=self.gh, develop=C)
        self.assertEqual([f for f in (self.tmp / "q" / "lanes").iterdir() if f.is_file()], [])

    def test_under_the_disk_floor_nothing_is_queued(self):
        sp.DISK_FLOOR_GB = 10 ** 9
        sp.poll(post=False, dry=False, gh=self.gh, develop=C)
        self.assertEqual([f for f in (self.tmp / "q" / "lanes").iterdir() if f.is_file()], [])

    def posted(self):
        got = []
        real = sp.post_status
        sp.post_status = lambda sha, state, desc, enabled: got.append((sha, state, desc))
        self.addCleanup(lambda: setattr(sp, "post_status", real))
        return got

    def test_a_pending_with_no_live_job_behind_it_is_swept_to_error(self):
        sp.DISK_FLOOR_GB = 10 ** 9   # the sweep runs even when nothing can be queued
        got = self.posted()
        q = self.tmp / "q"
        (q / "done").mkdir()
        self.statuses[A] = [{"context": sp.CONTEXT, "state": "pending", "updated_at": "2026-12-21T08:00:00Z"}]
        now = sp.calendar.timegm((2026, 12, 21, 10, 0, 0, 0, 0, 0))
        sp.poll(post=False, dry=False, gh=self.gh, develop=C, now=now)
        self.assertEqual(got, [])   # this poller never ran a job for it: not ours to sweep
        (q / "done" / (sp.job_name(11, A) + ".log")).write_text("EXIT 143 2026-12-21 08:30:00\n", encoding="utf-8")
        (q / "lanes" / "running" / (sp.job_name(11, A) + ".cmd")).write_text("", encoding="utf-8")   # but its job is still live
        sp.poll(post=False, dry=False, gh=self.gh, develop=C, now=now)
        self.assertEqual(got, [])
        (q / "lanes" / "running" / (sp.job_name(11, A) + ".cmd")).unlink()
        sp.poll(post=False, dry=False, gh=self.gh, develop=C, now=sp.calendar.timegm((2026, 12, 21, 8, 5, 0, 0, 0, 0)))
        self.assertEqual(got, [])   # too recent
        sp.poll(post=False, dry=False, gh=self.gh, develop=C, now=now)
        self.assertEqual([(sha, state) for sha, state, _ in got], [(A, "error")])

    def test_a_job_that_finishes_during_the_poll_keeps_its_result(self):
        sp.DISK_FLOOR_GB = 10 ** 9
        got = self.posted()
        q = self.tmp / "q"
        (q / "done").mkdir()
        (q / "done" / (sp.job_name(11, A) + ".log")).write_text("x\n", encoding="utf-8")
        live = q / "lanes" / "running" / (sp.job_name(11, A) + ".cmd")
        pending = {"context": sp.CONTEXT, "state": "pending", "updated_at": "2026-12-21T08:00:00Z"}
        now = sp.calendar.timegm((2026, 12, 21, 10, 0, 0, 0, 0, 0))
        states = []

        def gh(path):   # each status read returns the next state; the job ends at the first read
            if "/status?" in path:
                live.unlink(missing_ok=True)
                return {"statuses": [dict(pending, state=states.pop(0))]}
            return self.gh(path)
        # live when the poll starts, done by the time its status is read (its success post still on the way)
        live.write_text("", encoding="utf-8")
        states[:] = ["pending", "pending"]
        sp.poll(post=False, dry=False, gh=gh, develop=C, now=now)
        self.assertEqual(got, [])
        # not live at the snapshot, and its success lands between the status read and the post
        states[:] = ["pending", "success"]
        sp.poll(post=False, dry=False, gh=gh, develop=C, now=now)
        self.assertEqual(got, [])

    def test_a_pending_on_a_pr_turned_draft_is_swept_too(self):
        sp.DISK_FLOOR_GB = 10 ** 9
        got = self.posted()
        q = self.tmp / "q"
        (q / "done").mkdir()
        (q / "done" / (sp.job_name(11, A) + ".log")).write_text("EXIT 137 2026-12-21 08:30:00\n", encoding="utf-8")
        self.statuses[A] = [{"context": sp.CONTEXT, "state": "pending", "updated_at": "2026-12-21T08:00:00Z"}]
        real = self.gh
        self.gh = lambda path: [dict(p, draft=True) for p in real(path)] if "/pulls?" in path else real(path)
        sp.poll(post=False, dry=False, gh=self.gh, develop=C, now=sp.calendar.timegm((2026, 12, 21, 10, 0, 0, 0, 0, 0)))
        self.assertEqual([(sha, state) for sha, state, _ in got], [(A, "error")])

    def test_an_old_job_a_lane_started_first_is_not_replaced(self):
        sp.DISK_FLOOR_GB = 0
        got = self.posted()
        gone = self.tmp / "q" / "lanes" / (sp.job_name(11, C) + ".cmd")   # listed, then moved to running/ by a lane
        real = sp.ours
        sp.ours = lambda q: ({11: [gone]}, set())
        try:
            sp.poll(post=False, dry=False, gh=self.gh, develop=C)
        finally:
            sp.ours = real
        self.assertEqual([f for f in (self.tmp / "q" / "lanes").iterdir() if f.is_file()], [])
        self.assertEqual(got, [])

    def test_a_dropped_job_is_renamed_away_and_its_head_gets_error(self):
        sp.DISK_FLOOR_GB = 0
        got = self.posted()
        old = self.tmp / "q" / "lanes" / (sp.job_name(11, C) + ".cmd")
        old.write_text("x --sha %s\n" % C, encoding="utf-8")
        sp.poll(post=False, dry=False, gh=self.gh, develop=C)
        self.assertEqual(sorted(f.name for f in (self.tmp / "q" / "lanes").iterdir() if f.is_file()),
                         [sp.job_name(11, A) + ".cmd"])
        self.assertEqual([(sha, state) for sha, state, _ in got], [(C, "error"), (A, "pending")])

    def test_a_poll_already_running_makes_the_next_exit_at_once(self):
        lock = open(self.tmp / "smoke_poll.lock", "w", encoding="utf-8")
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        try:
            real = sp.poll
            sp.poll = lambda *a, **k: self.fail("polled while another poll held the lock")
            try:
                self.assertEqual(sp.main([]), 0)
            finally:
                sp.poll = real
        finally:
            lock.close()


class Superseded(unittest.TestCase):
    def test_a_head_that_moved_before_the_lane_started_gets_error(self):
        with tempfile.TemporaryDirectory() as t:
            t = Path(t)
            g = lambda d, *a: subprocess.run(["git", "-C", str(d), *a], capture_output=True, text=True, check=True, encoding="utf-8").stdout.strip()
            src, wt = t / "src", t / "wt"
            src.mkdir()
            g(src, "init", "-q")
            g(src, "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "a")
            g(src, "branch", "-f", "develop")
            g(src, "update-ref", "refs/pull/5/head", "HEAD")
            subprocess.run(["git", "clone", "-q", str(src), str(wt)], check=True)
            got, real = [], smoke.post
            smoke.post = lambda sha, state, desc, enabled: got.append((sha, state, desc))
            try:
                a = argparse.Namespace(cmd="lane", pr=5, sha=A, wt=str(wt), out=str(t / "out"), target=None, post=False,
                                       remove_after=[])
                self.assertEqual(smoke.guarded(smoke.lane, a), 2)
            finally:
                smoke.post = real
            self.assertEqual([(sha, state) for sha, state, _ in got], [(A, "error")])
            self.assertIn("superseded by %s" % g(src, "rev-parse", "--short=8", "HEAD"), got[0][2])


class RemoveAfter(unittest.TestCase):
    def test_the_last_phase_removes_the_runs_own_paths_and_a_queued_window_keeps_them(self):
        with tempfile.TemporaryDirectory() as t:
            d = Path(t) / "wt"
            for window in (False, True):
                d.mkdir()
                a = argparse.Namespace(cmd="lane", post=False, remove_after=[str(d)])

                def phase(a, window=window):
                    a.window_queued = window
                    return 0
                self.assertEqual(smoke.guarded(phase, a), 0)
                self.assertEqual(d.exists(), window, "window queued: %s" % window)
                shutil.rmtree(d, ignore_errors=True)


if __name__ == "__main__":
    unittest.main()
