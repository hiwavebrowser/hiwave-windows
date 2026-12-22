#!/usr/bin/env python3
"""DISK-SWEEP: scripts/maint/disk_sweep.sh on a temp-dir fixture (no real home, no real store).

Covers: stale cargo targets deleted, fresh ones kept; only a dir with cargo's CACHEDIR.TAG or
.rustc_info.json counts as a target; the keep-list; a busy worktree (a live process's cwd inside
it, or CARGO_TARGET_DIR in its environment); grok depth <= 4; worktrees are never removed, only
reported (idle clean ones and dirty ones); the gate store's heavy run subdirs deleted after 7
days, light files kept, and a batch a queued or running gate or lane job names never touched (a
finished job in done/ protects nothing); --dry-run deletes nothing; a root that resolves to / or
the home dir is refused, and so is an unset or relative HOME; a lock held by a live PID stops a
second sweep, a dead PID's lock does not; the free-space floor alert.

  python3 scripts/tests/test_disk_sweep.py
"""
import os
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SCRIPT = REPO / "scripts" / "maint" / "disk_sweep.sh"
DAY = 86400


def age(path, seconds):
    """Set the mtime of `path` and everything under it `seconds` in the past."""
    t = time.time() - seconds
    for root, dirs, files in os.walk(path):
        for name in files + dirs:
            os.utime(os.path.join(root, name), (t, t), follow_symlinks=False)
    os.utime(path, (t, t))


def make_target(owner, seconds_old):
    t = owner / "target" / "debug" / "deps"
    t.mkdir(parents=True)
    (t / "big.rlib").write_bytes(b"x" * 4096)
    (owner / "target" / "CACHEDIR.TAG").write_text("Signature: 8a477f597d28d172789f06886806bc55\n", encoding="utf-8")
    age(owner / "target", seconds_old)
    return owner / "target"


def git(*args, cwd):
    subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True,
                   env={**os.environ, "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t.invalid",
                        "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@t.invalid"})


def landed_repo(path, batches):
    """A repo whose develop has one first-parent batch merge per number, as GitHub writes them."""
    path.mkdir(parents=True)
    git("init", "-q", "-b", "develop", cwd=path)
    (path / "f").write_text("0\n", encoding="utf-8")
    git("add", "f", cwd=path)
    git("commit", "-q", "-m", "init", cwd=path)
    for n in batches:
        n = str(n)   # a recut batch is batch/NNNc
        git("checkout", "-q", "-b", "batch/" + n, cwd=path)
        (path / "f").write_text(n + "\n", encoding="utf-8")
        git("commit", "-q", "-am", "work " + n, cwd=path)
        git("checkout", "-q", "develop", cwd=path)
        git("merge", "-q", "--no-ff", "-m", "Merge pull request #%d from org/batch/%s" % (len(n) + 1000, n),
            "batch/" + n, cwd=path)
    return path


