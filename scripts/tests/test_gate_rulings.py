#!/usr/bin/env python3
"""GATE-RULINGS (scripts/gate/rulings.py): ruled board, campaign and anim movers, kept outside the batch file.

Batch 265 (2026-12-20): a ruled mover could only be accepted by editing the batch file, which broke resume.
A ruling clears a pixel / layout mover or an anim judge line of its kind; a correctness loss stays RED.

Pure Python standard library only (script-guards CI lane).
Run: python3 scripts/tests/test_gate_rulings.py
"""
import json
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

GATE = Path(__file__).resolve().parents[1] / "gate"
sys.path.insert(0, str(GATE))
import config  # noqa: E402
import gate  # noqa: E402
import rulings  # noqa: E402
import runner  # noqa: E402
import stages  # noqa: E402
from store import Store  # noqa: E402

SHA_A, SHA_B = "a" * 40, "b" * 40
BATCH = """
number = 9
base = "%s"
base_tree = "%s"
worktree = "/nonexistent/wt"
[[member]]
pr = 1
head = "%s"
movers = "none"
""" % (SHA_A, SHA_B, SHA_A)
BY = "https://github.com/o/r/pull/1#pullrequestreview-1"


def ruling(stage="board", key="news/x/1280x800", kind="frame", reason="toward Chrome 148 (judged on the PR)"):
    return '[[ruling]]\nstage = "%s"\nkey = "%s"\nkind = "%s"\nreason = "%s"\nby = "%s"\n' % (stage, key, kind, reason, BY)


RULING = ruling()


class Base(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="gate_rulings_"))
        self.store = Store(self.tmp / "store")
        (self.tmp / "store" / "rulings").mkdir(parents=True)
        cfg = self.tmp / "batch9.toml"
        cfg.write_text(BATCH, encoding="utf-8")
        self.cfg = cfg
        self.ctx = runner.Ctx(config.load(cfg), self.store, self.store.run_dir(9))

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def rule(self, text, fingerprint=None):
        head = 'fingerprint = "%s"\n' % (fingerprint or self.ctx.batch.digest)
        (self.tmp / "store" / "rulings" / "batch9.toml").write_text(head + text, encoding="utf-8")

    def times(self):
        return self.ctx.times.read_text(encoding="utf-8") if self.ctx.times.exists() else ""


class Format(unittest.TestCase):
    D = "abc123"

    def parse(self, text):
        return rulings.parse('fingerprint = "%s"\n' % self.D + text, self.D)

    def test_a_ruling_needs_stage_key_kind_reason_and_a_github_link(self):
        self.assertEqual(self.parse(RULING), [rulings.Ruling("board", "news/x/1280x800", "frame",
                                                             "toward Chrome 148 (judged on the PR)", BY)])
        for bad in (RULING.replace('reason = "toward Chrome 148 (judged on the PR)"\n', ""),   # no reason
                    RULING.replace(BY, "a chat message"),                                      # by is not a GitHub link
                    ruling(stage="wpt"),                                                       # not a ruled stage
                    ruling(kind="missing"), ruling(stage="anim", kind="red"),                  # correctness kinds
                    ruling(stage="campaign", kind="frame"),                                    # kind of another stage
                    RULING + 'extra = "x"\n', RULING + RULING, 'ruling = 3\n', 'not toml ['):
            with self.assertRaises(rulings.RulingsError, msg=bad):
                self.parse(bad)

    def test_a_file_for_another_config_is_refused_so_a_recut_does_not_inherit_it(self):
        with self.assertRaises(rulings.RulingsError):
            rulings.parse('fingerprint = "old"\n' + RULING, self.D)
        with self.assertRaises(rulings.RulingsError):
            rulings.parse(RULING, self.D)   # no fingerprint at all

    def test_no_file_is_no_rulings(self):
        self.assertEqual(rulings.load(Path("/nonexistent/rulings.toml"), self.D), [])


