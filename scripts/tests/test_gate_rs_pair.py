#!/usr/bin/env python3
"""RS-PAIR compare (scripts/gate/rs_pair.py): the real-site board run on a base and a candidate binary,
on live sites. A site that flips a check pass -> fail is lost (RED), unless the loss is Chrome's side
(its reference words moved while RustKit's held), Chrome's reference was unstable, or the site is a
known live-variant site (settle on replay). Those are reported as notes and the stage stays GREEN.

Pure Python standard library only (script-guards CI lane). Run: python3 scripts/tests/test_gate_rs_pair.py
"""
import contextlib
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path

GATE = Path(__file__).resolve().parents[1] / "gate"
sys.path.insert(0, str(GATE))
import rs_pair  # noqa: E402


def site(sid, loads=True, readable=True, chrome_words=200, rustkit_words=190, looks=True,
         chrome_self_diff=2.0, diff=8.0, looks_unstable=False):
    rd = {"pass": readable, "chrome_words": chrome_words, "rustkit_words": rustkit_words,
          "ratio": 0.9 if readable else 0.5}
    lk = {"pass": looks, "chrome_self_diff": chrome_self_diff, "diff": diff}
    if looks_unstable:
        lk.update({"pass": False, "unstable": True,
                   "why": "chrome-vs-chrome %.1f%% > 20%% (unstable, 0 points)" % chrome_self_diff})
    return {"id": sid, "loads": {"pass": loads, "why": None if loads else "blank frame"},
            "readable": rd, "looks_right": lk,
            "points": int(loads) + int(readable) + int(looks and not looks_unstable)}


# The batch 177 / 180 / 180b wikipedia case: Chrome's reference grew (donation banner), RustKit's did not move.
WIKI_BASE = site("wikipedia", readable=True, chrome_words=179, rustkit_words=163)
WIKI_CAND = site("wikipedia", readable=False, chrome_words=218, rustkit_words=163)


