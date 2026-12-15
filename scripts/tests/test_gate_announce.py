#!/usr/bin/env python3
"""The gate tool's Linux announce hook (scripts/gate/announce.py): after the merges of a batch with
linux_seat and linux_announce, push batch/<N> (never forced), verify it with ls-remote, and post the
linux-verdict request on the exchange; every failure is a note, not a red.

Pure Python standard library only (script-guards CI lane). Run: python3 scripts/tests/test_gate_announce.py
"""
import subprocess
import sys
import unittest
from pathlib import Path

GATE = Path(__file__).resolve().parents[1] / "gate"
sys.path.insert(0, str(GATE))
import announce  # noqa: E402
import config  # noqa: E402

SHA, TREE, OTHER = "c" * 40, "d" * 40, "e" * 40


def batch(extra='linux_seat = "lane-0a1b2c.talos"\nlinux_announce = true'):
    return config.parse("""
number = 156
base = "%s"
base_tree = "%s"
worktree = "/nonexistent/wt"
%s
[[member]]
pr = 1564
head = "%s"
[[member]]
pr = 1565
head = "%s"
""" % ("a" * 40, "b" * 40, extra, "1" * 40, "2" * 40))


class Ctx:
    def __init__(self, b):
        self.batch, self.wt, self.notes = b, Path("/nonexistent/wt"), []

    def note(self, msg):
        self.notes.append(msg)

    def log(self, msg, stamp=True):
        self.notes.append(msg)


class FakeRun:
    """Answers git ls-remote / push and null broadcast; records the calls."""

    def __init__(self, remote=None, push_rc=0, post_rc=0):
        self.remote, self.push_rc, self.post_rc, self.calls = remote, push_rc, post_rc, []

    def __call__(self, argv, **kw):
        self.calls.append(argv)
        if argv[:1] == ["git"] and "ls-remote" in argv:
            out = "%s\trefs/heads/batch/156\n" % self.remote if self.remote else ""
            return subprocess.CompletedProcess(argv, 0, out, "")
        if argv[:1] == ["git"] and "push" in argv:
            if not self.push_rc:
                self.remote = argv[-1].split(":")[0]
            return subprocess.CompletedProcess(argv, self.push_rc, "", "rejected" if self.push_rc else "")
        if argv[:1] == ["null"]:
            return subprocess.CompletedProcess(argv, self.post_rc, "", "")
        raise AssertionError(argv)


class Announce(unittest.TestCase):
    def setUp(self):
        self._run, self._which = announce.RUN, announce.shutil.which
        announce.shutil.which = lambda name: "/usr/local/bin/null"

    def tearDown(self):
        announce.RUN, announce.shutil.which = self._run, self._which

    def test_off_unless_configured(self):
        announce.RUN = fake = FakeRun()
        self.assertFalse(announce.announce(Ctx(batch('linux_seat = "lane-0a1b2c.talos"')), SHA, TREE))
        self.assertFalse(announce.announce(Ctx(batch("linux_announce = true")), SHA, TREE))
        self.assertEqual(fake.calls, [])

    def test_pushes_verifies_and_requests_the_verdict(self):
        announce.RUN = fake = FakeRun()
        ctx = Ctx(batch())
        self.assertTrue(announce.announce(ctx, SHA, TREE), ctx.notes)
        push = [c for c in fake.calls if "push" in c][0]
        self.assertEqual(push[-1], "%s:refs/heads/batch/156" % SHA)
        self.assertNotIn("--force", push)
        self.assertNotIn("-f", push)
        post = [c for c in fake.calls if c[0] == "null"][0]
        self.assertEqual(post[post.index("--to") + 1], "talos")
        msg = post[post.index("-m") + 1]
        self.assertIn("tree %s" % TREE, msg)
        self.assertIn("#1564, #1565", msg)
        self.assertTrue(msg.startswith("TALOS: batch/156 pushed"))

    def test_an_existing_branch_at_another_sha_is_not_forced(self):
        announce.RUN = fake = FakeRun(remote=OTHER)
        ctx = Ctx(batch())
        self.assertFalse(announce.announce(ctx, SHA, TREE))
        self.assertFalse(any("push" in c for c in fake.calls))
        self.assertFalse(any(c[0] == "null" for c in fake.calls))

    def test_a_branch_already_at_the_candidate_still_gets_the_request(self):
        announce.RUN = fake = FakeRun(remote=SHA)
        self.assertTrue(announce.announce(Ctx(batch()), SHA, TREE))
        self.assertFalse(any("push" in c for c in fake.calls))

    def test_failures_are_notes_not_exceptions(self):
        announce.RUN = FakeRun(push_rc=1)
        ctx = Ctx(batch())
        self.assertFalse(announce.announce(ctx, SHA, TREE))
        self.assertTrue(any("push of refs/heads/batch/156 failed" in n for n in ctx.notes), ctx.notes)
        announce.RUN = FakeRun(post_rc=1)
        ctx = Ctx(batch())
        self.assertFalse(announce.announce(ctx, SHA, TREE))
        self.assertTrue(any("exchange post failed" in n for n in ctx.notes), ctx.notes)
        announce.shutil.which = lambda name: None
        announce.RUN = FakeRun()
        ctx = Ctx(batch())
        self.assertFalse(announce.announce(ctx, SHA, TREE))
        self.assertTrue(any("no `null` CLI" in n for n in ctx.notes), ctx.notes)


if __name__ == "__main__":
    unittest.main()
