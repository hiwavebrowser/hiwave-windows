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

if __name__ == "__main__":
    unittest.main()
