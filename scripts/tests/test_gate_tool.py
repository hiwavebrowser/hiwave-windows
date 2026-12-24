#!/usr/bin/env python3
"""GATE-TOOL (scripts/gate/): the batch gate's config, store, readers, alarm, timing, known failures and
preflight, without cargo or a browser.

Pure Python standard library only (script-guards CI lane).
Run: python3 scripts/tests/test_gate_tool.py
"""
import json
import os
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

GATE = Path(__file__).resolve().parents[1] / "gate"
sys.path.insert(0, str(GATE))
import alarm  # noqa: E402
import config  # noqa: E402
import known  # noqa: E402
import numeq  # noqa: E402
import parse  # noqa: E402
import runner  # noqa: E402
import stages  # noqa: E402
from store import Store, missing  # noqa: E402

SHA_A, SHA_B = "a" * 40, "b" * 40


def cfg(extra="", member_tier="light", movers="none"):
    return config.parse("""
number = 9
base = "%s"
base_tree = "%s"
worktree = "/nonexistent/wt"
%s
[floors]
engine = 10
[[member]]
pr = 1
head = "%s"
tier = "%s"
movers = "%s"
""" % (SHA_A, SHA_B, extra, SHA_A, member_tier, movers))


class Config(unittest.TestCase):
    def test_the_example_batch_parses_as_a_full_batch_with_one_mover_member(self):
        b = config.load(GATE / "example-batch144.toml")
        self.assertEqual((b.number, b.previous, b.tier), (144, 143, "full"))
        self.assertEqual(b.movers_allowed(), {1514})
        self.assertEqual(b.members[0].tests[0].passed, 4)
        self.assertEqual(b.members[1].pytests[0].file, "scripts/tests/test_flight_diff.py")

    def test_the_tier_is_the_highest_members_and_light_runs_no_full_stage(self):
        light = cfg()
        self.assertEqual(light.tier, "light")
        names = [n for n, _, _ in stages.stages(light)]
        self.assertIn("campaign", names)
        for full in ("board", "ab", "anim", "wpt", "test262", "realwindow"):
            self.assertNotIn(full, names)
        self.assertEqual(cfg(member_tier="full").tier, "full")
        self.assertIn("realwindow", [n for n, _, _ in stages.stages(cfg(member_tier="full"))])
        self.assertEqual(cfg('tier = "full"').tier, "full")

    def test_a_member_resolve_reaches_the_member_and_does_not_set_allow_draft(self):
        # Batch 173 (2026-12-04): Member was built with `resolve` as a positional argument after allow_draft and
        # allow_no_r1 were added before it, so the resolve dict landed in allow_draft and resolve stayed empty: the
        # dry run stopped on a conflict the config resolves, and a member with a resolve passed preflight as a draft.
        with tempfile.TemporaryDirectory() as d:
            d = Path(d)
            (d / "res").mkdir()
            (d / "res" / "lib.rs").write_text("x\n", encoding="utf-8")
            text = ('number = 9\nbase = "%s"\nbase_tree = "%s"\nworktree = "/nonexistent/wt"\n'
                    '[[member]]\npr = 1\nhead = "%s"\n'
                    '  [member.resolve]\n  "crates/x/src/lib.rs" = "res/lib.rs"\n') % (SHA_A, SHA_B, SHA_A)
            (d / "b.toml").write_text(text, encoding="utf-8")
            m = config.load(d / "b.toml").members[0]
            self.assertEqual(m.resolve, {"crates/x/src/lib.rs": d / "res" / "lib.rs"})
            self.assertIs(m.allow_draft, False)
            self.assertIs(m.allow_no_r1, False)

    def test_a_short_sha_a_repeated_pr_and_an_unknown_tier_are_refused(self):
        with self.assertRaises(config.ConfigError):
            config.parse('number = 1\nbase = "abc"\nbase_tree = "%s"\nworktree = "x"\n[[member]]\npr = 1\nhead = "%s"\n' % (SHA_B, SHA_A))
        with self.assertRaises(config.ConfigError):
            config.parse(('number = 1\nbase = "%s"\nbase_tree = "%s"\nworktree = "x"\n' % (SHA_A, SHA_B))
                         + ('[[member]]\npr = 1\nhead = "%s"\n' % SHA_A) * 2)
        with self.assertRaises(config.ConfigError):
            cfg(member_tier="medium")

    def test_skipped_stages_are_left_out(self):
        self.assertNotIn("app1", [n for n, _, _ in stages.stages(cfg('stages_skip = ["app1"]'))])

    # DETERMINISTIC-AB (Atlas 2026-11-30): the A/B's clock is a batch setting, the real clock until a batch
    # side by side has shown the pinned one's flake count and wall time.
    def test_the_ab_clock_is_real_by_default_and_an_unknown_one_is_refused(self):
        self.assertEqual(cfg().ab_clock, "real")
        for clock in ("real", "pinned", "both"):
            self.assertEqual(cfg('ab_clock = "%s"' % clock).ab_clock, clock)
        with self.assertRaises(config.ConfigError):
            cfg('ab_clock = "virtual"')

    def test_the_ab_capture_pins_the_clock_only_when_asked(self):
        real = stages.ab_capture_cmd("pc", "https://a.test/", Path("f.ppm"), pinned=False)
        pinned = stages.ab_capture_cmd("pc", "https://a.test/", Path("f.ppm"), pinned=True)
        self.assertNotIn("--deterministic-clock", real)
        self.assertEqual(pinned, real + ["--deterministic-clock"])

    def test_both_clocks_judge_the_real_table_and_keep_the_pinned_one_beside_it(self):
        self.assertEqual(stages.ab_passes(cfg()), [("ab", False)])
        self.assertEqual(stages.ab_passes(cfg('ab_clock = "pinned"')), [("ab", True)])
        # The first pass is the judged one; the pinned pass is reported beside it with its own frames.
        self.assertEqual(stages.ab_passes(cfg('ab_clock = "both"')), [("ab", False), ("ab-pinned", True)])

    # Talos's R1 on #1533: a pinned table says its clock in the table itself, and each pass ends with one
    # counted line (movers, failed captures, wall time), so `both` can be decided from two lines.
    def test_a_pinned_table_says_its_clock_and_each_pass_ends_with_its_counts(self):
        class Ctx:
            def __init__(self, d):
                self.dir, self.notes = Path(d), []
            def note(self, msg):
                self.notes.append(msg)
        with tempfile.TemporaryDirectory() as d:
            ctx = Ctx(d)
            pinned = stages.ab_pass(ctx, [], "A", "B", "ab-pinned", True)
            real = stages.ab_pass(ctx, [], "A", "B", "ab", False)
            self.assertEqual(pinned.read_text(encoding="utf-8").splitlines()[-1], "clock: pinned")
            self.assertEqual(parse.ab_rows(pinned.read_text(encoding="utf-8")), [])  # the clock line is not a row
            self.assertNotIn("clock", real.read_text(encoding="utf-8"))  # the real table stays as it was
        self.assertRegex(ctx.notes[0], r"^ab-pinned: clock pinned, movers 0, failed 0, \d+ s$")
        t = ("netflix      within A 0.00%  within B 0.00%  across 0.31% 0.31% 0.31% 0.31%  failed: 0\n"
             "walmart      within A 98.37%  within B 0.00%  across 88.72% 88.72% 32.84% 32.84%  failed: 1\n"
             "cnn          within A n/a%  within B n/a%  across n/a% n/a% n/a% n/a%  failed: 4\n")
        self.assertEqual(stages.ab_summary("ab", False, t, 512.4), "ab: clock real, movers 1 (netflix), failed 5, 512 s")


