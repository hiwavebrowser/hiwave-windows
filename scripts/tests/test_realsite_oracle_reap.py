#!/usr/bin/env python3
"""The real-site board reaps a timed-out oracle's whole process tree, not only the node process.

run_json ran the Chrome oracle under subprocess.run(timeout=120). On timeout that sends SIGKILL to node alone, so
node's finally (browser.close) never runs and Playwright's Chrome, launched in its own process group, lives on
with parent pid 1. Batch 257's RS-PAIR candidate arm leaked one that way (yahoo, chrome-a "killed after 120s"),
and it held the machine until it was killed by hand.

The fake oracle here starts a grandchild in its own session (as Playwright starts Chrome) and hangs.

No browser and no network. Runs in the batch gate's scripts stage (scripts/tests/test_*.py), POSIX only.
"""

import os
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent.parent
sys.path.insert(0, str(REPO / "scripts"))

import realsite_board  # noqa: E402

LATE_CHROME = (
    "import signal, subprocess, sys, time\n"
    "signal.signal(signal.SIGTERM, signal.SIG_IGN)\n"
    "def late(*_):\n"
    "    h = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(600)'], start_new_session=True)\n"
    "    open(sys.argv[1], 'w').write(str(h.pid))\n"
    "time.sleep(0.2); open(sys.argv[1] + '.ready', 'w').write('1')\n"
    "signal.signal(signal.SIGALRM, late); signal.setitimer(signal.ITIMER_REAL, 3.5)\n"
    "time.sleep(600)\n"
)

HANG = r'''
import os, signal, subprocess, sys, time
mode, pidfile = sys.argv[1], sys.argv[2]
child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(600)"], start_new_session=True)
open(pidfile, "w").write(str(child.pid))
open(pidfile + ".self", "w").write(str(os.getpid()))
if mode == "cleans-up-on-term":
    def term(*_):
        child.kill(); child.wait(); sys.exit(143)
    signal.signal(signal.SIGTERM, term)
elif mode == "ignores-term":
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
elif mode == "late-helper":
    # R2 6420485748 should-fix 2: the detached "chrome" ignores SIGTERM and starts a detached helper 1 s into the
    # grace window, after the first snapshot; the helper's pid goes to a second file
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    child.kill(); child.wait()
    chrome = subprocess.Popen([sys.executable, "-c", LATE_CHROME, pidfile + ".helper"], start_new_session=True)
    open(pidfile, "w").write(str(chrome.pid))
time.sleep(600)
'''


