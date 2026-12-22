#!/usr/bin/env python3
"""LINUX-HEADLESS-OFFLOAD: the gate takes the engine's headless suite from the Linux stage's verdict.

When a batch config names `linux_seat`, the gate's `engine` stage replaces the `headless` and `r1`
suites: it waits for the Linux stage's `linux-verdict` post for the candidate's TREE, fails the batch
on a Linux test RED, falls back to today's full Mac suites when no verdict comes or the Linux apply
failed, and on GREEN runs on the Mac exactly the tests the Linux port does not have (the Mac's
`--list` minus the verdict's), bounded. Without `linux_seat` nothing changes.

Pure Python standard library only. Run: python3 scripts/tests/test_gate_linux.py (CI's script-guards
job runs every scripts/tests/test_*.py).
"""
import base64
import gzip
import json
import sys
import tempfile
import unittest
from pathlib import Path

GATE = Path(__file__).resolve().parents[1] / "gate"
sys.path.insert(0, str(GATE))
import config  # noqa: E402
import linux  # noqa: E402
import stages  # noqa: E402

SHA_A, SHA_B, TREE = "a" * 40, "b" * 40, "c" * 40
SEAT = "box-1.talos"


def cfg(extra=""):
    return config.parse("""
number = 9
base = "%s"
base_tree = "%s"
worktree = "/nonexistent/wt"
%s
[floors]
engine_linux = 3
engine_mac = 2
[[member]]
pr = 1
head = "%s"
""" % (SHA_A, SHA_B, extra, SHA_A))


def _tests_gz(names):
    return base64.b64encode(gzip.compress("\n".join(sorted(names)).encode())).decode()


def verdict(tree=TREE, status="GREEN", engine_tests=("a::one", "a::two", "b::three"), passed=3, new=()):
    return {"type": "linux-verdict", "from": "talos", "batch": "batch-9", "candidate": SHA_B, "candidate_tree": tree,
            "status": status, "suites": {"engine": {"passed": passed, "failed": 1, "new": list(new)}},
            "engine_tests_gz_b64": _tests_gz(engine_tests)}


def post(streams, writer, data, seq):
    with open(Path(streams) / (writer + ".jsonl"), "a", encoding="utf-8") as f:
        f.write(json.dumps({"seq": seq, "writer": writer, "ts": "2026-11-29T22:%02d:00Z" % seq, "kind": "broadcast",
                            "id": "id%d" % seq, "data": data}) + "\n")


MAC_LIST = "a::one: test\na::two: test\nb::three: test\nmac::glyph: test\nmac::coverage: test\n\n5 tests, 0 benchmarks\n"


class FakeCtx:
    """The gate context's surface the engine stage uses: cargo runs are recorded and answered."""

    def __init__(self, batch, root, answers):
        self.batch, self.dir, self.answers, self.calls, self.notes, self.logs = batch, Path(root), answers, [], [], {}
        (self.dir / "logs").mkdir(parents=True, exist_ok=True)

    def cargo(self, name, args, timeout_s=3600, env=None):
        self.calls.append((name, args))
        rc, text = self.answers.get(name, (0, "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out"))
        self.logs[name] = text
        return rc

    def logtext(self, name):
        return self.logs.get(name, "")

    def note(self, msg):
        self.notes.append(msg)

    def log(self, msg, stamp=True):
        self.notes.append(msg)