class Compare(unittest.TestCase):
    def test_wikipedia_chrome_banner_is_chrome_side_not_lost(self):
        res = rs_pair.compare({"wikipedia": WIKI_BASE}, {"wikipedia": WIKI_CAND})
        self.assertTrue(res["green"])
        self.assertEqual(res["lost"], [])
        self.assertTrue(any("wikipedia" in n and "chrome-side" in n for n in res["notes"]), res["notes"])

    def test_real_readable_loss_is_red(self):
        base = site("wikipedia", readable=True, chrome_words=179, rustkit_words=163)
        cand = site("wikipedia", readable=False, chrome_words=181, rustkit_words=40)
        res = rs_pair.compare({"wikipedia": base}, {"wikipedia": cand})
        self.assertFalse(res["green"])
        self.assertEqual(res["lost"], ["wikipedia:readable"])

    def test_a_memory_cut_is_not_comparable_and_never_lost(self):
        # REPLAY-INTERRUPT-DEFAULT: parity-capture ended the capture at its memory cap.
        base = site("wordpress")
        cand = dict(site("wordpress", loads=False, readable=False, rustkit_words=0, looks=False, diff=None),
                    cut="memory")
        for b, c in ((base, cand), (cand, base)):
            res = rs_pair.compare({"wordpress": b}, {"wordpress": c})
            self.assertTrue(res["green"], res)
            self.assertEqual(res["lost"], [])
            self.assertEqual(res["not_comparable"], ["wordpress"])
            self.assertIn("cut: memory", rs_pair.report(res))

    def test_live_variant_loss_is_settle_on_replay(self):
        base = site("walmart", loads=True)
        cand = site("walmart", loads=False, readable=False, rustkit_words=0, looks=False, diff=None)
        res = rs_pair.compare({"walmart": base}, {"walmart": cand})
        self.assertTrue(res["green"])
        self.assertEqual(res["lost"], [])
        self.assertTrue(any("walmart" in n and "settle on replay" in n for n in res["notes"]), res["notes"])

    def test_looks_right_unstable_is_not_lost(self):
        base = site("github", looks=True, chrome_self_diff=3.0)
        cand = site("github", chrome_self_diff=31.0, looks_unstable=True)
        res = rs_pair.compare({"github": base}, {"github": cand})
        self.assertTrue(res["green"])
        self.assertEqual(res["lost"], [])
        self.assertTrue(any("github" in n and "unstable" in n for n in res["notes"]), res["notes"])

    def test_readable_unstable_when_chrome_words_swing_and_rustkit_moved_too(self):
        # Chrome 100 -> 140 (29% of the larger): the reference itself is unstable, even though RustKit moved.
        base = site("bbc", readable=True, chrome_words=100, rustkit_words=95)
        cand = site("bbc", readable=False, chrome_words=140, rustkit_words=80)
        res = rs_pair.compare({"bbc": base}, {"bbc": cand})
        self.assertTrue(res["green"])
        self.assertTrue(any("bbc" in n and "unstable" in n for n in res["notes"]), res["notes"])

    def test_readable_unstable_when_either_chrome_reference_is_marked_unstable(self):
        base = site("cnn", readable=True, chrome_words=200, rustkit_words=190, chrome_self_diff=25.0,
                    looks_unstable=True)
        cand = site("cnn", readable=False, chrome_words=205, rustkit_words=120)
        res = rs_pair.compare({"cnn": base}, {"cnn": cand})
        self.assertEqual(res["lost"], [])

    def test_small_chrome_move_with_rustkit_drop_is_lost(self):
        # Chrome moved 2% and RustKit dropped 30%: not chrome-side, not unstable.
        base = site("bbc", readable=True, chrome_words=200, rustkit_words=180)
        cand = site("bbc", readable=False, chrome_words=204, rustkit_words=126)
        res = rs_pair.compare({"bbc": base}, {"bbc": cand})
        self.assertEqual(res["lost"], ["bbc:readable"])

    def test_loads_loss_is_red_and_gain_is_not(self):
        res = rs_pair.compare({"bbc": site("bbc"), "cnn": site("cnn", loads=False)},
                              {"bbc": site("bbc", loads=False), "cnn": site("cnn")})
        self.assertFalse(res["green"])
        self.assertEqual(res["lost"], ["bbc:loads"])

    def test_chrome_move_under_five_percent_is_not_chrome_side(self):
        # Chrome 200 -> 205 (2.4%) with RustKit steady: too small a move to blame Chrome, so lost.
        base = site("bbc", readable=True, chrome_words=200, rustkit_words=180)
        cand = site("bbc", readable=False, chrome_words=205, rustkit_words=178)
        res = rs_pair.compare({"bbc": base}, {"bbc": cand})
        self.assertEqual(res["lost"], ["bbc:readable"])
        self.assertFalse(any("chrome-side" in n for n in res["notes"]), res["notes"])

    def test_live_variant_site_missing_from_candidate_is_settle_on_replay(self):
        res = rs_pair.compare({"walmart": site("walmart")}, {})
        self.assertTrue(res["green"])
        self.assertTrue(any("walmart" in n and "settle on replay" in n for n in res["notes"]), res["notes"])

    def test_x_and_microsoft_are_live_variant(self):
        for sid in ("x", "microsoft"):
            res = rs_pair.compare({sid: site(sid)}, {sid: site(sid, loads=False)})
            self.assertTrue(res["green"], sid)
            self.assertTrue(any(n.startswith(sid + ":") and "settle on replay" in n for n in res["notes"]),
                            res["notes"])

    def test_site_missing_from_candidate_is_lost(self):
        res = rs_pair.compare({"bbc": site("bbc")}, {})
        self.assertEqual(res["lost"], ["bbc:missing"])