class ScriptsStage(unittest.TestCase):
    # Rule 13 (Talos's R1 on #1533): tools/site_ab/tests had no runner. The gate's scripts stage runs it
    # beside tools/stress/tests, and CI runs it through scripts/tests/test_site_ab_tool.py with numpy.
    def test_the_scripts_stage_runs_the_site_ab_tests(self):
        class Ctx:
            def __init__(self):
                self.argvs, self.notes = [], []
            def sh(self, name, argv, timeout_s=None):
                self.argvs.append(argv)
                return 0
            def logtext(self, name):
                return "1 passed in 0.1s"
            def note(self, msg):
                self.notes.append(msg)
        ctx = Ctx()
        self.assertTrue(stages.stage_scripts(ctx))
        self.assertIn("tools/site_ab/tests", [a[-1] for a in ctx.argvs])

    def test_ci_runs_the_site_ab_tests_with_numpy_required(self):
        wf = (GATE.parents[1] / ".github/workflows/parity.yml").read_text(encoding="utf-8")
        self.assertIn("SITE_AB_REQUIRE_NUMPY=1", wf)
        self.assertIn("scripts/tests/test_site_ab_tool.py", wf)
        self.assertTrue((GATE.parent / "tests/test_site_ab_tool.py").exists())


class Readers(unittest.TestCase):
    LOG = "\n".join([
        "test a::b::first ... ok",
        "test a::b::second ... ",
        "some other test's panic note",
        "ok",
        "test a::b::third ... FAILED",
        "test a::b::fourth ... ignored",
        "test result: ok. 12 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out",
        "test result: FAILED. 3 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out",
        "test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out",
    ])

    def test_a_name_passes_on_its_own_line_or_with_its_ok_a_few_lines_on(self):
        self.assertTrue(parse.named_ok(self.LOG, "first"))
        self.assertTrue(parse.named_ok(self.LOG, "second"))
        self.assertFalse(parse.named_ok(self.LOG, "third"))
        self.assertFalse(parse.named_ok(self.LOG, "fourth"))
        self.assertFalse(parse.named_ok(self.LOG, "irst"))  # a suffix of another name is not that name

    def test_counts_take_only_ok_results_and_failures_are_listed(self):
        self.assertEqual(parse.passed(self.LOG), 17)
        self.assertEqual(parse.failed_tests(self.LOG), ["a::b::third"])
        self.assertEqual(parse.ignored_tests(self.LOG), ["a::b::fourth"])

    def test_a_custom_harness_short_summary_counts(self):
        # GATE-PARSER-SHORT-SUMMARY: a `harness = false` test binary (batch 203's rustkit-media media_host) prints
        # its summary without cargo's `ignored; measured; filtered out` fields. It was read as no results, so a
        # member whose 9 tests passed counted 0 and the gate went RED.
        log = "test a::one ... ok\ntest result: ok. 9 passed; 0 failed\n"
        self.assertEqual(parse.results(log), [("ok", 9, 0, 0)])
        self.assertEqual(parse.passed(log), 9)
        self.assertEqual(parse.results("test result: FAILED. 8 passed; 1 failed\n"), [("FAILED", 8, 1, 0)])
        self.assertEqual(parse.passed("test result: FAILED. 8 passed; 1 failed\n"), 0)
        # A longer word that only starts like the field is not the short form.
        self.assertEqual(parse.results("test result: ok. 9 passed; 0 failedx\n"), [])

    def test_pytest_names_and_summary(self):
        t = "scripts/tests/x.py::C::test_one PASSED\nscripts/tests/x.py::C::test_two FAILED\n===== 1 failed, 5 passed in 0.2s ====="
        self.assertTrue(parse.pytest_named_ok(t, "test_one"))
        self.assertFalse(parse.pytest_named_ok(t, "test_two"))
        self.assertEqual(parse.pytest_summary(t), (5, 1))
        # -q prints the summary without the ===== rule (the scripts stage runs -q)
        self.assertEqual(parse.pytest_summary("....\n670 passed, 13 skipped, 9 warnings in 58.04s\n"), (670, 0))
        self.assertEqual(parse.pytest_summary("F.\n1 failed, 60 passed in 23.75s\n"), (60, 1))
        self.assertEqual(parse.pytest_summary("test_x.py::test_y passed in setup in 2s\n"), (0, 0))

    def test_the_scripts_floor_reads_the_pytest_summary(self):
        class Ctx:
            def __init__(self, logs, floors):
                self.batch, self.logs, self.notes = cfg(), logs, []
                self.batch.floors = floors
            def logtext(self, name):
                return self.logs.get(name, "")
            def note(self, msg):
                self.notes.append(msg)
        logs = {"pscripts": "..\n===== 678 passed, 3 skipped in 40.1s =====", "net": "test result: ok. 113 passed; 0 failed; 0 ignored"}
        self.assertTrue(stages.stage_counts(Ctx(logs, {"scripts": 678, "net": 113})))
        self.assertFalse(stages.stage_counts(Ctx(logs, {"scripts": 679})))

    def test_an_ab_mover_needs_both_arms_stable_and_all_four_pairs_apart(self):
        t = ("netflix      within A 0.00%  within B 0.00%  across 0.31% 0.31% 0.31% 0.31%  failed: 0\n"
             "walmart      within A 98.37%  within B 0.00%  across 88.72% 88.72% 32.84% 32.84%  failed: 0\n"
             "cnn          within A n/a%  within B n/a%  across n/a% n/a% n/a% n/a%  failed: 4\n")
        rows = {r["site"]: r for r in parse.ab_rows(t)}
        self.assertTrue(rows["netflix"]["mover"])
        self.assertFalse(rows["walmart"]["mover"])
        self.assertFalse(rows["cnn"]["scored"])

    def test_wpt_away_toward_and_a_changed_case_set(self):
        base = {"cases": [{"id": "a", "status": "PASS", "diff_pct": 0.0}, {"id": "b", "status": "FAIL", "diff_pct": 5.0},
                          {"id": "c", "status": "FAIL", "diff_pct": 2.0}]}
        head = {"cases": [{"id": "a", "status": "FAIL", "diff_pct": 0.1}, {"id": "b", "status": "FAIL", "diff_pct": 4.0},
                          {"id": "c", "status": "FAIL", "diff_pct": 2.0001}]}
        g = parse.wpt_gate(base, head)
        self.assertEqual([x[0] for x in g["away"]], ["a"])
        self.assertEqual([x[0] for x in g["toward"]], ["b"])
        self.assertEqual(g["bad"], 1)
        head["cases"].append({"id": "d", "status": "PASS"})
        self.assertEqual(parse.wpt_gate(base, head)["new"], ["d"])

    # accepted_moves (batch 170: #1611's accepted 007b move had to be hand-marked; the config now carries it)
    WPT_BASE = {"cases": [{"id": "x/007b", "status": "FAIL", "diff_pct": 5.5687}, {"id": "y", "status": "FAIL", "diff_pct": 3.6996},
                          {"id": "z", "status": "FAIL", "diff_pct": 1.0}]}
    @property
    def ACCEPT(self):
        return [config.AcceptedMove("x/007b", 5.5687, 5.6917, "https://github.com/o/r/pull/1#issuecomment-2")]

    def wpt_head(self, d007b=5.6917, dz=1.0):
        return {"cases": [{"id": "x/007b", "status": "FAIL", "diff_pct": d007b}, {"id": "y", "status": "FAIL", "diff_pct": 3.5487},
                          {"id": "z", "status": "FAIL", "diff_pct": dz}]}

    def test_an_accepted_move_that_matches_exactly_passes_and_is_reported_as_accepted(self):
        g = parse.wpt_gate(self.WPT_BASE, self.wpt_head(), accepted=self.ACCEPT)
        self.assertEqual(g["bad"], 0)
        self.assertEqual(g["away"], [])
        self.assertEqual([(x[0], x[5]) for x in g["accepted"]], [("x/007b", "https://github.com/o/r/pull/1#issuecomment-2")])
        self.assertEqual([x[0] for x in g["toward"]], ["y"])

    def test_an_accepted_case_that_moved_by_a_different_number_is_still_red(self):
        for d in (5.7000, 5.6930):
            g = parse.wpt_gate(self.WPT_BASE, self.wpt_head(d007b=d), accepted=self.ACCEPT)
            self.assertEqual(g["bad"], 1, d)
            self.assertEqual([x[0] for x in g["away"]], ["x/007b"])
            self.assertEqual(g["accepted"], [])
        moved_base = {"cases": [dict(c, diff_pct=5.0) if c["id"] == "x/007b" else c for c in self.WPT_BASE["cases"]]}
        g = parse.wpt_gate(moved_base, self.wpt_head(), accepted=self.ACCEPT)   # same `to`, different `from`
        self.assertEqual((g["bad"], g["accepted"]), (1, []))

    def test_an_extra_away_beside_an_accepted_move_is_red(self):
        g = parse.wpt_gate(self.WPT_BASE, self.wpt_head(dz=1.2), accepted=self.ACCEPT)
        self.assertEqual(g["bad"], 1)
        self.assertEqual([x[0] for x in g["away"]], ["z"])
        self.assertEqual([x[0] for x in g["accepted"]], ["x/007b"])

    def test_a_lost_pass_is_never_accepted(self):
        base = {"cases": [{"id": "p", "status": "PASS", "diff_pct": 0.1}]}
        head = {"cases": [{"id": "p", "status": "FAIL", "diff_pct": 0.1}]}
        acc = [config.AcceptedMove("p", 0.1, 0.1, "https://github.com/o/r/pull/1#issuecomment-2")]
        self.assertEqual(parse.wpt_gate(base, head, accepted=acc)["bad"], 1)

    def test_accepted_moves_parse_from_the_batch_config_and_need_a_link(self):
        b = cfg('accepted_moves = [{case = "x/007b", from = 5.5687, to = 5.6917, link = "https://github.com/o/r/pull/1"}]')
        self.assertEqual(b.accepted_moves, [config.AcceptedMove("x/007b", 5.5687, 5.6917, "https://github.com/o/r/pull/1")])
        self.assertEqual(cfg().accepted_moves, [])
        with self.assertRaises(config.ConfigError):
            cfg('accepted_moves = [{case = "x/007b", from = 5.5687, to = 5.6917}]')
        with self.assertRaises(config.ConfigError):
            cfg('accepted_moves = [{case = "x/007b", from = 5.5687, to = 5.6917, link = "not a link"}]')
        with self.assertRaises(config.ConfigError):
            cfg('accepted_moves = [{case = "x/007b", from = "5.5", to = 5.6917, link = "https://github.com/o/r/pull/1"}]')

    # Prometheus's R1 on #1643 (nit 4): the cases the first tests left out
    def test_a_missing_or_new_case_beside_an_accepted_move_is_red(self):
        head = self.wpt_head()
        head["cases"] = [c for c in head["cases"] if c["id"] != "z"]
        g = parse.wpt_gate(self.WPT_BASE, head, accepted=self.ACCEPT)
        self.assertEqual((g["bad"], g["missing"], [x[0] for x in g["accepted"]]), (1, ["z"], ["x/007b"]))
        head = self.wpt_head()
        head["cases"].append({"id": "n", "status": "PASS", "diff_pct": 0.0})
        g = parse.wpt_gate(self.WPT_BASE, head, accepted=self.ACCEPT)
        self.assertEqual((g["bad"], g["new"]), (1, ["n"]))

    def test_a_status_change_on_an_accepted_case_is_red(self):
        for d in (5.6917, None):   # FAIL -> TIMEOUT, with the accepted numbers or with no diff at all
            head = self.wpt_head()
            head["cases"][0] = {"id": "x/007b", "status": "TIMEOUT", "diff_pct": d}
            g = parse.wpt_gate(self.WPT_BASE, head, accepted=self.ACCEPT)
            self.assertEqual((g["bad"], [x[0] for x in g["away"]], g["accepted"]), (1, ["x/007b"], []), d)

    def judge(self, head, accepted):
        class Ctx:
            def __init__(self):
                self.notes, self.logs = [], []
                self.dir = Path(tempfile.mkdtemp())
                self.batch = cfg(movers="toward-chrome")
                self.batch.accepted_moves = accepted
            def note(self, msg):
                self.notes.append(msg)
            def log(self, msg):
                self.logs.append(msg)
        ctx = Ctx()
        ok = stages.wpt_judge(ctx, parse.wpt_gate(self.WPT_BASE, head, accepted=accepted))
        return ctx, ok

    def test_the_stage_prints_accepted_moves_and_a_loud_line_for_an_unused_one(self):
        unused = config.AcceptedMove("q/never", 1.0, 2.0, "https://github.com/o/r/issues/3")
        ctx, ok = self.judge(self.wpt_head(), self.ACCEPT + [unused])
        self.assertTrue(ok)   # an unused entry warns; the expected move simply did not occur
        self.assertIn("ACCEPTED x/007b FAIL -> FAIL diff 5.5687 -> 5.6917 (accepted_moves, this batch only: "
                      "https://github.com/o/r/pull/1#issuecomment-2)", ctx.notes)
        self.assertIn("ACCEPTED-MOVE UNUSED: q/never 1.0 -> 2.0 (https://github.com/o/r/issues/3)", ctx.logs)
        self.assertEqual(stages.accepted_summary(ctx.batch, ctx.dir),
                         " · accepted: x/007b (https://github.com/o/r/pull/1#issuecomment-2)"
                         " · ACCEPTED-MOVE UNUSED: q/never (https://github.com/o/r/issues/3)")
        ctx, ok = self.judge(self.wpt_head(d007b=5.7), self.ACCEPT)
        self.assertFalse(ok)
        self.assertIn("ACCEPTED-MOVE UNUSED: x/007b 5.5687 -> 5.6917 (https://github.com/o/r/pull/1#issuecomment-2)", ctx.logs)

    def test_the_gate_done_summary_names_every_entry_unused_when_wpt_did_not_run(self):
        b = cfg(movers="toward-chrome")
        b.accepted_moves = self.ACCEPT
        with tempfile.TemporaryDirectory() as d:
            self.assertEqual(stages.accepted_summary(b, Path(d)),
                             " · ACCEPTED-MOVE UNUSED: x/007b (https://github.com/o/r/pull/1#issuecomment-2) (WPT did not run)")
        self.assertEqual(stages.accepted_summary(cfg(), Path("/nonexistent")), "")

    def test_accepted_moves_reject_duplicates_unknown_keys_and_links_that_are_not_github_approvals(self):
        e = 'case = "x/007b", from = 5.5687, to = 5.6917, link = "%s"'
        for link in ("https://github.com/o/r/pull/1", "https://github.com/o/r/pull/1#issuecomment-2",
                     "https://github.com/o/r/issues/3", "https://github.com/o/r/pull/1#pullrequestreview-4",
                     "https://github.com/o/r/pull/1#discussion_r5"):
            self.assertEqual(cfg("accepted_moves = [{%s}]" % (e % link)).accepted_moves[0].link, link)
        for link in ("https://example.invalid/a", "https://github.com/o/r", "https://github.com/o/r/blob/x/y",
                     "http://github.com/o/r/pull/1", "https://github.com/o/r/pull/1/../../x"):
            with self.assertRaises(config.ConfigError, msg=link):
                cfg("accepted_moves = [{%s}]" % (e % link))
        ok = e % "https://github.com/o/r/pull/1"
        with self.assertRaises(config.ConfigError):   # the same case twice
            cfg("accepted_moves = [{%s}, {%s}]" % (ok, ok.replace("5.6917", "5.7")))
        with self.assertRaises(config.ConfigError):   # an unknown key is refused, not silently ignored
            cfg("accepted_moves = [{%s, tolerance = 0.5}]" % ok)

    def test_layout_numbers_within_8_ulps_are_equal_and_beyond_are_not(self):
        import struct
        x = 123.456
        near = struct.unpack("<f", struct.pack("<I", struct.unpack("<I", struct.pack("<f", x))[0] + 8))[0]
        far = struct.unpack("<f", struct.pack("<I", struct.unpack("<I", struct.pack("<f", x))[0] + 9))[0]
        self.assertTrue(numeq.close_values({"w": x}, {"w": near})[0])
        self.assertFalse(numeq.close_values({"w": x}, {"w": far})[0])
        self.assertFalse(numeq.close_values({"w": x}, {"w": "x"})[0])