def alive(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    # a zombie still answers kill(0); it has exited
    st = os.popen("ps -o stat= -p %d" % pid).read().strip()
    return bool(st) and not st.startswith("Z")


@unittest.skipIf(os.name != "posix", "POSIX process groups")
class OracleReapTests(unittest.TestCase):
    def run_hung(self, mode):
        with tempfile.TemporaryDirectory() as t:
            pidfile = os.path.join(t, "grandchild.pid")
            script = os.path.join(t, "oracle.py")
            Path(script).write_text("LATE_CHROME = %r\n" % LATE_CHROME + HANG, encoding="utf-8")
            t0 = time.monotonic()
            res, err, code = realsite_board.run_json([sys.executable, script, mode, pidfile], timeout=2)
            took = time.monotonic() - t0
            gpid = int(Path(pidfile).read_text(encoding="utf-8"))
        self.addCleanup(lambda: alive(gpid) and os.kill(gpid, 9))
        return res, err, took, gpid

    def test_a_timed_out_oracle_leaves_no_detached_child(self):
        res, err, took, gpid = self.run_hung("plain")
        self.assertIsNone(res)
        self.assertEqual(err, "killed after 2s")
        time.sleep(0.3)
        self.assertFalse(alive(gpid), "the oracle's detached child (Chrome) outlived the timeout")

    def test_an_oracle_that_ignores_sigterm_is_killed_and_its_child_too(self):
        res, err, took, gpid = self.run_hung("ignores-term")
        self.assertEqual(err, "killed after 2s")
        time.sleep(0.3)
        self.assertFalse(alive(gpid))
        self.assertLess(took, 2 + realsite_board.ORACLE_TERM_GRACE_S + 5)

    def test_sigterm_comes_first_so_the_oracle_can_close_its_browser(self):
        res, err, took, gpid = self.run_hung("cleans-up-on-term")
        self.assertEqual(err, "killed after 2s")
        self.assertFalse(alive(gpid))
        self.assertLess(took, 2 + 3, "the oracle exited on SIGTERM; no need to wait out the grace period")

    def test_a_helper_started_during_the_grace_window_is_reaped_too(self):
        """R2 6420485748 should-fix 2: the tree is read again after the SIGKILL, so a helper the detached chrome
        started after the first snapshot is caught."""
        with tempfile.TemporaryDirectory() as t:
            pidfile = os.path.join(t, "grandchild.pid")
            script = os.path.join(t, "oracle.py")
            Path(script).write_text("LATE_CHROME = %r\n" % LATE_CHROME + HANG, encoding="utf-8")
            res, err, code = realsite_board.run_json([sys.executable, script, "late-helper", pidfile], timeout=2)
            chrome = int(Path(pidfile).read_text(encoding="utf-8"))
            helper = int(Path(pidfile + ".helper").read_text(encoding="utf-8"))
        self.addCleanup(lambda: [alive(x) and os.kill(x, 9) for x in (chrome, helper)])
        self.assertEqual(err, "killed after 2s")
        time.sleep(0.3)
        self.assertFalse(alive(chrome))
        self.assertFalse(alive(helper), "a helper started after the first snapshot outlived the reap")

    def test_a_recorded_pid_that_is_now_another_process_is_not_killed(self):
        """R2 6420485748 should-fix 1: a pid is killed only while its start time matches the one recorded."""
        p = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(600)"])
        self.addCleanup(lambda: (p.poll() is None and p.kill(), p.wait()))
        table = realsite_board._ps_table()
        self.assertIn(p.pid, table)
        realsite_board._kill_if_same({p.pid: "Mon Jan  1 00:00:00 2001"}, 9)
        time.sleep(0.2)
        self.assertIsNone(p.poll(), "killed a pid whose start time did not match")
        realsite_board._kill_if_same({p.pid: table[p.pid][1]}, 9)
        p.wait(timeout=5)

    def test_a_ps_failure_is_reported_on_stderr(self):
        """R2 6420485748 should-fix 3: without ps the reap can only kill the command itself; say so."""
        import contextlib, io
        from unittest import mock
        buf = io.StringIO()
        with tempfile.TemporaryDirectory() as empty, mock.patch.dict(os.environ, {"PATH": empty}), \
                contextlib.redirect_stderr(buf):
            self.assertIsNone(realsite_board._ps_table())
        self.assertIn("ps", buf.getvalue())
        self.assertIn("reap", buf.getvalue())

    def hung_with(self, **patches):
        """run_json on an oracle that ignores SIGTERM (1 s grace), with realsite_board attributes patched."""
        from unittest import mock
        with tempfile.TemporaryDirectory() as t:
            pidfile = os.path.join(t, "grandchild.pid")
            script = os.path.join(t, "oracle.py")
            Path(script).write_text("LATE_CHROME = %r\n" % LATE_CHROME + HANG, encoding="utf-8")
            with mock.patch.object(realsite_board, "ORACLE_TERM_GRACE_S", 1), \
                    mock.patch.multiple(realsite_board, **patches):
                try:
                    out = realsite_board.run_json([sys.executable, script, "ignores-term", pidfile], timeout=1)
                except RuntimeError as e:
                    out = e
            gpid = int(Path(pidfile).read_text(encoding="utf-8"))
            self.oracle_pid = int(Path(pidfile + ".self").read_text(encoding="utf-8"))
        self.addCleanup(lambda: alive(gpid) and (os.kill(gpid, 9)))
        self.addCleanup(lambda: alive(self.oracle_pid) and (os.kill(self.oracle_pid, 9)))
        return out, gpid

    def test_a_ps_failure_after_the_pause_still_kills_the_paused(self):
        """R2 6421225218 must-fix 1: ps fails once the descendants are paused; the final kill uses the last good
        table, so nothing is left stopped (state T)."""
        real, calls = realsite_board._ps_table, []
        def flaky():
            calls.append(1)
            return real() if len(calls) <= 2 else None
        out, gpid = self.hung_with(_ps_table=flaky)
        self.assertEqual(out[1], "killed after 1s")
        time.sleep(0.3)
        self.assertFalse(alive(gpid), "left behind (stopped) when ps failed after the pause")

    def test_an_error_mid_reap_kills_what_was_paused(self):
        """R2 6421225218 must-fix 2: an exception after the pause leaves nothing stopped."""
        real, calls = realsite_board._descendants, []
        def boom(roots, table):
            calls.append(1)
            if len(calls) > 1:
                raise RuntimeError("mid-reap")
            return real(roots, table)
        out, gpid = self.hung_with(_descendants=boom)
        self.assertIsInstance(out, RuntimeError)
        time.sleep(0.3)
        self.assertFalse(alive(gpid), "left behind (stopped) after an error mid-reap")

    def test_an_interrupt_before_the_first_pause_kills_the_recorded_tree(self):
        """R2 6421257331 should-fix 1: an error at the first re-read after the grace (nothing paused yet) must not
        leave the recorded descendants (Chrome) running."""
        real, calls = realsite_board._ps_table, []
        def boom():
            calls.append(1)
            if len(calls) == 2:
                raise RuntimeError("interrupted")
            return real()
        out, gpid = self.hung_with(_ps_table=boom)
        self.assertIsInstance(out, RuntimeError)
        time.sleep(0.3)
        self.assertFalse(alive(gpid), "the recorded descendant kept running after an error before the pause")

    def test_an_interrupt_at_the_first_ps_call_still_kills_the_command(self):
        """R2 6421945448 should-fix 2: an error at the very first ps call (before SIGTERM) must not leave the command
        itself running; nothing was recorded yet, so only the command can be stopped."""
        calls = []
        def boom():
            calls.append(1)
            raise RuntimeError("interrupted")
        out, gpid = self.hung_with(_ps_table=boom)
        self.assertIsInstance(out, RuntimeError)
        time.sleep(0.3)
        self.assertFalse(alive(self.oracle_pid), "the command kept running after an error at the first ps call")

    def test_a_normal_run_still_returns_its_json(self):
        res, err, code = realsite_board.run_json([sys.executable, "-c", "print('x'); print('{\"a\": 1}')"], timeout=20)
        self.assertEqual((res, err, code), ({"a": 1}, None, 0))


if __name__ == "__main__":
    unittest.main()