class Attribute(Base):
    def run_attr(self, movers, what="board", unstable=()):
        """Every mover changes at member #1, except those in `unstable` (no single member)."""
        key = lambda m: m.get("row") or m.get("case")
        bins = {"base": {}, "1": {key(m): 1 for m in movers if key(m) not in unstable}}
        field = "row" if what == "board" else "case"
        return stages.attribute(self.ctx, what, movers, lambda arm, binary: bins["base" if arm == "attr-base" else "1"],
                                lambda a, b: [{field: k} for k in sorted(set(a) | set(b)) if a.get(k) != b.get(k)])

    def test_an_unruled_mover_at_a_movers_none_member_is_red(self):
        self.assertFalse(self.run_attr([{"row": "news/x/1280x800", "why": "frame"}]))
        self.assertIn("RED board mover news/x/1280x800", self.times())

    def test_a_ruled_frame_mover_is_logged_ruled_and_the_stage_stays_green(self):
        self.rule(RULING)
        self.assertTrue(self.run_attr([{"row": "news/x/1280x800", "why": "frame"}]))
        self.assertIn("RULED board mover news/x/1280x800", self.times())
        self.assertIn(BY, self.times())
        self.assertNotIn("RED", self.times())

    def test_a_ruling_of_another_kind_does_not_clear_the_mover(self):
        self.rule(ruling(kind="layout"))
        self.assertFalse(self.run_attr([{"row": "news/x/1280x800", "why": "frame"}]))

    def test_a_missing_board_row_stays_red_with_a_ruling(self):
        for why in ("missing", "layout missing"):
            self.rule(RULING)
            self.assertFalse(self.run_attr([{"row": "news/x/1280x800", "why": why}]), why)
            self.assertIn("RULING IGNORED (correctness", self.times())

    def test_an_unstable_mover_stays_red_with_a_ruling(self):
        self.rule(RULING)
        self.assertFalse(self.run_attr([{"row": "news/x/1280x800", "why": "frame"}], unstable=("news/x/1280x800",)))
        self.assertIn("RULING IGNORED (correctness: no single member", self.times())

    def test_a_campaign_case_that_stopped_passing_stays_red_with_a_ruling(self):
        self.rule(ruling(stage="campaign", key="flex-gap", kind="diff"))
        lost = {"case": "flex-gap", "before": 0.1, "after": 0.9, "away": True, "pass_changed": True}
        self.assertFalse(self.run_attr([lost], what="campaign"))
        self.assertIn("RULING IGNORED", self.times())

    def test_a_campaign_diff_move_with_pass_unchanged_can_be_ruled(self):
        self.rule(ruling(stage="campaign", key="flex-gap", kind="diff"))
        moved = {"case": "flex-gap", "before": 0.1, "after": 0.3, "away": True, "pass_changed": False}
        self.assertTrue(self.run_attr([moved], what="campaign"))

    def test_a_ruling_on_one_row_does_not_cover_another(self):
        self.rule(RULING)
        self.assertFalse(self.run_attr([{"row": "news/x/1280x800", "why": "frame"}, {"row": "news/y/1280x800", "why": "frame"}]))
        self.assertIn("RED board mover news/y/1280x800", self.times())

    def test_an_unused_ruling_is_named(self):
        self.rule(RULING + ruling(key="news/z/1280x800"))
        self.assertTrue(self.run_attr([{"row": "news/x/1280x800", "why": "frame"}]))
        self.assertIn("RULING UNUSED: board news/z/1280x800", self.times())

    def test_the_file_is_read_fresh_so_a_resume_sees_a_ruling_added_after_the_red(self):
        self.assertFalse(self.run_attr([{"row": "news/x/1280x800", "why": "frame"}]))
        self.rule(RULING)
        self.assertTrue(self.run_attr([{"row": "news/x/1280x800", "why": "frame"}]))

    def test_a_ruling_for_another_config_stops_the_stage(self):
        self.rule(RULING, fingerprint="0123456789ab")
        with self.assertRaises(rulings.RulingsError):
            self.run_attr([{"row": "news/x/1280x800", "why": "frame"}])

    def test_a_run_dirs_own_file_wins_over_the_batch_file(self):
        self.rule(ruling(key="other"))
        own = runner.Ctx(self.ctx.batch, self.store, self.tmp / "store" / "runs" / "batch9b")
        (self.tmp / "store" / "rulings" / "batch9b.toml").write_text('fingerprint = "%s"\n' % self.ctx.batch.digest + RULING, encoding="utf-8")
        self.assertEqual([r.key for r in own.rulings()], ["news/x/1280x800"])


class Anim(Base):
    def run_leg(self, rows):
        import anim
        real = anim.run_leg
        anim.run_leg = lambda *a, **k: rows
        try:
            return stages.stage_anim(self.ctx)
        finally:
            anim.run_leg = real

    def test_a_ruled_judge_line_is_not_a_note_judge(self):
        self.rule(ruling(stage="anim", key="fade", kind="judge"))
        self.assertTrue(self.run_leg([("judge", "%-18s anim relayouts A 4 B 9; final frame differs" % "fade")]))
        self.assertIn("RULED anim fade", self.times())
        self.assertNotIn("NOTE-JUDGE", self.times())

    def test_a_failed_candidate_capture_stays_red_with_a_ruling(self):
        self.rule(ruling(stage="anim", key="spinner", kind="judge"))
        self.assertFalse(self.run_leg([("red", "%-18s candidate capture failed where develop's ran (failed A 0 B 2)" % "spinner")]))
        t = self.times()
        self.assertIn("RULING IGNORED (correctness: capture failed)", t)
        self.assertIn("RED anim spinner", t)


class Fingerprint(Base):
    def test_a_rulings_file_does_not_change_the_batch_digest(self):
        before = config.load(self.cfg).digest
        self.rule(RULING)
        self.assertEqual(config.load(self.cfg).digest, before)


class Bank(Base):
    def done(self):
        self.ctx.save({"config": self.ctx.batch.digest, "done": [n for n, _, _ in stages.stages(self.ctx.batch)], "results": {}})

    def test_bank_keeps_the_rulings_beside_the_baselines(self):
        self.rule(RULING)
        self.done()
        self.assertEqual(gate.main(["--store", str(self.tmp / "store"), "bank", str(self.cfg)]), 0)
        self.assertIn(RULING, (self.store.bank(9) / "rulings.toml").read_text(encoding="utf-8"))

    def test_bank_refuses_a_malformed_rulings_file(self):
        self.rule("[[ruling]]\nstage = 'board'\n")
        self.done()
        self.assertEqual(gate.main(["--store", str(self.tmp / "store"), "bank", str(self.cfg)]), 1)
        self.assertFalse(self.store.bank(9).exists())


if __name__ == "__main__":
    unittest.main()