class Alarm(unittest.TestCase):
    def test_the_alarm_reports_from_its_offset_and_moves_it(self):
        with tempfile.TemporaryDirectory() as d:
            d = Path(d)
            (d / "times.txt").write_text("[01:00:00] old RED line before arming\n", encoding="utf-8")
            self.assertEqual(alarm.watch(d, once=True), [])          # armed at the end: the old line is not news
            with open(d / "times.txt", "a", encoding="utf-8") as f:
                f.write("[01:00:01] START headless load 2\n")
            self.assertEqual(alarm.watch(d, once=True), [])          # nothing that needs a person
            with open(d / "times.txt", "a", encoding="utf-8") as f:
                f.write("[01:00:02] END headless rc=1 wall=3s\n  headless: rc 1 failed [x]\n[01:00:03] RED headless; GATE STOP\n")
            hit = alarm.watch(d, once=True)
            self.assertTrue(any(l.startswith("[01:00:03] RED") for l in hit))
            self.assertTrue(any("rc=1" in l for l in hit))
            self.assertEqual(alarm.watch(d, once=True), [])          # re-armed after what it reported

    def test_note_judge_held_and_done_are_alarms(self):
        for l in ("[1:2:3] NOTE-JUDGE board mover", "[1:2:3] HELD rw1: display asleep", "[1:2:3] GATE DONE batch 9",
                  "[1:2:3] STOP disk", "[1:2:3] load gate (x): 60 min, load 9, STARTING ANYWAY"):
            self.assertTrue(alarm.scan(l), l)
        self.assertFalse(alarm.scan("[1:2:3] DONE headless"))