class Fixture:
    def __init__(self, d):
        self.home = Path(d) / "home"
        self.wt = self.home / "Repos" / ".worktrees"
        self.grok = self.home / "grok"
        self.c2x = self.home / "c2x"
        self.store = self.home / "store"
        self.queue = self.home / "queue"
        self.log = self.home / "sweep.log"
        for p in (self.wt, self.grok, self.c2x, self.store / "runs", self.queue / "lanes" / "running"):
            p.mkdir(parents=True)
        # Build targets.
        self.stale = make_target(self.wt / "old-task", 2 * DAY)
        self.fresh = make_target(self.wt / "fresh-task", 60)
        self.seed = make_target(self.wt / "_seed", 2 * DAY)
        self.busy = make_target(self.wt / "busy-task", 2 * DAY)
        self.grok_stale = make_target(self.grok / "zeuzgb" / "exp1", 2 * DAY)
        self.grok_deep = make_target(self.grok / "a" / "b" / "c" / "d", 2 * DAY)  # target at depth 5
        self.c2x_kept = make_target(self.c2x / "arm-dev", 2 * DAY)
        self.c2x_stale = make_target(self.c2x / "arm-head", 2 * DAY)
        self.env_used = make_target(self.wt / "env-task", 2 * DAY)
        # Directories named target* that cargo did not make: never deleted.
        self.not_cargo = self.wt / "data-task" / "targets-data"
        (self.not_cargo / "keep").mkdir(parents=True)
        (self.not_cargo / "keep" / "notes.txt").write_text("mine", encoding="utf-8")
        age(self.not_cargo, 2 * DAY)
        self.grok_specs = self.grok / "zeuzgb" / "exp2" / "target-specs"
        self.grok_specs.mkdir(parents=True)
        (self.grok_specs / "x.json").write_text("{}", encoding="utf-8")
        age(self.grok_specs, 2 * DAY)
        for owner in ("old-task", "fresh-task", "_seed", "busy-task"):
            (self.wt / owner / "README").write_text("x", encoding="utf-8")
        # Worktrees of a repo.
        self.main = self.home / "Repos" / "main"
        self.main.mkdir(parents=True)
        git("init", "-q", "-b", "develop", cwd=self.main)
        (self.main / "f.txt").write_text("a\n", encoding="utf-8")
        (self.main / ".gitignore").write_text("scratch/\ntarget*/\n", encoding="utf-8")
        git("add", "f.txt", ".gitignore", cwd=self.main)
        git("commit", "-q", "-m", "init", cwd=self.main)
        self.clean_old = self.wt / "wt-clean-old"
        self.dirty_old = self.wt / "wt-dirty-old"
        self.clean_new = self.wt / "wt-clean-new"
        # R1 6285178559: a detached HEAD with commits on no branch or remote is UNPUSHED; ignored
        # files other than target* are IGNORED-FILES; neither is IDLE-CLEAN.
        self.unpushed_old = self.wt / "wt-unpushed-old"
        self.ignored_old = self.wt / "wt-ignored-old"
        for w in (self.clean_old, self.dirty_old, self.clean_new, self.unpushed_old, self.ignored_old):
            git("worktree", "add", "-q", "--detach", str(w), cwd=self.main)
        (self.dirty_old / "f.txt").write_text("changed\n", encoding="utf-8")
        (self.unpushed_old / "g.txt").write_text("only here\n", encoding="utf-8")
        git("add", "g.txt", cwd=self.unpushed_old)
        git("commit", "-q", "-m", "local only", cwd=self.unpushed_old)
        (self.ignored_old / "scratch").mkdir()
        (self.ignored_old / "scratch" / "notes.txt").write_text("mine\n", encoding="utf-8")
        # Symlinks: never followed, and said so in the log (R1 6285178559).
        self.wt_link = self.wt / "wt-link"
        self.wt_link.symlink_to(self.clean_old)
        self.elsewhere = make_target(self.home / "elsewhere", 2 * DAY)
        (self.wt / "link-task").mkdir()
        (self.wt / "link-task" / "target").symlink_to(self.elsewhere)
        # Idle means the checkout and its admin dir (index, HEAD, reflog) are both untouched.
        for w in (self.clean_old, self.dirty_old, self.unpushed_old, self.ignored_old):
            subprocess.run(["git", "status", "--porcelain"], cwd=w, capture_output=True)  # refresh the index now
            age(w, 8 * DAY)
            age(self.main / ".git" / "worktrees" / w.name, 8 * DAY)
        # Gate store runs.
        runs = self.store / "runs"
        self.run_old = runs / "batch100"
        self.run_live = runs / "batch207-try1-merge"
        self.run_new = runs / "batch205"
        self.run_lane = runs / "batch300"
        for r in (self.run_old, self.run_live, self.run_new, self.run_lane):
            for sub in ("bins", "rs-pair", "ab", "camp", "board-a-work", "logs"):
                (r / sub).mkdir(parents=True)
                (r / sub / "f").write_bytes(b"y" * 4096)
            (r / "state.json").write_text("{}", encoding="utf-8")
            (r / "times.txt").write_text("t", encoding="utf-8")
            (r / "batch.toml").write_text("", encoding="utf-8")
            (r / "results.json").write_text("{}", encoding="utf-8")
        age(self.run_old, 8 * DAY)
        age(self.run_live, 8 * DAY)
        age(self.run_lane, 8 * DAY)
        # The gate runner's current job names batch 207; a running lane job names batch 300; a
        # finished job (done/) names batch 100, which protects nothing.
        (self.queue / "a-gate207.cmd").write_text("python3 scripts/gate/gate.py run batch207 --store x\n", encoding="utf-8")
        (self.queue / "lanes" / "running" / "r1-x.cmd").write_text("ls runs/batch300/bins\n", encoding="utf-8")
        (self.queue / "done").mkdir()
        (self.queue / "done" / "a-gate100.cmd").write_text("python3 scripts/gate/gate.py run batch100\n", encoding="utf-8")
        # What landed is read from develop's batch merges (R2 6397057983: never from bank/ names).
        self.repo = landed_repo(self.home / "repo", [101, 102])

    def env(self, **extra):
        e = {**os.environ, "HOME": str(self.home), "DISK_SWEEP_WORKTREES": str(self.wt),
             "DISK_SWEEP_GROK": str(self.grok), "DISK_SWEEP_C2X": str(self.c2x),
             "HIWAVE_GATE_STORE": str(self.store), "DISK_SWEEP_QUEUES": str(self.queue),
             "DISK_SWEEP_LOG": str(self.log), "DISK_SWEEP_FLOOR_GB": "0",
             "DISK_SWEEP_ALERT_CMD": "true", "DISK_SWEEP_REPO": str(self.repo),
             "DISK_SWEEP_DEVELOP_REF": "develop"}
        e.update(extra)
        return e