class Cli(unittest.TestCase):
    def run_cli(self, base, cand, extra=(), raw=None):
        """raw: {(arm, filename): text} written as-is (e.g. malformed JSON)."""
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            for arm, rows in (("base", base), ("cand", cand)):
                (out / arm).mkdir()
                for r in rows:
                    (out / arm / ("%s.json" % r["id"])).write_text(json.dumps(r), encoding="utf-8")
                (out / arm / "summary.json").write_text(json.dumps({"points": 0}), encoding="utf-8")
            for (arm, name), text in (raw or {}).items():
                (out / arm / name).write_text(text, encoding="utf-8")
            buf, err = io.StringIO(), io.StringIO()
            with contextlib.redirect_stdout(buf), contextlib.redirect_stderr(err):
                rc = rs_pair.main(["compare", str(out)] + list(extra))
            return rc, buf.getvalue() + err.getvalue()

    def test_cli_flakes_overrides_the_list(self):
        base = [site("bbc"), site("walmart")]
        cand = [site("bbc", loads=False), site("walmart", loads=False)]
        rc, text = self.run_cli(base, cand, ["--flakes", "bbc"])
        self.assertEqual(rc, 1)
        self.assertIn("bbc: loads lost (live-variant site: settle on replay)", text)
        self.assertEqual(text.strip().splitlines()[-1], "RS-PAIR RED: lost ['walmart:loads']")

    def test_cli_malformed_json_is_usage_error(self):
        rc, text = self.run_cli([WIKI_BASE], [WIKI_CAND], raw={("cand", "bbc.json"): "{not json"})
        self.assertEqual(rc, 2)
        self.assertIn("malformed JSON", text)
        self.assertNotIn("RS-PAIR GREEN", text)

    def test_cli_empty_arm_is_usage_error_not_green(self):
        for base, cand in (([], [WIKI_CAND]), ([WIKI_BASE], [])):
            rc, text = self.run_cli(base, cand)
            self.assertEqual(rc, 2)
            self.assertIn("no site JSON", text)
            self.assertNotIn("RS-PAIR GREEN", text)

    def test_cli_green_with_chrome_side_note(self):
        rc, text = self.run_cli([WIKI_BASE], [WIKI_CAND])
        self.assertEqual(rc, 0)
        self.assertIn("chrome-side", text)
        self.assertEqual(text.strip().splitlines()[-1], "RS-PAIR GREEN: lost []")

    def test_cli_red_names_the_loss(self):
        cand = site("wikipedia", readable=False, chrome_words=181, rustkit_words=40)
        rc, text = self.run_cli([WIKI_BASE], [cand])
        self.assertEqual(rc, 1)
        self.assertEqual(text.strip().splitlines()[-1], "RS-PAIR RED: lost ['wikipedia:readable']")



def with_app(rec, **arm):
    """`rec` with an app-budget arm (realsite_board.py --app-budget-arm) scored as site(**arm)."""
    out = dict(rec)
    a = site(rec["id"], **arm)
    a.pop("id")
    a["budget_ms"] = 15000
    out["app_budget"] = a
    return out


class AppBudgetArm(unittest.TestCase):
    """RS-PAIR-APP-BUDGET-ARM (Atlas 2026-12-06): a loss in the app-budget arm is a correctness loss (what a
    user sees); a loss only at the board's 5 s budget is a speed note."""

    BLANK = dict(loads=False, readable=False, rustkit_words=0, looks=False, diff=None)

    def test_a_loss_at_5s_that_the_app_budget_arm_keeps_is_a_speed_note(self):
        base = site("msn")
        cand = with_app(site("msn", **self.BLANK))
        res = rs_pair.compare({"msn": base}, {"msn": cand})
        self.assertTrue(res["green"], res)
        self.assertEqual(res["lost"], [])
        self.assertTrue(any("msn" in n and "speed" in n and "app budget" in n for n in res["notes"]), res["notes"])

    def test_a_loss_in_the_app_budget_arm_is_lost(self):
        base = with_app(site("msn", **self.BLANK))
        cand = with_app(site("msn", **self.BLANK), **self.BLANK)
        res = rs_pair.compare({"msn": base}, {"msn": cand})
        self.assertFalse(res["green"])
        self.assertIn("msn:app-budget:loads", res["lost"])

    def test_a_memory_cut_in_either_runs_arm_is_not_comparable_never_lost(self):
        # #1879 R2 6303499622: the arm runs at the app's budget, the likeliest capture to reach the cap.
        mem = {"status": "cut", "cut": "memory", "error": "cut: memory (resident 4100 MB over the 4096 MB cap, --max-rss-mb)",
               "settle_stats": {"cut_short": True, "fell_back": False, "cut": "memory"}}
        ok, cut = with_app(site("msn")), with_app(site("msn"), **self.BLANK)
        cut["app_budget"]["rustkit"] = mem
        for base, cand in ((ok, cut), (cut, ok)):
            res = rs_pair.compare({"msn": base}, {"msn": cand})
            self.assertTrue(res["green"], res)
            self.assertEqual(res["lost"], [])
            self.assertTrue(any("msn" in n and "app budget" in n and "cut: memory" in n for n in res["notes"]), res["notes"])

    def test_a_5s_loss_with_the_arm_also_failing_is_lost(self):
        base = site("msn")
        cand = with_app(site("msn", **self.BLANK), **self.BLANK)
        res = rs_pair.compare({"msn": base}, {"msn": cand})
        self.assertFalse(res["green"])
        self.assertIn("msn:loads", res["lost"])

    def test_the_arm_keeps_the_chrome_side_and_live_variant_rules(self):
        base = with_app(WIKI_BASE, readable=True, chrome_words=179, rustkit_words=163)
        cand = with_app(WIKI_CAND, readable=False, chrome_words=218, rustkit_words=163)
        res = rs_pair.compare({"wikipedia": base}, {"wikipedia": cand})
        self.assertTrue(res["green"], res)
        base = with_app(site("walmart"))
        cand = with_app(site("walmart"), **self.BLANK)
        res = rs_pair.compare({"walmart": base}, {"walmart": cand})
        self.assertTrue(res["green"], res)

    def test_an_arm_in_one_run_only_is_a_note(self):
        res = rs_pair.compare({"msn": with_app(site("msn"))}, {"msn": site("msn")})
        self.assertTrue(res["green"])
        self.assertTrue(any("msn" in n and "app budget" in n for n in res["notes"]), res["notes"])

    def test_runs_without_the_arm_are_judged_as_before(self):
        res = rs_pair.compare({"msn": site("msn")}, {"msn": site("msn", **self.BLANK)})
        self.assertEqual(res["lost"], ["msn:loads", "msn:readable", "msn:looks_right"])


