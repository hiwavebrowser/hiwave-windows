#!/usr/bin/env python3
"""GATE-STATE-RELOCATE (owner 2026-12-09: "the tool was cluttering the home folder"): the Aftermath serial runner
(scripts/gate/aftermath_runner.sh) and the lanes runner (scripts/gate/aftermath_lanes.sh) read and write only under
$GATE_QUEUE_DIR and $GATE_ARTIFACT_DIR, which default to ~/repos/gate-state/{queue,artifacts}. Nothing else may
appear in $HOME.

Each case starts a runner with a throwaway HOME, drops one job that writes into $GATE_ARTIFACT_DIR, waits for its
EXIT line and for the .cmd to reach done/ (the runner writes EXIT before it moves the .cmd), stops the runner
(SIGTERM), then lists every file under HOME (and under an explicit state dir).

Transition (gate_queue_legacy.sh, R2 nits on #1810): until GATE_LEGACY_LINK_UNTIL a runner makes ~/gate-queue a
symlink to $GATE_QUEUE_DIR when it is absent, and warns in its log when ~/gate-queue is a real directory with
stranded *.cmd files.

Pure Python standard library only (script-guards CI lane).
Run: python3 scripts/tests/test_gate_state_dirs.py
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
LANES = GATE / "aftermath_lanes.sh"
JOB = 'echo "job ran"\necho made > "$GATE_ARTIFACT_DIR/made-by-job.txt"\n'


def files_under(root):
    """Regular files and symlinks under root, never following a link (the transition link points into the queue)."""
    out = []
    for d, dirs, files in os.walk(str(root), followlinks=False):
        for n in files + [x for x in dirs if os.path.islink(os.path.join(d, x))]:
            out.append(os.path.relpath(os.path.join(d, n), str(root)))
    return sorted(out)


def has_loadavg():
    try:
        return subprocess.run(["sysctl", "-n", "vm.loadavg"], capture_output=True).returncode == 0
    except FileNotFoundError:
        return False


class RunnerCase(unittest.TestCase):
    script = RUNNER
    sub = ""             # queue subdir the runner takes jobs from ("" serial, "lanes" for the lanes runner)
    job = JOB
    start_fd = None      # the open-file limit of the shell that starts the runner (None: inherited)

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="gate_state_"))
        self.home = self.tmp / "home"
        self.home.mkdir()

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def run_one_job(self, env_extra):
        env = {k: v for k, v in os.environ.items() if not k.startswith("GATE_")}
        env.update(HOME=str(self.home), AFTERMATH_LANES_LOAD="100000", GATE_BUSY_DIR=str(self.tmp / "share"),
                   GATE_LEGACY_LINK_UNTIL="2999-01-01")
        env.update(env_extra)
        state = Path(env.get("GATE_STATE_DIR", self.home / "repos/gate-state"))
        queue = Path(env.get("GATE_QUEUE_DIR", state / "queue"))
        cmd = ["bash", str(self.script)]
        if self.start_fd:
            cmd = ["bash", "-c", 'ulimit -Sn %d && exec bash "$0"' % self.start_fd, str(self.script)]
        p = subprocess.Popen(cmd, env=env, cwd=str(self.tmp),
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            qdir = queue / self.sub if self.sub else queue
            deadline = time.time() + 10
            while not qdir.is_dir() and time.time() < deadline:
                time.sleep(0.1)
            self.assertTrue(qdir.is_dir(), "the runner never made its queue dir %s" % qdir)
            (qdir / "j1.cmd.tmp").write_text(self.job, encoding="utf-8")
            os.rename(qdir / "j1.cmd.tmp", qdir / "j1.cmd")
            log, moved = queue / "done/j1.log", queue / "done/j1.cmd"
            finished = lambda: log.exists() and "EXIT 0" in log.read_text(encoding="utf-8") and moved.exists()
            deadline = time.time() + 30
            while time.time() < deadline and not finished():
                time.sleep(0.2)
            self.assertTrue(finished(), "job j1 never finished (EXIT 0 and done/j1.cmd) under %s" % queue)
        finally:
            p.send_signal(signal.SIGTERM)
            p.wait(timeout=10)
        return state, queue

    def runner_log(self, queue):
        name = "lanes/lanes.log" if self.sub else "runner.log"
        return (queue / name).read_text(encoding="utf-8")

    def test_defaults_put_everything_under_home_repos_gate_state(self):
        state, queue = self.run_one_job({})
        outside = [f for f in files_under(self.home) if not f.startswith("repos/gate-state/")]
        self.assertEqual(outside, ["gate-queue"], "only the transition link may sit outside: %s" % outside)
        link = self.home / "gate-queue"
        self.assertTrue(link.is_symlink() and link.resolve() == queue.resolve(), "~/gate-queue must link to the queue")
        self.assertTrue((state / "artifacts/made-by-job.txt").exists(), "the job did not get GATE_ARTIFACT_DIR")
        self.assertIn("done/j1.cmd", files_under(queue))

    def test_explicit_dirs_leave_home_empty(self):
        state = self.tmp / "elsewhere"
        _, queue = self.run_one_job({"GATE_STATE_DIR": str(state), "GATE_LEGACY_QUEUE_LINK": ""})
        self.assertEqual(files_under(self.home), [], "HOME must stay empty with GATE_STATE_DIR set")
        self.assertTrue((state / "artifacts/made-by-job.txt").exists())
        self.assertIn("done/j1.log", files_under(queue))

    def test_no_transition_link_after_the_end_date(self):
        _, queue = self.run_one_job({"GATE_LEGACY_LINK_UNTIL": "2000-01-01"})
        self.assertFalse(os.path.lexists(str(self.home / "gate-queue")), "link made after GATE_LEGACY_LINK_UNTIL")

    def test_warns_about_jobs_stranded_in_a_real_old_queue(self):
        old = self.home / "gate-queue"
        (old / "lanes").mkdir(parents=True)
        (old / "stale.cmd").write_text("echo never > \"$HOME/ran-stale\"\n", encoding="utf-8")
        (old / "lanes/stale2.cmd").write_text("echo never\n", encoding="utf-8")
        _, queue = self.run_one_job({})
        self.assertFalse(old.is_symlink(), "a real ~/gate-queue must not be replaced")
        self.assertFalse((self.home / "ran-stale").exists(), "the stranded job must not run")
        text = self.runner_log(queue)
        self.assertIn("WARNING", text)
        self.assertIn("stale.cmd", text)
        self.assertIn("lanes/stale2.cmd", text)
        self.assertEqual(text.count("these jobs will never run"), 1, "warn once per change, not every pass")


@unittest.skipUnless(has_loadavg(), "aftermath_lanes.sh reads vm.loadavg (macOS)")
class LanesCase(RunnerCase):
    script = LANES
    sub = "lanes"

    def test_jobs_get_a_raised_open_file_limit(self):
        """LANE-FD-LIMIT: started from a shell with macOS's 256 open files, a lane job still gets 10240 (the
        engine's loopback tests need more than 256; 227 failed with EMFILE on develop ad8d3e8ab, 2026-12-15)."""
        self.start_fd, self.job = 256, JOB + 'echo "nofile $(ulimit -n)"\n'
        _, queue = self.run_one_job({})
        self.assertIn("nofile 10240", (queue / "done/j1.log").read_text(encoding="utf-8"))

    def test_jobs_build_without_incremental_state(self):
        """KEEP-RULES 2026-12-17 (approved): lane builds run with CARGO_INCREMENTAL=0 (incremental dirs were
        ~3-13 GB per lane target); a job may still set its own, and AFTERMATH_LANES_INCREMENTAL overrides it."""
        self.job = JOB + 'echo "incr=${CARGO_INCREMENTAL-unset}"\n'
        env = {k: v for k, v in os.environ.items() if k != "CARGO_INCREMENTAL"}
        os.environ.pop("CARGO_INCREMENTAL", None)
        try:
            _, queue = self.run_one_job({})
        finally:
            os.environ.clear(); os.environ.update(env)
        self.assertIn("incr=0", (queue / "done/j1.log").read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
