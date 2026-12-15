#!/usr/bin/env python3
"""Known-flake reruns in the gate tool (scripts/gate/flaky.py): one rerun by exact name for a failure on
scripts/gate/known-flaky.txt, a NOTE when it passes, RED when it fails again or is not on the list, and
counts that add the rerun's passes.

Pure Python standard library only (script-guards CI lane). Run: python3 scripts/tests/test_gate_flaky.py
"""
import sys
import tempfile
import unittest
from pathlib import Path

GATE = Path(__file__).resolve().parents[1] / "gate"
sys.path.insert(0, str(GATE))
import flaky  # noqa: E402
import linux  # noqa: E402
import stages  # noqa: E402

FST = "frame_stage_timer_tests::a_frame_documents_relayout_books_each_stage_on_the_page_thread"
KNOWN = {FST: "FLK-FST"}


def failed_log(passed, failed_names):
    lines = ["test %s ... FAILED" % n for n in failed_names]
    lines.append("test result: FAILED. %d passed; %d failed; 1 ignored; 0 measured; 0 filtered out" % (passed, len(failed_names)))
    return "\n".join(lines)


def ok_log(name):
    return "test %s ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 3082 filtered out" % name


class Ctx:
    def __init__(self, root, answers, batch=150):
        self.dir, self.answers, self.calls, self.notes, self.logs = Path(root), answers, [], [], {}
        (self.dir / "logs").mkdir(parents=True, exist_ok=True)
        self.store = type("S", (), {"root": Path(root) / "store"})()
        self.batch = type("B", (), {"number": batch})()

    def cargo(self, name, args, timeout_s=3600, env=None):
        self.calls.append((name, args))
        rc, text = self.answers[name]
        self.logs[name] = text
        return rc

    def logtext(self, name):
        return self.logs.get(name, "")

    def note(self, msg):
        self.notes.append(msg)

    def log(self, msg, stamp=True):
        self.notes.append(msg)