SETTLED = {"cut_short": False, "fell_back": False, "virtual_ms": 5000, "max_turn_ms": 5}
CUT_SETTLE = {"cut_short": True, "fell_back": False, "virtual_ms": 550, "max_turn_ms": 1568}


def settle_site(sid, cut):
    rec = site(sid)
    rec["rustkit"] = {"settle_stats": CUT_SETTLE if cut else SETTLED}
    return rec


def fake_recheck(base_cuts, cand_cuts, calls=None):
    """A recheck that reports these cut flags per arm (what make_recheck's captures would)."""
    def recheck(sid):
        if calls is not None:
            calls.append(sid)
        return {"base": list(base_cuts), "cand": list(cand_cuts)}
    return recheck


# A fake realsite_board.py: writes <out>/<site>.json, cut or settled by the plan in $FAKE_PLAN for its
# binary's arm (the bin's file name), the i-th run of that arm taking the i-th flag; logs each run.
FAKE_BOARD = """import json, os, sys
a = sys.argv[1:]
site, binary, out = a[a.index("--site") + 1], a[a.index("--capture-bin") + 1], a[a.index("--out") + 1]
assert "--app-budget-arm" in a
arm = os.path.basename(binary)
log = os.environ["FAKE_LOG"]
n = sum(1 for line in open(log) if line.split()[0] == arm) if os.path.exists(log) else 0
open(log, "a").write("%s %s\\n" % (arm, site))
cut = json.loads(os.environ["FAKE_PLAN"])[arm][n]
os.makedirs(out, exist_ok=True)
stats = {"cut_short": cut, "fell_back": False, "virtual_ms": 550 if cut else 5000, "max_turn_ms": 9}
json.dump({"id": site, "loads": {"pass": True}, "rustkit": {"settle_stats": stats}}, open(os.path.join(out, site + ".json"), "w"))
"""