class RunMachinery(unittest.TestCase):
    def test_each_stage_logs_its_wall_time_and_its_waits_apart(self):
        with tempfile.TemporaryDirectory() as d:
            store = Store(Path(d) / "store")
            ctx = runner.Ctx(cfg(), store, Path(d) / "run", dry=True)

            def stage(c):
                c._waits["load"] += 2.0
                c._waits["hid"] += 1.0
                time.sleep(0.05)
                return True
            self.assertTrue(ctx.timed("s1", stage))
            self.assertFalse(ctx.timed("s2", lambda c: 1 / 0))   # a crash in a stage is a red, not an escape
            recs = [json.loads(l) for l in (Path(d) / "run/timing.jsonl").read_text(encoding="utf-8").splitlines()]
            self.assertEqual([r["stage"] for r in recs], ["s1", "s2"])
            self.assertEqual((recs[0]["load_wait_s"], recs[0]["hid_wait_s"], recs[0]["rc"]), (2.0, 1.0, 0))
            self.assertLess(recs[0]["run_s"], 0)          # the fake waits are larger than the stage's wall time
            self.assertEqual(recs[1]["rc"], 1)
            self.assertIn("ZeroDivisionError", (Path(d) / "run/times.txt").read_text(encoding="utf-8"))
            self.assertIn("TOTAL", runner.timing_summary(Path(d) / "run"))

    def test_the_prune_drops_object_files_and_stale_incremental_dirs_only(self):
        with tempfile.TemporaryDirectory() as d:
            t = Path(d)
            (t / "debug/deps").mkdir(parents=True)
            (t / "debug/incremental/old-1").mkdir(parents=True)
            (t / "debug/incremental/new-1").mkdir(parents=True)
            for n in ("a.o", "b.o", "libx.rlib", "y.d"):
                (t / "debug/deps" / n).write_text("x", encoding="utf-8")
            old = time.time() - 10 * 3600
            os.utime(t / "debug/incremental/old-1", (old, old))
            r = runner.prune_target(t, 3 * 3600)
            self.assertEqual(r, {"deps_o_deleted": 2, "incremental_dirs_deleted": 1})
            self.assertEqual(sorted(p.name for p in (t / "debug/deps").iterdir()), ["libx.rlib", "y.d"])
            self.assertEqual([p.name for p in (t / "debug/incremental").iterdir()], ["new-1"])

    def test_the_store_names_every_carried_input_and_what_is_missing(self):
        with tempfile.TemporaryDirectory() as d:
            store = Store(Path(d))
            b = cfg(member_tier="full")
            labels = [l for l, _, _ in store.inputs(b, "full")]
            for want in ("base arm", "WPT baseline", "test262 base runner", "chrome board base work", "hwdrive-pre"):
                self.assertTrue(any(l.startswith(want) for l in labels), want)
            bank = store.bank(8)
            bank.mkdir(parents=True)
            (bank / "parity-capture").write_text("#!/bin/sh\n", encoding="utf-8")
            (bank / "parity-capture").chmod(0o755)
            miss = missing(store.inputs(b, "light"))
            self.assertFalse(any("base arm" in m for m in miss))
            self.assertTrue(any("WPT baseline" in m for m in missing(store.inputs(b, "full"))))