class Verdicts(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.streams = Path(self.tmp.name)

    def tearDown(self):
        self.tmp.cleanup()

    def test_the_verdict_for_the_candidates_tree_is_found_and_the_latest_wins(self):
        post(self.streams, SEAT, verdict(tree="d" * 40), 1)
        post(self.streams, SEAT, verdict(status="RED"), 2)
        post(self.streams, SEAT, verdict(), 3)
        post(self.streams, "mac-2.atlas", dict(verdict(), status="RED"), 4)  # another seat's never counts
        post(self.streams, SEAT, {"type": "status", "message": "not a verdict"}, 5)
        self.assertEqual(linux.find_verdict(self.streams, SEAT, TREE)["status"], "GREEN")
        self.assertIsNone(linux.find_verdict(self.streams, SEAT, "e" * 40))

    def test_the_test_list_round_trips(self):
        self.assertEqual(linux.verdict_tests(verdict()), {"a::one", "a::two", "b::three"})
        self.assertEqual(linux.parse_list(MAC_LIST), {"a::one", "a::two", "b::three", "mac::glyph", "mac::coverage"})

    def test_the_mac_only_set_is_bounded(self):
        mac = linux.parse_list(MAC_LIST)
        self.assertEqual(linux.mac_only(mac, linux.verdict_tests(verdict()), 100), (["mac::coverage", "mac::glyph"], ""))
        names, why = linux.mac_only(mac, mac, 100)
        self.assertIsNone(names)
        self.assertIn("empty", why)
        names, why = linux.mac_only(mac, set(), 2)
        self.assertIsNone(names)
        self.assertIn("5 > 2", why)


class ExchangeClone(unittest.TestCase):
    """Aftermath: no `null`; the Linux wait pulls a read-only exchange clone (git), and a broken clone stops the wait."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self._which = linux.shutil.which
        linux.shutil.which = lambda name: None

    def tearDown(self):
        linux.shutil.which = self._which
        self.tmp.cleanup()

    def test_a_failing_pull_is_logged_and_three_in_a_row_end_the_wait(self):
        ex = Path(self.tmp.name) / "exchange-ro"
        (ex / ".git").mkdir(parents=True)       # looks like a clone, but git pull fails
        (ex / "streams").mkdir()
        b = cfg('linux_seat = "%s"\nlinux_exchange = "%s"\nlinux_wait_s = 3600' % (SEAT, ex))
        ctx = FakeCtx(b, Path(self.tmp.name), {})
        ctx._waits = {"load": 0.0, "lock": 0.0, "hid": 0.0, "linux": 0.0}
        self.assertIsNone(linux.wait_for_verdict(ctx, TREE, 0))
        fails = [n for n in ctx.notes if "exchange pull failed" in n]
        self.assertEqual(len(fails), linux.PULL_FAILS_MAX)
        self.assertIn("rc ", fails[0])
        self.assertTrue(any("no verdict can arrive" in n for n in ctx.notes), ctx.notes)


class EngineStage(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.streams = Path(self.tmp.name) / "streams"
        self.streams.mkdir()
        self.batch = cfg('linux_seat = "%s"\nlinux_exchange = "%s"\nlinux_wait_s = 0' % (SEAT, self.streams.parent))

    def tearDown(self):
        self.tmp.cleanup()

    def run_stage(self, answers=None):
        ctx = FakeCtx(self.batch, Path(self.tmp.name) / "run", answers or {})
        ok = linux.stage_engine(ctx, tree=TREE, poll_s=0)
        return ok, ctx

    def test_without_a_linux_seat_the_stage_list_is_as_before(self):
        names = [n for n, _, _ in stages.stages(cfg())]
        self.assertIn("headless", names)
        self.assertIn("r1", names)
        self.assertNotIn("engine", names)
        offload = [n for n, _, _ in stages.stages(self.batch)]
        self.assertIn("engine", offload)
        self.assertNotIn("headless", offload)
        self.assertNotIn("r1", offload)

    def test_with_a_linux_seat_the_engine_stage_runs_after_everything_that_does_not_need_the_verdict(self):
        names = [n for n, _, _ in stages.stages(self.batch)]
        self.assertEqual(names[-2:], ["engine", "counts"])
        self.assertLess(names.index("campaign"), names.index("engine"))
        self.assertLess(names.index("app1"), names.index("engine"))
        full = [n for n, _, _ in stages.stages(cfg('linux_seat = "s"\ntier = "full"'))]
        self.assertEqual(full[-3:], ["engine", "counts", "realwindow"])
        self.assertLess(full.index("test262"), full.index("engine"))
        plain = [n for n, _, _ in stages.stages(cfg())]
        self.assertLess(plain.index("counts"), plain.index("campaign"))   # without the offload, as before

    def test_the_verdict_wait_is_booked_as_a_wait(self):
        ctx = FakeCtx(self.batch, Path(self.tmp.name), {})
        ctx._waits = {"load": 0.0, "lock": 0.0, "hid": 0.0, "linux": 0.0}
        self.batch.linux_wait_s = 0
        self.assertIsNone(linux.wait_for_verdict(ctx, TREE, 0))
        self.assertGreaterEqual(ctx._waits["linux"], 0.0)
        self.assertTrue(any("NOT found" in n for n in ctx.notes), ctx.notes)

    def test_a_stopped_verdict_keeps_the_wait_going_for_a_later_one(self):
        # A STOPPED verdict means the Linux side could not test (batch 151: its own tool's apply
        # failed, twice), not that the batch is bad; a later verdict for the same tree replaces it
        # (find_verdict takes the latest). The wait goes on to linux_wait_s for one. Atlas row,
        # 2026-11-30. The exchange sync is switched off: a test must not touch a real exchange.
        import threading
        from unittest import mock
        post(self.streams, SEAT, verdict(status="STOPPED"), 1)
        self.batch.linux_wait_s = 10
        ctx = FakeCtx(self.batch, Path(self.tmp.name), {})
        later = threading.Timer(0.3, lambda: post(self.streams, SEAT, verdict(), 2))
        later.start()
        try:
            with mock.patch.object(linux.shutil, "which", return_value=None):
                v = linux.wait_for_verdict(ctx, TREE, 0.05)
        finally:
            later.cancel()
        self.assertEqual(v["status"], "GREEN", ctx.notes)
        # With nothing later, the wait ends at linux_wait_s with the STOPPED one (and the stage
        # falls back, as before).
        post(self.streams, SEAT, verdict(status="STOPPED"), 3)
        self.batch.linux_wait_s = 0.2
        with mock.patch.object(linux.shutil, "which", return_value=None):
            v = linux.wait_for_verdict(ctx, TREE, 0.05)
        self.assertEqual(v["status"], "STOPPED")
        self.assertTrue(any("STOPPED" in n for n in ctx.notes), ctx.notes)

    def test_green_runs_exactly_the_mac_only_tests(self):
        post(self.streams, SEAT, verdict(), 1)
        ok, ctx = self.run_stage({"headless-mac-list": (0, MAC_LIST),
                                  "headless-mac": (0, "test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out")})
        self.assertTrue(ok, ctx.notes)
        names = [c[0] for c in ctx.calls]
        self.assertEqual(names, ["headless-mac-list", "headless-mac"])
        run = ctx.calls[1][1]
        self.assertIn("--exact", run)
        self.assertIn("mac::glyph", run)
        self.assertNotIn("a::one", run)
        saved = json.loads((ctx.dir / "linux-verdict.json").read_text(encoding="utf-8"))
        self.assertEqual(saved["candidate_tree"], TREE)

    def test_a_linux_test_red_fails_the_batch(self):
        post(self.streams, SEAT, verdict(status="RED", new=["a::two"]), 1)
        ok, ctx = self.run_stage()
        self.assertFalse(ok)
        self.assertEqual(ctx.calls, [])
        self.assertTrue(any("a::two" in n for n in ctx.notes), ctx.notes)

    def test_no_verdict_or_an_apply_failure_falls_back_to_the_full_mac_suites(self):
        ok, ctx = self.run_stage()  # nothing posted, linux_wait_s = 0
        self.assertTrue(ok)
        self.assertEqual([c[0] for c in ctx.calls], ["headless", "r1"])
        self.assertTrue(any("FALLBACK" in n for n in ctx.notes), ctx.notes)
        post(self.streams, SEAT, verdict(status="STOPPED"), 1)
        ok, ctx = self.run_stage()
        self.assertEqual([c[0] for c in ctx.calls], ["headless", "r1"])

    def test_a_mac_only_set_out_of_bounds_falls_back(self):
        # A stale or empty Linux list makes every Mac test look Mac-only: past the bound, the gate
        # does not trust it and runs the full Mac suites.
        self.batch.linux_mac_only_max = 3
        post(self.streams, SEAT, verdict(engine_tests=()), 1)
        ok, ctx = self.run_stage({"headless-mac-list": (0, MAC_LIST)})
        self.assertTrue(ok)
        self.assertEqual([c[0] for c in ctx.calls], ["headless-mac-list", "headless", "r1"])
        self.assertTrue(any("FALLBACK" in n and "5 > 3" in n for n in ctx.notes), ctx.notes)



class Floors(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.batch = cfg('linux_seat = "%s"' % SEAT)  # floors: engine_linux 3, engine_mac 2

    def tearDown(self):
        self.tmp.cleanup()

    def counts(self, logs, verdict_doc=None):
        ctx = FakeCtx(self.batch, Path(self.tmp.name), {})
        ctx.logs.update(logs)
        if verdict_doc is not None:
            (ctx.dir / "linux-verdict.json").write_text(json.dumps(verdict_doc), encoding="utf-8")
        return stages.stage_counts(ctx), ctx

    def test_offloaded_floors_read_the_verdict_and_the_mac_only_run(self):
        ok, ctx = self.counts({"headless-mac": "test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out"}, verdict(passed=3))
        self.assertTrue(ok, ctx.notes)
        ok, ctx = self.counts({"headless-mac": "test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out"}, verdict(passed=2))
        self.assertFalse(ok, "a Linux engine count below its floor must fail")
        ok, ctx = self.counts({"headless-mac": "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out"}, verdict(passed=3))
        self.assertFalse(ok, "a Mac-only count below its floor must fail")

    def test_after_a_fallback_the_full_mac_suites_meet_both_floors_together(self):
        ok, ctx = self.counts({"headless": "test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out", "r1": "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out"})
        self.assertTrue(ok, ctx.notes)
        self.assertTrue(any("fallback" in n for n in ctx.notes), ctx.notes)
        ok, ctx = self.counts({"headless": "test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out", "r1": "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out"})
        self.assertFalse(ok)

    def test_with_an_engine_floor_the_fallback_is_held_to_it_and_the_offload_ignores_it(self):
        # batch 149: the lists overlap but do not partition (Linux 2888 + Mac-only 267 > the Mac's 3016),
        # so the full Mac suites after a fallback meet the full-Mac `engine` floor, not the sum
        self.batch.floors["engine"] = 4
        self.batch.floors["engine_linux"] = 30
        full = {"headless": "test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out",
                "r1": "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out"}
        ok, ctx = self.counts(full)
        self.assertTrue(ok, ctx.notes)
        self.assertTrue(any("floor engine = 4" in n for n in ctx.notes), ctx.notes)
        ok, ctx = self.counts({**full, "r1": "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out"})
        self.assertFalse(ok)
        self.batch.floors["engine_linux"] = 3
        ok, ctx = self.counts({"headless-mac": "test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out"}, verdict(passed=3))
        self.assertTrue(ok, ctx.notes)


if __name__ == "__main__":
    unittest.main()