class CandOnlyCutRecheck(unittest.TestCase):
    """RS-PAIR rule 8 recheck (batches 214-217: candidate-only yahoo / linkedin cuts were live variance, each
    settled by a hand-run 3x-per-arm recheck): a site cut on the candidate only is captured again, 3 runs per
    arm, alternating base and candidate, and is lost only if the candidate's cut rate is higher."""

    def test_candidate_cut_1_of_3_against_base_2_of_3_is_not_a_loss(self):
        calls = []
        res = rs_pair.compare({"yahoo": settle_site("yahoo", False)}, {"yahoo": settle_site("yahoo", True)},
                              recheck=fake_recheck([True, True, False], [False, True, False], calls))
        self.assertEqual(calls, ["yahoo"])
        self.assertTrue(res["green"], res)
        self.assertEqual(res["lost"], [])
        self.assertIn("RS-PAIR RECHECK yahoo: base cut 2/3, cand cut 1/3: variance, not lost", rs_pair.report(res))

    def test_candidate_cut_3_of_3_against_base_0_of_3_is_a_loss(self):
        res = rs_pair.compare({"yahoo": settle_site("yahoo", False)}, {"yahoo": settle_site("yahoo", True)},
                              recheck=fake_recheck([False] * 3, [True] * 3))
        self.assertFalse(res["green"])
        self.assertEqual(res["lost"], ["yahoo:cut"])
        self.assertIn("RS-PAIR RECHECK yahoo: base cut 0/3, cand cut 3/3: lost", rs_pair.report(res))

    def test_equal_cut_rates_are_not_a_loss(self):
        res = rs_pair.compare({"linkedin": settle_site("linkedin", False)}, {"linkedin": settle_site("linkedin", True)},
                              recheck=fake_recheck([True, False, False], [False, False, True]))
        self.assertTrue(res["green"], res)

    def test_only_a_candidate_only_cut_is_rechecked(self):
        calls = []
        rs_pair.compare({"a": settle_site("a", True), "b": settle_site("b", False)},
                        {"a": settle_site("a", True), "b": settle_site("b", False)},
                        recheck=fake_recheck([], [], calls))
        self.assertEqual(calls, [])

    def test_without_a_recheck_a_candidate_only_cut_is_lost_as_before(self):
        res = rs_pair.compare({"yahoo": settle_site("yahoo", False)}, {"yahoo": settle_site("yahoo", True)})
        self.assertEqual(res["lost"], ["yahoo:cut"])

    def test_make_recheck_alternates_arms_with_the_given_bins(self):
        with tempfile.TemporaryDirectory() as tmp:
            t = Path(tmp)
            board = t / "fake_board.py"
            board.write_text(FAKE_BOARD, encoding="utf-8")
            log = t / "runs.log"
            plan = {"base-bin": [True, True, False], "cand-bin": [False, True, False]}
            env = {"FAKE_LOG": str(log), "FAKE_PLAN": json.dumps(plan)}
            recheck = rs_pair.make_recheck(t / "out", t / "base-bin", t / "cand-bin", runs=3, board=board, env=env)
            tally = recheck("yahoo")
            self.assertEqual(tally, {"base": [True, True, False], "cand": [False, True, False]})
            self.assertEqual([line.split()[0] for line in log.read_text(encoding="utf-8").splitlines()],
                             ["base-bin", "cand-bin"] * 3)
            self.assertTrue((t / "out" / "recheck-yahoo" / "cand3" / "yahoo.json").exists())

    def test_a_recheck_run_with_no_site_json_counts_as_cut(self):
        with tempfile.TemporaryDirectory() as tmp:
            t = Path(tmp)
            board = t / "fake_board.py"
            board.write_text("import sys\nsys.exit(3)\n", encoding="utf-8")
            recheck = rs_pair.make_recheck(t / "out", t / "base-bin", t / "cand-bin", runs=2, board=board)
            self.assertEqual(recheck("yahoo"), {"base": [True, True], "cand": [True, True]})