class OfflinePullHeads(unittest.TestCase):
    # Batch 188 try 1 (2026-12-07): a test-only commit moved #1750's head after the cut; the offline preflight
    # passed and the merge stage stopped ("fetched head of #1750 is not f63954ae") after base gate 0.
    def test_a_moved_pull_head_stops_an_offline_preflight(self):
        members = [config.Member(1, SHA_A), config.Member(2, SHA_B)]
        live = {1: SHA_A, 2: "c" * 40}
        probs = stages.pull_head_problems(members, live.get)
        self.assertEqual(len(probs), 1)
        self.assertTrue(probs[0].startswith("#2 pull/2/head is cccccccc, not the batch file's bbbbbbbb"), probs[0])

    def test_pull_heads_at_the_batch_heads_or_unreadable_pass(self):
        members = [config.Member(1, SHA_A), config.Member(2, SHA_B)]
        self.assertEqual(stages.pull_head_problems(members, {1: SHA_A, 2: SHA_B}.get), [])
        self.assertEqual(stages.pull_head_problems(members, lambda pr: ""), [])

    def test_gated_head_accepts_a_later_head_its_file_head_leads_to(self):
        # #1773 (batch 196) and #1754 (batch 197): a seat pushed R1 nits after the cut. With `gated_head = true` the
        # file's head is gated when the live pull head is a descendant of it; a head that does not lead from it, or
        # a member without the option, still stops.
        a, b, c = SHA_A, SHA_B, "c" * 40
        later = {(a, b)}   # a is an ancestor of b; c is unrelated
        ancestor = lambda x, y: x == y or (x, y) in later
        for_pr = lambda pr: ancestor
        m = config.Member(1, a)
        m.gated_head = True
        self.assertEqual(stages.pull_head_problems([m], {1: b}.get, for_pr), [])
        self.assertEqual(len(stages.pull_head_problems([m], {1: c}.get, for_pr)), 1)
        plain = config.Member(1, a)
        self.assertEqual(len(stages.pull_head_problems([plain], {1: b}.get, for_pr)), 1)
        self.assertTrue(stages.head_accepted(m, a, ancestor))
        self.assertFalse(stages.head_accepted(m, "", ancestor))

    def test_gated_head_is_read_from_the_config_and_is_off_by_default(self):
        text = ('number = 9\nbase = "%s"\nbase_tree = "%s"\nworktree = "/nonexistent/wt"\n'
                '[[member]]\npr = 1\nhead = "%s"\ngated_head = true\n'
                '[[member]]\npr = 2\nhead = "%s"\n') % (SHA_A, SHA_B, SHA_A, SHA_B)
        ms = config.parse(text).members
        self.assertIs(ms[0].gated_head, True)
        self.assertIs(ms[1].gated_head, False)

    def test_is_ancestor_reads_the_checkout(self):
        with tempfile.TemporaryDirectory() as d:
            wt = Path(d)
            git(wt, "init", "-q", "-b", "main")
            git(wt, "config", "user.email", "t@example.invalid")
            git(wt, "config", "user.name", "t")
            (wt / "f.txt").write_text("1\n", encoding="utf-8")
            git(wt, "add", "f.txt")
            git(wt, "commit", "-q", "-m", "one")
            one = git(wt, "rev-parse", "HEAD")
            (wt / "f.txt").write_text("2\n", encoding="utf-8")
            git(wt, "commit", "-q", "-am", "two")
            two = git(wt, "rev-parse", "HEAD")
            self.assertTrue(stages.is_ancestor(wt, one, two))
            self.assertFalse(stages.is_ancestor(wt, two, one))

    def test_the_pull_head_is_read_from_origin_with_ls_remote(self):
        with tempfile.TemporaryDirectory() as d:
            origin, wt = Path(d) / "origin", Path(d) / "wt"
            origin.mkdir()
            git(origin, "init", "-q", "-b", "main")
            git(origin, "config", "user.email", "t@example.invalid")
            git(origin, "config", "user.name", "t")
            (origin / "f.txt").write_text("1\n", encoding="utf-8")
            git(origin, "add", "f.txt")
            git(origin, "commit", "-q", "-m", "base")
            head = git(origin, "rev-parse", "HEAD")
            git(origin, "update-ref", "refs/pull/7/head", head)
            subprocess.run(["git", "clone", "-q", str(origin), str(wt)], check=True, capture_output=True)
            self.assertEqual(stages.pull_head(wt, 7), head)
            self.assertEqual(stages.pull_head(wt, 8), "")