def sweep(fx, *args, **env):
    return subprocess.run(["bash", str(SCRIPT), *args], env=fx.env(**env), capture_output=True, text=True,
                          timeout=120, cwd="/", encoding="utf-8")


class DiskSweep(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="disk-sweep-test-")
        self.fx = Fixture(self.tmp)
        # A live process whose cwd is inside busy-task.
        self.busy_proc = subprocess.Popen(["sleep", "60"], cwd=str(self.fx.wt / "busy-task"))
        # A build that only names the target in its environment (cwd elsewhere).
        # (Not /bin/sleep: macOS hides a platform binary's environment from ps; cargo and rustc are not
        # platform binaries.)
        self.env_proc = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"], cwd="/",
                                         env={**os.environ, "CARGO_TARGET_DIR": str(self.fx.env_used)})

    def tearDown(self):
        for p in (self.busy_proc, self.env_proc):
            p.kill()  # our own children, by PID
            p.wait()
        shutil.rmtree(self.tmp, ignore_errors=True)

    def test_a_sweep(self):
        fx = self.fx
        r = sweep(fx)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        # Targets.
        self.assertFalse(fx.stale.exists(), "a target idle 2 days is deleted")
        self.assertTrue(fx.fresh.exists(), "a target written a minute ago is kept")
        self.assertTrue(fx.seed.exists(), "_seed is on the keep-list")
        self.assertTrue(fx.busy.exists(), "a live process's cwd is inside busy-task")
        self.assertTrue(fx.env_used.exists(), "a live process has CARGO_TARGET_DIR pointing at it")
        self.assertTrue((fx.not_cargo / "keep" / "notes.txt").exists(), "targets-data has no cargo tag")
        self.assertTrue(fx.grok_specs.exists(), "target-specs has no cargo tag")
        self.assertFalse(fx.grok_stale.exists())
        self.assertTrue(fx.grok_deep.exists(), "grok targets deeper than 4 levels are not searched")
        self.assertTrue(fx.c2x_kept.exists(), "arm-dev is the c2x arm in use (keep-list)")
        self.assertFalse(fx.c2x_stale.exists())
        self.assertTrue((fx.wt / "old-task" / "README").exists(), "only the target goes")
        # Worktrees: never removed (R2 6285045989), only reported.
        for w in (fx.clean_old, fx.dirty_old, fx.clean_new):
            self.assertTrue(w.exists(), w)
        log = fx.log.read_text(encoding="utf-8")
        self.assertRegex(log, r"IDLE-CLEAN \(report only\) .*wt-clean-old")
        self.assertRegex(log, r"DIRTY \(report only\) .*wt-dirty-old")
        self.assertNotIn("wt-clean-new", log)
        listed = subprocess.run(["git", "worktree", "list"], cwd=fx.main, capture_output=True, text=True, encoding="utf-8").stdout
        self.assertIn("wt-clean-old", listed)
        # Gate store.
        for sub in ("bins", "rs-pair", "ab", "camp", "board-a-work"):
            self.assertFalse((fx.run_old / sub).exists(), sub)
            self.assertTrue((fx.run_live / sub).exists(), "the running gate's batch is never touched: " + sub)
            self.assertTrue((fx.run_lane / sub).exists(), "a running lane job's batch is never touched: " + sub)
            self.assertTrue((fx.run_new / sub).exists(), "a run written today stays: " + sub)
        for keep in ("logs", "state.json", "times.txt", "batch.toml", "results.json"):
            self.assertTrue((fx.run_old / keep).exists(), keep)
        # Every deletion is logged with its size.
        self.assertRegex(log, r"DELETE .*target .*KB .*old-task/target")

    def make_runs(self, names, days=3):
        made = {}
        for name in names:
            r = self.fx.store / "runs" / name
            for sub in ("bins", "ab", "logs"):
                (r / sub).mkdir(parents=True)
                (r / sub / "f").write_bytes(b"y" * 4096)
            age(r, days * DAY)
            made[name] = r
        return made

    def landed_check(self, bank_names):
        """KEEP-RULES 2026-12-17: runs/ heavy subdirs go after 2 days idle, not 7. Landed = a batch merge on
        develop. The runs of the two newest landed batches, and of any batch past the newest landed one, stay
        whole. bank/ is never read for this and never touched."""
        fx = self.fx
        fx.repo = landed_repo(fx.home / "repo-b", [239, 240, 241, 242])
        bank = fx.store / "bank"
        bank.mkdir(exist_ok=True)
        for name in bank_names:
            (bank / name).mkdir()
            (bank / name / "results.json").write_text("{}", encoding="utf-8")
        made = self.make_runs(["batch240", "batch241", "batch242", "batch242-try1", "batch243", "batch239-try1",
                               "pr-run"])
        r = sweep(fx)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        gone = lambda n: not (made[n] / "bins").exists() and not (made[n] / "ab").exists()  # noqa: E731
        whole = lambda n: (made[n] / "bins").exists() and (made[n] / "ab").exists()  # noqa: E731
        self.assertTrue(gone("batch240"), "landed, idle 3 days, not one of the two newest landed")
        self.assertTrue(gone("batch239-try1"), "a try of a batch that landed long ago, idle 3 days")
        self.assertTrue(gone("pr-run"), "a run not named batchNNN: the 2-day rule alone")
        for n in ("batch241", "batch242", "batch242-try1"):
            self.assertTrue(whole(n), n + " belongs to one of the two newest landed batches")
        self.assertTrue(whole("batch243"), "not landed yet (past the newest batch merge on develop)")
        for n in made:
            self.assertTrue((made[n] / "logs" / "f").exists(), "logs always stay: " + n)
        for n in bank_names:
            self.assertTrue((bank / n / "results.json").exists(), "bank/ is never touched: " + n)

    def test_runs_keep_2_days_but_the_last_two_landed_and_unlanded_batches_stay(self):
        self.landed_check(["batch238", "batch240", "batch241", "batch242"])

    def test_eval_entries_in_the_bank_do_not_move_what_counts_as_landed(self):
        """R2 6397057983 probe 1: bank/batch9893 and batch9895 are eval entries, not landed batches."""
        self.landed_check(["batch241", "batch242", "batch9893", "batch9895", "notes"])

    def test_a_recut_batch_merge_counts_as_landed(self):
        """R2 6397800238 should-fix: batch/242c (a recut) landed 242; 243 is past it, 240 is not one of the newest two."""
        fx = self.fx
        fx.repo = landed_repo(fx.home / "repo-c", [240, 241, "242c"])
        made = self.make_runs(["batch240", "batch242", "batch243"])
        r = sweep(fx)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertFalse((made["batch240"] / "bins").exists())
        self.assertTrue((made["batch242"] / "bins").exists())
        self.assertTrue((made["batch243"] / "bins").exists())
        self.assertIn("landed batches kept whole: 241 242", fx.log.read_text(encoding="utf-8"))

    def test_an_empty_bank_does_not_turn_the_protections_off(self):
        """R2 6397057983 probe 2."""
        self.landed_check([])

    def test_when_landed_batches_cannot_be_read_no_run_is_touched(self):
        """Fail closed: no repo, or a develop with no batch merge, and the runs step deletes nothing."""
        fx = self.fx
        made = self.make_runs(["batch241", "batch243", "pr-run"], days=9)
        for repo in (fx.home / "no-such-repo", landed_repo(fx.home / "repo-empty", [])):
            fx.repo = repo
            r = sweep(fx)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            for n in made:
                self.assertTrue((made[n] / "bins").exists(), "%s with %s" % (n, repo.name))
            self.assertTrue((fx.run_old / "bins").exists())
            self.assertIn("SKIP gate store runs", fx.log.read_text(encoding="utf-8"))

    def test_the_run_idle_age_is_a_setting(self):
        fx = self.fx
        r = sweep(fx, DISK_SWEEP_RUN_IDLE_MIN="20160")   # 14 days: batch100 (8 days idle) stays
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertTrue((fx.run_old / "bins").exists())

    def test_worktree_report_labels_and_symlinks(self):
        fx = self.fx
        r = sweep(fx)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        log = fx.log.read_text(encoding="utf-8")
        self.assertRegex(log, r"UNPUSHED \(report only\) .*wt-unpushed-old: 1 commit")
        self.assertRegex(log, r"IGNORED-FILES \(report only\) .*wt-ignored-old")
        self.assertNotRegex(log, r"IDLE-CLEAN .*wt-(unpushed|ignored)-old")
        self.assertRegex(log, r"IDLE-CLEAN \(report only\) .*wt-clean-old")
        self.assertRegex(log, r"SKIP \(symlink\) .*wt-link")
        self.assertRegex(log, r"SKIP \(symlink\) .*link-task/target")
        self.assertTrue((fx.elsewhere / "CACHEDIR.TAG").exists(), "a symlinked target is not followed")

    def test_the_keep_list_is_found_when_run_by_a_relative_path(self):
        # Found by the first MacBook dry run: the script changed to / before finding its own
        # folder, so a relative invocation read no keep-list and would have deleted _seed/target.
        fx = self.fx
        r = subprocess.run(["bash", "scripts/maint/disk_sweep.sh"], env=fx.env(), capture_output=True, text=True,
                           timeout=120, cwd=str(REPO), encoding="utf-8")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertTrue(fx.seed.exists())
        self.assertTrue(fx.c2x_kept.exists())

    def test_a_missing_keep_list_is_refused(self):
        fx = self.fx
        r = sweep(fx, DISK_SWEEP_KEEP=str(fx.home / "no-such.keep"))
        self.assertNotEqual(r.returncode, 0)
        self.assertTrue(fx.seed.exists() and fx.stale.exists(), "nothing deleted")

    def test_dry_run_deletes_nothing(self):
        fx = self.fx
        r = sweep(fx, "--dry-run")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        for p in (fx.stale, fx.grok_stale, fx.c2x_stale, fx.run_old / "bins"):
            self.assertTrue(p.exists(), p)
        self.assertIn("WOULD", r.stdout)
        self.assertIn(str(fx.stale), r.stdout)

    def test_a_root_at_home_or_slash_is_refused(self):
        fx = self.fx
        for bad in (str(fx.home), "/", str(fx.home) + "/."):
            r = sweep(fx, DISK_SWEEP_GROK=bad)
            self.assertNotEqual(r.returncode, 0, bad)
            self.assertIn("refus", (r.stdout + r.stderr).lower())
        self.assertTrue(fx.stale.exists(), "a refused run deletes nothing at all")

    def test_an_unset_or_relative_home_is_refused(self):
        # R1 on #1852: with HOME unset, the unbound-variable errors hit inside $(...) subshells, the
        # home guard compared against an empty value, and a real sweep deleted.
        fx = self.fx
        env = fx.env()
        env.pop("HOME")
        r = subprocess.run(["bash", str(SCRIPT)], env=env, capture_output=True, text=True, timeout=120, cwd="/", encoding="utf-8")
        self.assertNotEqual(r.returncode, 0, r.stdout + r.stderr)
        r = sweep(fx, HOME="relative/home")
        self.assertNotEqual(r.returncode, 0)
        r = sweep(fx, HOME="/")
        self.assertNotEqual(r.returncode, 0)
        self.assertTrue(fx.stale.exists() and (fx.run_old / "bins").exists(), "nothing deleted")

    def test_a_lock_held_by_a_live_pid_stops_a_second_sweep(self):
        fx = self.fx
        lock = fx.home / "disk-sweep.lock.d"
        lock.mkdir()
        # A sweep's command line names disk_sweep (R2 6285161361: a reused PID is not a holder).
        holder = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)", "disk_sweep.sh"])
        try:
            (lock / "pid").write_text(str(holder.pid), encoding="utf-8")
            r = sweep(fx)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertTrue(fx.stale.exists(), "the second sweep did nothing")
            self.assertTrue(lock.exists(), "and left the live holder's lock alone")
            self.assertEqual((lock / "pid").read_text(encoding="utf-8").strip(), str(holder.pid))
        finally:
            holder.kill()
            holder.wait()
        # The holder is gone: its lock is stale, whatever its age.
        r = sweep(fx)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertFalse(fx.stale.exists(), "a dead PID's lock does not stop a sweep")
        self.assertFalse(lock.exists(), "the sweep removed its own lock")

    def test_a_lock_whose_pid_is_not_a_sweep_is_stale(self):
        fx = self.fx
        lock = fx.home / "disk-sweep.lock.d"
        lock.mkdir()
        other = subprocess.Popen(["sleep", "60"])  # a live process that reused the PID
        try:
            (lock / "pid").write_text(str(other.pid), encoding="utf-8")
            r = sweep(fx)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertFalse(fx.stale.exists(), "a live PID that is not a sweep does not hold the lock")
        finally:
            other.kill()
            other.wait()

    def test_a_lock_with_no_pid_is_stale_after_10_minutes(self):
        fx = self.fx
        lock = fx.home / "disk-sweep.lock.d"
        lock.mkdir()
        r = sweep(fx)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertTrue(fx.stale.exists(), "a lock with no PID yet may be being taken: skip")
        age(lock, 11 * 60)
        r = sweep(fx)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertFalse(fx.stale.exists(), "an empty lock 11 minutes old is stale")

    def test_no_queue_root_leaves_the_gate_store_untouched(self):
        # R2 6285161361: without a queue to read, a running gate's batch cannot be protected: fail closed.
        fx = self.fx
        r = sweep(fx, DISK_SWEEP_QUEUES=str(fx.home / "no-such-queue"))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        for sub in ("bins", "rs-pair", "ab", "camp", "board-a-work"):
            self.assertTrue((fx.run_old / sub).exists(), sub)
        self.assertIn("SKIP gate store", r.stdout)
        self.assertFalse(fx.stale.exists(), "the rest of the sweep still runs")

    def test_a_queue_reached_through_a_symlink_is_read_once(self):
        fx = self.fx
        link = fx.home / "gate-queue"
        link.symlink_to(fx.queue)
        # On aftermath the link resolves to .../repos/... while the real path is .../Repos/... (one
        # folder on a case-insensitive disk): compare folders by device and inode, not by spelling.
        other_case = fx.queue.parent / fx.queue.name.upper()
        if not other_case.exists():
            self.skipTest("case-sensitive file system")
        r = sweep(fx, DISK_SWEEP_QUEUES="%s:%s:%s" % (fx.queue, link, other_case))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertTrue((fx.run_live / "bins").exists())
        self.assertEqual(r.stdout.count("queue root "), 1, r.stdout)

    def test_free_space_under_the_floor_posts_one_alert(self):
        fx = self.fx
        marker = Path(self.tmp) / "alerts"
        cmd = "sh -c 'echo \"$*\" >> %s' alert" % marker
        r = sweep(fx, DISK_SWEEP_FLOOR_GB="100000000", DISK_SWEEP_ALERT_CMD=cmd)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        r = sweep(fx, DISK_SWEEP_FLOOR_GB="100000000", DISK_SWEEP_ALERT_CMD=cmd)
        self.assertEqual(len(marker.read_text(encoding="utf-8").splitlines()), 1, "one alert, not one per run")
        self.assertIn("free", marker.read_text(encoding="utf-8").lower())


if __name__ == "__main__":
    unittest.main()