class Need(unittest.TestCase):
    """TEST-CADENCE: `rs_pair.py need` runs the live pair only on an A/B mover or candidate-only cut, a request-path
    change, a default flip or rs_pair = "always"; the nightly pair covers the rest."""
    QUIET = "msn          within A 0.00%  within B 0.00%  across 0.00% 0.00% 0.00% 0.00%  failed: 0\n"
    MOVER = "yahoo        within A 0.00%  within B 0.00%  across 0.40% 0.40% 0.40% 0.40%  failed: 0\n"
    CAND = "ebay         NOT COMPARABLE (B1 settle cut)  CANDIDATE-ONLY CUT (possible slowdown)\n"

    def setUp(self):
        import config
        self.config = config
        self.tmp = tempfile.TemporaryDirectory()
        self.run = Path(self.tmp.name)

    def tearDown(self):
        self.tmp.cleanup()

    def batch(self, extra="", member=""):
        return self.config.parse('number = 1\nbase = "%s"\nbase_tree = "%s"\nworktree = "/x"\n%s\n[[member]]\npr = 7\n'
                                 'head = "%s"\n%s\n' % ("a" * 40, "b" * 40, extra, "c" * 40, member))

    def table(self, text, name="ab.txt"):
        (self.run / name).write_text(text, encoding="utf-8")

    def test_a_quiet_batch_skips(self):
        self.table(self.full())
        self.assertEqual(self.reasons(changed=["crates/rustkit-css/src/lib.rs"]), [])

    def test_a_mover_a_candidate_only_cut_or_a_replay_mover_needs_it(self):
        self.table(self.QUIET + self.MOVER)
        self.assertIn("yahoo", " ".join(self.reasons()))
        self.table(self.QUIET + self.CAND)
        self.assertIn("ebay", " ".join(self.reasons()))
        self.table(self.QUIET)
        (self.run / "times.txt").write_text("[01:02:03] NOTE-JUDGE A/B replay cnn: moved -> bisect with bins/pc-after<pr>\n", encoding="utf-8")
        self.assertIn("cnn", " ".join(self.reasons()))

    def test_no_ab_table_needs_it(self):
        self.assertIn("no A/B table", " ".join(self.reasons()))

    def test_a_request_path_change_a_default_flip_or_always_needs_it(self):
        self.table(self.QUIET)
        self.assertIn("request paths", " ".join(self.reasons(changed=["crates/rustkit-http/src/client.rs"])))
        self.assertIn("#7", " ".join(self.reasons(self.batch(member="default_flip = true"))))
        self.assertIn("always", " ".join(self.reasons(self.batch('rs_pair = "always"'))))

    # Fail closed (R2 on #2007): any A/B evidence short of a full, scored table means NEEDED.
    SITES = ["msn", "yahoo", "ebay"]

    def reasons(self, batch=None, changed=(), sites=None):
        return rs_pair.need_reasons(self.run, batch or self.batch(), list(changed),
                                    self.SITES if sites is None else sites)

    def full(self):
        return "".join(self.QUIET.replace("msn         ", s.ljust(12)) for s in self.SITES)

    def test_a_full_quiet_table_skips(self):
        self.table(self.full())
        self.assertEqual(self.reasons(), [])

    def test_a_table_with_no_rows_needs_it(self):
        self.table("clock: pinned\n")
        self.assertIn("no rows", " ".join(self.reasons()))

    def test_fewer_rows_than_the_site_set_needs_it(self):
        self.table(self.QUIET)
        why = " ".join(self.reasons())
        self.assertIn("not compared", why)
        self.assertIn("yahoo", why)

    def test_a_not_comparable_site_is_not_a_row(self):
        self.table(self.full().replace(self.full().splitlines()[2] + "\n", "") +
                   "ebay         NOT COMPARABLE (A0 settle cut; B1 settle cut)\n")
        self.assertIn("ebay", " ".join(self.reasons()))

    def test_an_unscored_row_needs_it(self):
        self.table(self.full().replace("within A 0.00%", "within A n/a%", 1))
        self.assertIn("unscored", " ".join(self.reasons()))

    def test_an_unreadable_site_set_needs_it(self):
        self.table(self.full())
        self.assertIn("site set", " ".join(rs_pair.need_reasons(self.run, self.batch(), [], None)))

    def test_any_exception_in_need_prints_needed_and_exits_0(self):
        orig = rs_pair.need_reasons
        rs_pair.need_reasons = lambda *a, **k: 1 / 0
        cfg = self.run / "b.toml"
        cfg.write_text('number = 1\nbase = "%s"\nbase_tree = "%s"\nworktree = "/x"\n[[member]]\npr = 7\nhead = "%s"\n'
                       % ("a" * 40, "b" * 40, "c" * 40), encoding="utf-8")
        out = io.StringIO()
        try:
            with contextlib.redirect_stdout(out):
                rc = rs_pair.main(["need", str(self.run), "--config", str(cfg), "--worktree", str(self.run)])
        finally:
            rs_pair.need_reasons = orig
        self.assertEqual(rc, 0)
        self.assertTrue(out.getvalue().startswith("RS-PAIR NEEDED"), out.getvalue())

    def test_rs_pair_parses_and_refuses_other_values(self):
        self.assertEqual(self.batch().rs_pair, "auto")
        self.assertEqual(self.batch('rs_pair = "never"').rs_pair, "never")
        with self.assertRaises(self.config.ConfigError):
            self.batch('rs_pair = "sometimes"')


if __name__ == "__main__":
    unittest.main()