class GatedHeadMovedHead(unittest.TestCase):
    # #1786 R1 (Prometheus 6237019771): the nits a seat pushes after the cut are not in the gate worktree yet. These
    # run on real repos: origin's pull/7/head moves to a second commit the worktree has never fetched.
    def repos(self, d):
        origin, wt = Path(d) / "origin", Path(d) / "wt"
        origin.mkdir()
        git(origin, "init", "-q", "-b", "main")
        git(origin, "config", "user.email", "t@example.invalid")
        git(origin, "config", "user.name", "t")
        (origin / "f.txt").write_text("base\n", encoding="utf-8")
        git(origin, "add", "f.txt")
        git(origin, "commit", "-q", "-m", "base")
        base = git(origin, "rev-parse", "HEAD")
        git(origin, "checkout", "-q", "-b", "member")
        (origin / "m.txt").write_text("reviewed\n", encoding="utf-8")
        git(origin, "add", "m.txt")
        git(origin, "commit", "-q", "-m", "reviewed head")
        reviewed = git(origin, "rev-parse", "HEAD")
        git(origin, "update-ref", "refs/pull/7/head", reviewed)
        subprocess.run(["git", "clone", "-q", str(origin), str(wt)], check=True, capture_output=True)
        git(wt, "config", "user.email", "t@example.invalid")
        git(wt, "config", "user.name", "t")
        git(wt, "fetch", "-q", "origin", "pull/7/head")
        git(wt, "checkout", "-q", "--detach", base)
        (origin / "m.txt").write_text("reviewed\nnit\n", encoding="utf-8")
        git(origin, "commit", "-q", "-am", "nits after the cut")
        later = git(origin, "rev-parse", "HEAD")
        git(origin, "update-ref", "refs/pull/7/head", later)
        return origin, wt, base, reviewed, later

    def test_pr_ancestor_fetches_a_later_head_the_checkout_lacks(self):
        with tempfile.TemporaryDirectory() as d:
            _, wt, _, reviewed, later = self.repos(d)
            self.assertFalse(stages.is_ancestor(wt, reviewed, later))   # not fetched: merge-base exits 128
            self.assertTrue(stages.pr_ancestor(wt, 7)(reviewed, later))
            m = config.Member(7, reviewed)
            m.gated_head = True
            self.assertEqual(stages.pull_head_problems([m], {7: later}.get, lambda pr: stages.pr_ancestor(wt, pr)), [])

    def merge(self, d, gated, online=False, labels=("r1-clear",), r2="PASS"):
        import unittest.mock as mock
        import review
        _, wt, base, reviewed, later = self.repos(d)
        # GATE-R2-FROM-REVIEWS: online, the merge stage reads R2 from the reviews on the member's head.
        doc = {"reviews": [{"body": "R2 %s (head %s)" % (r2, reviewed), "commit": {"oid": reviewed},
                            "submittedAt": "2026-12-01T10:00:00Z", "state": "COMMENTED",
                            "author": {"login": "reviewer-account"}, "authorAssociation": "COLLABORATOR"}]}

        def review_doc(pr):
            if r2 == "GH-ERROR":
                raise RuntimeError("gh pr view %d (reviews): HTTP 502" % pr)
            return doc
        run = Path(d) / "run"
        (run / "bins").mkdir(parents=True)
        want = git(wt, "merge-tree", "--write-tree", base, reviewed)
        (run / "plan.json").write_text(json.dumps({"trees": {"7": want}}), encoding="utf-8")
        m = config.Member(7, reviewed)
        m.gated_head = gated
        batch = types_ns(number=9, previous=8, renderer_warnings=0, base=base, base_tree=git(wt, "rev-parse", base + "^{tree}"), members=[m])
        logs = []

        class Ctx:
            pass
        ctx = Ctx()
        ctx.batch, ctx.wt, ctx.dir, ctx.offline, ctx.dry = batch, wt, run, not online, True
        ctx.store = types_ns(bank=lambda n: run)
        ctx.log = ctx.note = logs.append
        ctx.cargo = lambda *a, **k: 0

        def pcbank(c, tag):
            (run / "bins" / ("pc-" + tag)).write_bytes(b"bin")
            return True
        (run / "parity-capture").write_bytes(b"bin")
        with mock.patch.object(stages, "gate0", lambda c, t: True), mock.patch.object(stages, "warn_check", lambda *a: True), \
                mock.patch.object(stages, "pcbank", pcbank), mock.patch.object(stages, "test_builds", lambda *a: True), \
                mock.patch.object(stages, "gh_pr", lambda pr: {"head": later, "labels": list(labels), "base": "develop"}), \
                mock.patch.object(review, "gh_review_doc", review_doc):
            ok = stages.stage_merge(ctx)
        return ok, logs, wt, reviewed, later

    def test_stage_merge_gates_the_files_head_when_the_pull_head_moved_on(self):
        with tempfile.TemporaryDirectory() as d:
            ok, logs, wt, reviewed, later = self.merge(d, gated=True)
            self.assertTrue(ok, logs)
            self.assertEqual(git(wt, "rev-parse", "HEAD^2"), reviewed)   # the file's head is merged, not the later one
            self.assertTrue(any("gated_head: merging the file's head" in l and later[:8] in l for l in logs), logs)

    def test_stage_merge_online_fetches_before_checking_the_live_head(self):
        # the GitHub live head (gh_pr) names the later commit before the worktree has it (#1786 R1 nit 1)
        with tempfile.TemporaryDirectory() as d:
            ok, logs, wt, reviewed, later = self.merge(d, gated=True, online=True)
            self.assertTrue(ok, logs)
            self.assertEqual(git(wt, "rev-parse", "HEAD^2"), reviewed)

    def test_stage_merge_reads_r2_from_the_reviews_not_the_labels(self):
        # GATE-R2-FROM-REVIEWS red case: a bot flipped the label to r2-pass, the latest R2 review on the head FAILs.
        with tempfile.TemporaryDirectory() as d:
            ok, logs, *_ = self.merge(d, gated=True, online=True, labels=["r2-pass"], r2="FAIL")
            self.assertFalse(ok)
            self.assertTrue(any("STOP: #7" in l and "R2 FAIL" in l for l in logs), logs)
        # ... and with no label at all, an R2 PASS review on the head is enough.
        with tempfile.TemporaryDirectory() as d:
            ok, logs, *_ = self.merge(d, gated=True, online=True, labels=[], r2="PASS")
            self.assertTrue(ok, logs)
        with tempfile.TemporaryDirectory() as d:
            ok, logs, *_ = self.merge(d, gated=True, online=True, labels=["r2-pass", "no-check"], r2="PASS")
            self.assertFalse(ok)
            self.assertTrue(any("no-check" in l for l in logs), logs)

    def test_stage_merge_stops_on_a_github_error_reading_the_reviews(self):
        # R2 on #1978: a gh failure is a STOP line, as in preflight, not a traceback.
        with tempfile.TemporaryDirectory() as d:
            ok, logs, *_ = self.merge(d, gated=True, online=True, labels=[], r2="GH-ERROR")
            self.assertFalse(ok)
            self.assertTrue(any(l.startswith("STOP: #7 review check") and "HTTP 502" in l for l in logs), logs)

    def test_stage_merge_still_stops_on_a_moved_head_without_the_option(self):
        with tempfile.TemporaryDirectory() as d:
            ok, logs, *_ = self.merge(d, gated=False)
            self.assertFalse(ok)
            self.assertTrue(any("STOP: fetched head of #7" in l for l in logs), logs)


def types_ns(**k):
    import types
    return types.SimpleNamespace(**k)

def git(cwd, *a):
    return subprocess.run(["git", "-C", str(cwd), *a], capture_output=True, text=True, check=True, encoding="utf-8").stdout.strip()