class Reruns(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()

    def tearDown(self):
        self.tmp.cleanup()

    def test_the_list_names_flk_fst(self):
        self.assertEqual(flaky.load().get(FST), "FLK-FST")

    def test_a_known_flake_that_passes_its_one_rerun_is_a_note_and_counts(self):
        ctx = Ctx(self.tmp.name, {"headless-mac": (101, failed_log(266, [FST])), "headless-mac-rerun0": (0, ok_log(FST))})
        args = linux.HEADLESS + " -- --exact a::b " + FST
        self.assertFalse(ctx.cargo("headless-mac", args) == 0)
        self.assertTrue(flaky.rerun(ctx, "headless-mac", args, KNOWN))
        self.assertEqual(ctx.calls[-1], ("headless-mac-rerun0", linux.HEADLESS + " -- --exact " + FST))
        self.assertTrue(any(n.startswith("NOTE headless-mac: known flake") and "FLK-FST" in n for n in ctx.notes), ctx.notes)
        self.assertEqual(flaky.count_passed(ctx, "headless-mac"), 267)   # 266 on the FAILED line + 1 rerun

    def test_a_second_failure_is_red(self):
        ctx = Ctx(self.tmp.name, {"headless-mac": (101, failed_log(266, [FST])), "headless-mac-rerun0": (101, failed_log(0, [FST]))})
        ctx.cargo("headless-mac", linux.HEADLESS)
        self.assertFalse(flaky.rerun(ctx, "headless-mac", linux.HEADLESS, KNOWN))
        self.assertTrue(any(n.startswith("RED headless-mac: known flake") for n in ctx.notes), ctx.notes)
        self.assertEqual(flaky.count_passed(ctx, "headless-mac"), 0)    # no recovery: FAILED counts nothing

    def test_a_failure_not_on_the_list_is_not_rerun(self):
        ctx = Ctx(self.tmp.name, {"headless": (101, failed_log(3000, [FST, "x::y"]))})
        ctx.cargo("headless", "test -p rustkit-engine --features headless --lib -- --skip r1")
        self.assertFalse(flaky.rerun(ctx, "headless", "test -p rustkit-engine --features headless --lib -- --skip r1", KNOWN))
        self.assertEqual(len(ctx.calls), 1)

    def test_a_suite_stage_reruns_a_known_flake(self):
        ctx = Ctx(self.tmp.name, {"headless": (101, failed_log(3012, [FST])), "headless-rerun0": (0, ok_log(FST))})
        run = stages.suite("headless", "test -p rustkit-engine --features headless --lib -- --skip computed_read_tests::r1_cases", 60)
        self.assertTrue(run(ctx))
        self.assertEqual(ctx.calls[-1][1], "test -p rustkit-engine --features headless --lib -- --exact " + FST)
        self.assertEqual(flaky.count_passed(ctx, "headless"), 3013)


class TalosHold(unittest.TestCase):
    """#1554 R1 HOLD (Talos) and Prometheus's nits."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()

    def tearDown(self):
        self.tmp.cleanup()

    def test_an_entry_without_a_row_id_is_refused(self):
        p = Path(self.tmp.name) / "list.txt"
        p.write_text("# c\n%s  FLK-FST\n" % FST, encoding="utf-8")
        self.assertEqual(flaky.load(p), {FST: "FLK-FST"})
        for bad in ("some::test\n", "some::test  ?\n", "some::test  flk-fst\n", "some::test  FLK-FST extra\n"):
            p.write_text(bad, encoding="utf-8")
            with self.assertRaises(flaky.FlakyListError):
                flaky.load(p)

    def test_a_flake_recovered_in_3_of_the_last_5_batches_is_red(self):
        args = linux.HEADLESS + " -- --exact " + FST
        for batch, want in ((150, True), (152, True), (153, True), (154, False)):
            ctx = Ctx(self.tmp.name, {"headless-mac": (101, failed_log(266, [FST])), "headless-mac-rerun0": (0, ok_log(FST))}, batch)
            ctx.cargo("headless-mac", args)
            got = flaky.rerun(ctx, "headless-mac", args, KNOWN)
            if batch == 153:
                # 150, 152, 153 = 3 of the last 5 (149..153)
                self.assertFalse(got)
                self.assertTrue(any("flaky has become failing" in n for n in ctx.notes), ctx.notes)
                continue
            if batch == 154:
                self.assertFalse(got)   # 150, 152, 153, 154 are all within 150..154
                continue
            self.assertTrue(got, ctx.notes)
        rows = (Path(self.tmp.name) / "store/flaky-recoveries.jsonl").read_text(encoding="utf-8").splitlines()
        self.assertEqual(len(rows), 4)
        # far enough on, the old recoveries age out
        ctx = Ctx(self.tmp.name, {"headless-mac": (101, failed_log(266, [FST])), "headless-mac-rerun0": (0, ok_log(FST))}, 160)
        ctx.cargo("headless-mac", args)
        self.assertTrue(flaky.rerun(ctx, "headless-mac", args, KNOWN), ctx.notes)

    def test_the_r1_rerun_drops_the_r1_cases_filter(self):
        r1 = "test -p rustkit-engine --features headless --lib computed_read_tests::r1_cases"
        self.assertEqual(flaky.flags_only(r1), "test -p rustkit-engine --features headless --lib")
        self.assertEqual(flaky.flags_only(linux.HEADLESS + " -- --skip x"), linux.HEADLESS)
        ctx = Ctx(self.tmp.name, {"r1": (101, failed_log(0, [FST])), "r1-rerun0": (0, ok_log(FST))})
        ctx.cargo("r1", r1)
        self.assertTrue(flaky.rerun(ctx, "r1", r1, KNOWN))
        self.assertEqual(ctx.calls[-1][1], "test -p rustkit-engine --features headless --lib -- --exact " + FST)

    def test_a_stale_sidecar_from_an_earlier_attempt_does_not_count(self):
        ctx = Ctx(self.tmp.name, {"headless": (0, "test result: ok. 3013 passed; 0 failed; 66 ignored; 0 measured; 0 filtered out")})
        (Path(self.tmp.name) / "logs/headless.flaky.json").write_text('{"recovered": ["x"]}', encoding="utf-8")
        run = stages.suite("headless", "test -p rustkit-engine --features headless --lib", 60)
        self.assertTrue(run(ctx))
        self.assertEqual(flaky.count_passed(ctx, "headless"), 3013)

    def test_two_listed_failures_where_the_second_fails_again_is_red_with_no_sidecar(self):
        known = {FST: "FLK-FST", "b::two": "FLK-TWO"}
        ctx = Ctx(self.tmp.name, {"headless-mac": (101, failed_log(265, [FST, "b::two"])),
                                  "headless-mac-rerun0": (0, ok_log(FST)), "headless-mac-rerun1": (101, failed_log(0, ["b::two"]))})
        ctx.cargo("headless-mac", linux.HEADLESS)
        self.assertFalse(flaky.rerun(ctx, "headless-mac", linux.HEADLESS, known))
        self.assertFalse((Path(self.tmp.name) / "logs/headless-mac.flaky.json").exists())
        self.assertEqual(flaky.count_passed(ctx, "headless-mac"), 0)


if __name__ == "__main__":
    unittest.main()