class DryRun(unittest.TestCase):
    def test_the_dry_run_gives_each_members_tree_and_names_a_conflict(self):
        with tempfile.TemporaryDirectory() as d:
            r = Path(d)
            git(r, "init", "-q", "-b", "main")
            git(r, "config", "user.email", "t@example.invalid")
            git(r, "config", "user.name", "t")
            (r / "f.txt").write_text("1\n2\n3\n", encoding="utf-8")
            git(r, "add", "f.txt")
            git(r, "commit", "-q", "-m", "base")
            base = git(r, "rev-parse", "HEAD")
            heads = []
            for name, text in (("x", "1\n2\nX\n"), ("y", "Y\n2\n3\n"), ("z", "1\n2\nZ\n")):
                git(r, "checkout", "-q", "-b", name, base)
                (r / "f.txt").write_text(text, encoding="utf-8")
                git(r, "commit", "-q", "-am", name)
                heads.append(git(r, "rev-parse", "HEAD"))
            M = lambda pr, h: config.Member(pr, h)
            plan = stages.plan_trees(r, base, [M(1, heads[0]), M(2, heads[1])])
            self.assertEqual([p[2] for p in plan], ["clean", "clean"])
            self.assertTrue(all(len(p[1]) == 40 for p in plan))
            plan = stages.plan_trees(r, base, [M(1, heads[0]), M(3, heads[2])])
            self.assertEqual(plan[-1][0], 3)
            self.assertIsNone(plan[-1][1])
            # the same conflict, resolved by a file the config names: the tree carries that content
            fix = r / "resolved.txt"
            fix.write_text("1\n2\nXZ\n", encoding="utf-8")
            m3 = config.Member(3, heads[2], resolve={"f.txt": fix})
            plan = stages.plan_trees(r, base, [M(1, heads[0]), m3])
            self.assertEqual(plan[-1][2], "resolved ['f.txt']")
            self.assertEqual(git(r, "cat-file", "-p", plan[-1][1] + ":f.txt"), "1\n2\nXZ")
            # a resolve on a clean merge is refused
            plan = stages.plan_trees(r, base, [config.Member(1, heads[0], resolve={"f.txt": fix})])
            self.assertIsNone(plan[-1][1])


class Batch150Nits(unittest.TestCase):
    def test_an_identical_replay_says_so_and_a_different_one_asks_for_a_judgement(self):
        # batch 148: the identical branch raised TypeError (one %s, two arguments) after the frames were logged
        same, line = stages.replay_verdict("yahoo", {("base", 1): "dc15", ("base", 2): "dc15", ("head", 1): "dc15", ("head", 2): "dc15"})
        self.assertTrue(same)
        self.assertIn("byte-identical (dc15)", line)
        same, line = stages.replay_verdict("walmart", {("base", 1): "f63c", ("base", 2): "f63c", ("head", 1): "4cc1", ("head", 2): "4cc1"})
        self.assertFalse(same)
        self.assertTrue(line.startswith("NOTE-JUDGE replay walmart"))
        self.assertIn("head1", line)
        self.assertFalse(stages.replay_verdict("x", {("base", 1): "MISSING", ("head", 1): "MISSING"})[0])

    def test_only_unblocked_real_window_fails_are_notes(self):
        d = {"assertions": [{"check": "h2", "name": "resize", "status": "FAIL", "detail": "innerWidth at resize: []", "blocked_by": None},
                            {"check": "b11", "name": "settings", "status": "FAIL", "detail": "A8", "blocked_by": "A8"},
                            {"check": "a1", "name": "ok", "status": "PASS"}]}
        notes = stages.rw_fail_notes(2, d)
        self.assertEqual(len(notes), 1)
        self.assertTrue(notes[0].startswith("NOTE-JUDGE rw2: h2 FAIL"))
        # the notes come after the INVALID check: rw_pass returns before them for an invalid pass
        src = Path(stages.__file__).read_text(encoding="utf-8")
        body = src[src.index("def rw_pass"):src.index("def rw_fail_notes")]
        self.assertLess(body.index("INVALID pass"), body.index("rw_fail_notes(k, d)"))

    def test_test262_prints_the_checkout_it_reads(self):
        with tempfile.TemporaryDirectory() as d:
            (Path(d) / "scripts").mkdir()
            (Path(d) / "scripts/test262.py").write_text(
                "import pathlib\nSUITE = pathlib.Path(%r) / 'third_party/test262'\nDEFAULT_MEM_MB = DEFAULT_TOTAL_MEM_MB = 1\nCHUNK = 1\n"
                "def jobs_within_budget(j, a, b): return j\ndef list_tests(area): return []\n" % d, encoding="utf-8")
            r = subprocess.run([sys.executable, str(GATE / "t262.py"), "run", "/nonexistent", str(Path(d) / "o.json")],
                               cwd=d, capture_output=True, text=True, encoding="utf-8")
            self.assertEqual(r.returncode, 2, r.stderr)
            first = r.stdout.splitlines()[0]
            self.assertTrue(first.startswith("t262 repo "), r.stdout)
            self.assertEqual(Path(first.split()[2]).resolve(), Path(d).resolve())   # the cwd checkout, not the tool's
            self.assertIn("no test files", r.stdout)

    def test_the_linux_wait_is_its_own_column(self):
        with tempfile.TemporaryDirectory() as d:
            ctx = runner.Ctx(cfg(), Store(Path(d) / "store"), Path(d) / "run", dry=True)

            def stage(c):
                c._waits["linux"] += 5.0
                return True
            ctx.timed("engine", stage)
            rec = json.loads((Path(d) / "run/timing.jsonl").read_text(encoding="utf-8"))
            self.assertEqual(rec["linux_wait_s"], 5.0)
            self.assertLess(rec["run_s"], 0)
            table = runner.timing_summary(Path(d) / "run")
            self.assertIn("linux", table.splitlines()[0])


class T262Progressions(unittest.TestCase):
    def test_a_progressions_file_names_tests_with_or_without_a_mode(self):
        sys.path.insert(0, str(GATE))
        import importlib.util
        spec = importlib.util.spec_from_file_location("t262_for_test", GATE / "t262.py")
        src = (GATE / "t262.py").read_text(encoding="utf-8")
        ns = {}
        exec(src[src.index("def progressions"):src.index("def cmp")], {"pathlib": __import__("pathlib")}, ns)
        with tempfile.TemporaryDirectory() as d:
            f = Path(d) / "p.txt"
            f.write_text("# comment\ntest/a.js\ntest/b.js [strict]  # note\n\n", encoding="utf-8")
            self.assertEqual(ns["progressions"](str(f)), {("test/a.js", "*"), ("test/b.js", "strict")})
        self.assertEqual(ns["progressions"](""), set())

class T262DeclaredFailure(unittest.TestCase):
    """A failure the head's expectations.txt lists (a deliberate V8 match, #1681) is not a new failure."""
    def _cmp(self, listed):
        import types
        src = (GATE / "t262.py").read_text(encoding="utf-8")
        with tempfile.TemporaryDirectory() as d:
            repo = Path(d)
            (repo / "trench/test262").mkdir(parents=True)
            (repo / "trench/test262/expectations.txt").write_text("".join("FAIL\t%s\t%s\n" % k for k in listed), encoding="utf-8")
            base, head = repo / "b.json", repo / "h.json"
            base.write_text(json.dumps({"x.js\tstrict": ["PASS", ""], "y.js\tstrict": ["PASS", ""]}), encoding="utf-8")
            head.write_text(json.dumps({"x.js\tstrict": ["FAIL", "e"], "y.js\tstrict": ["PASS", ""]}), encoding="utf-8")
            def run_chunk(binp, files, *_):
                return {("x.js", "strict"): ("FAIL" if binp.name == "head" else "PASS", "")}
            def read_list(path):
                out = {}
                for line in path.read_text(encoding="utf-8").splitlines():
                    st, test, mode = line.split("\t")
                    out[(test, mode)] = st
                return out
            t = types.SimpleNamespace(run_chunk=run_chunk, read_list=read_list, DEFAULT_MEM_MB=1)
            ns = {"pathlib": __import__("pathlib"), "json": json, "os": os, "t": t, "REPO": repo}
            exec(src[src.index("def load"):src.index('if __name__')], ns)
            import io, contextlib
            buf = io.StringIO()
            with contextlib.redirect_stdout(buf):
                rc = ns["cmp"](str(base), str(head), "base", "head")
            return rc, buf.getvalue()

    def test_an_unlisted_new_failure_is_red(self):
        rc, out = self._cmp([])
        self.assertEqual(rc, 1, out)
        self.assertIn("NEW FAILURE x.js [strict]", out)

    def test_a_failure_listed_in_the_head_expectations_is_declared(self):
        rc, out = self._cmp([("x.js", "strict")])
        self.assertEqual(rc, 0, out)
        self.assertIn("DECLARED (listed in head expectations) x.js [strict]", out)
        self.assertIn("T262 OK: new failures standing 0", out)

class MachineSettings(unittest.TestCase):
    def test_machine_toml_sets_cargo_jobs_and_a_path_suffix(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d) / "store"
            root.mkdir()
            self.assertEqual(Store(root).cargo_jobs, 2)
            self.assertEqual(Store(root).path_suffix, [])
            out = Path(d) / "env.txt"
            stub = Path(d) / "cargo-stub"   # stands in for cargo-serial: dumps what Ctx.cargo() gave it
            stub.write_text('#!/bin/sh\necho "$PATH" > %s\necho "$CARGO_BUILD_JOBS" >> %s\n' % (out, out), encoding="utf-8")
            stub.chmod(0o755)
            (root / "machine.toml").write_text('cargo_jobs = 14\npath = ["/opt/homebrew/bin", "~/x"]\ncargo = "%s"\n' % stub, encoding="utf-8")
            s = Store(root)
            self.assertEqual(s.cargo_jobs, 14)
            self.assertEqual(s.path_suffix, ["/opt/homebrew/bin", os.path.expanduser("~/x")])
            ctx = runner.Ctx(cfg(), s, Path(d) / "run")
            ctx.wt = Path(d)
            ctx._waits = {"load": 0.0, "lock": 0.0, "hid": 0.0, "linux": 0.0}
            # Ctx.sh waits for the load gate first: with this machine's real load at or over load_max, the test slept
            # in 30 s steps (150 s on a busy seat). What is tested here is the env Ctx.cargo() passes, not the gate.
            import unittest.mock as mock
            with mock.patch.object(runner, "load1", lambda: 0.0):
                ctx.cargo("envdump", "build", env={"PATH": "/stub:/usr/bin:/bin"})
            path, jobs = out.read_text(encoding="utf-8").splitlines()
            self.assertEqual(jobs, "14")                                # Ctx.cargo() -> store.cargo_jobs
            self.assertEqual(ctx.load_max, 6.0)                         # no machine load_max: the old limit
            (root / "machine.toml").write_text('load_max = 12\n', encoding="utf-8")
            self.assertEqual(runner.Ctx(cfg(), Store(root), Path(d) / "run2").load_max, 12.0)
            self.assertEqual(runner.Ctx(cfg("load_max = 4"), Store(root), Path(d) / "run3").load_max, 4.0)  # the batch wins
            self.assertTrue(path.startswith("/stub:"), path)          # a stage's own PATH entries win
            self.assertTrue(path.endswith(":/opt/homebrew/bin:" + os.path.expanduser("~/x")), path)


class KnownFailures(unittest.TestCase):
    def test_a_run_publishes_its_failures_per_os_and_two_lists_diff(self):
        with tempfile.TemporaryDirectory() as d:
            run = Path(d) / "run"
            (run / "logs").mkdir(parents=True)
            (run / "logs/headless.log").write_text(Readers.LOG, encoding="utf-8")
            (run / "t262-head.json").write_text(json.dumps({"a.js\tstrict": ["PASS", ""], "b.js\tstrict": ["FAIL", "x"]}), encoding="utf-8")
            (run / "wpt.json").write_text(json.dumps({"cases": [{"id": "w1", "status": "FAIL"}, {"id": "w2", "status": "PASS"}]}), encoding="utf-8")
            (run / "rw1").mkdir()
            (run / "rw1/result.json").write_text(json.dumps({"assertions": [{"check": "a8", "name": "n", "status": "FAIL", "blocked_by": "A8",
                                                                              "detail": "http://127.0.0.1:1/secret"}]}), encoding="utf-8")
            data = known.collect(run, "macos", 9, SHA_A, SHA_B)
            self.assertEqual(data["cargo"]["failed"], ["a::b::third"])
            self.assertEqual(data["test262"]["not_passing"], ["b.js\tstrict"])
            self.assertEqual(data["wpt"]["not_pass"], {"w1": "FAIL"})
            self.assertNotIn("127.0.0.1", json.dumps(data))             # no detail text (URLs) in a published list
            store = Store(Path(d) / "store")
            paths = known.publish(data, run, store)
            self.assertTrue(all(p.exists() for p in paths))
            self.assertTrue(str(store.known_failures(None, "macos")).endswith("macos/latest.json"))
            linux = json.loads(json.dumps(data))
            linux["os"] = "linux"
            linux["cargo"]["failed"].append("text::shaping_test")
            out = known.diff(data, linux)
            self.assertIn("  + text::shaping_test", out)
            self.assertEqual(known.diff(data, data), [])


class Cli(unittest.TestCase):
    def test_stages_prints_the_tier_and_the_list(self):
        out = subprocess.run([sys.executable, str(GATE / "gate.py"), "stages", str(GATE / "example-batch144.toml")],
                             capture_output=True, text=True, encoding="utf-8")
        self.assertEqual(out.returncode, 0, out.stderr)
        self.assertIn("tier full", out.stdout)
        self.assertIn("realwindow", out.stdout)


class ReplayServerDefault(unittest.TestCase):
    # 12-07: the old default was an out-of-tree copy without request_queue_size,
    # whose refused bursts showed up as fake run-to-run variance in mover replays.
    def test_default_is_this_checkouts_own(self):
        sys.path.insert(0, str(GATE.parent))
        import realsite_har
        import store
        repo = Path(__file__).resolve().parents[2]
        with tempfile.TemporaryDirectory() as d:
            server = store.Store(Path(d)).replay_server
        self.assertEqual(server, repo / "tools/replay/server.py")
        self.assertIn("request_queue_size = 256", server.read_text(encoding="utf-8"))
        self.assertEqual(realsite_har.DEFAULT_SERVER, repo / "tools/replay/server.py")


if __name__ == "__main__":
    unittest.main()

