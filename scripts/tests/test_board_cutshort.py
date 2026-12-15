#!/usr/bin/env python3
"""BOARD-CUTSHORT: a capture whose settle was cut short is NOT COMPARABLE, never a diff or a mover.

DO-POLY-DROP (12-11): develop's digitalocean replay capture was cut after 8 settle turns (about 3 s each
on a loaded machine) and fell back to its pre-settle frame, from before the cookie banner; the
candidate's settled fully and drew it. The board diff read the 190k-pixel band as a renderer bug.
Every comparison of two captures must name such a pair NOT COMPARABLE with the reason: the
replay board diff (realsite_har.py compare), the gate A/B (stages.ab_site), RS-PAIR (rs_pair.compare)
and the gate's replay verdict.

No browser, no engine: fixture captures and fake parity-capture binaries.
Run by the script guards (`for t in scripts/tests/test_*.py; do python3 "$t"; done`).
"""

import contextlib
import io
import json
import stat
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent.parent
sys.path.insert(0, str(REPO / "scripts"))
sys.path.insert(0, str(REPO / "scripts" / "gate"))

import capture_settle  # noqa: E402
import parse  # noqa: E402
import realsite_har  # noqa: E402
import rs_pair  # noqa: E402
import stages  # noqa: E402

CUT = {"turns": 8, "wall_ms": 5775, "max_turn_ms": 2984, "virtual_ms": 100, "cut_short": True, "fell_back": True}
# parity-capture's line when its memory cap ended the capture (--max-rss-mb, REPLAY-INTERRUPT-DEFAULT).
MEMORY = {"status": "cut", "cut": "memory", "rss_mb": 4200, "max_rss_mb": 4096,
          "error": "cut: memory (resident 4200 MB over the 4096 MB cap, --max-rss-mb)",
          "settle_stats": {"cut_short": True, "fell_back": False, "cut": "memory"}}
FULL = {"turns": 108, "wall_ms": 2780, "max_turn_ms": 1917, "virtual_ms": 5000, "cut_short": False, "fell_back": False}


def ppm(level, n=16):
    return b"P6\n4 4\n255\n" + bytes([level]) * 48


def replay_dir(root, site, level, settle, first=None, status="ok"):
    """A replay capture directory as realsite_har.py replay leaves it. `first`: the first pass's cut
    reason when it was retried pinned (`settle_retry`); `status`: the final run's."""
    d = Path(root) / site
    d.mkdir(parents=True)
    (d / "rustkit.ppm").write_bytes(ppm(level))
    capture = {"status": status, "settle_stats": settle} if settle else {"status": status}
    rec = {"status": status, "capture": capture}
    if first:
        rec["settle_retry"] = {"first": first, "clock": "pinned"}
    (d / "replay.json").write_text(json.dumps(rec), encoding="utf-8")
    return d


FIRST_CUT = capture_settle.cut_reason({"settle_stats": CUT})

# A fake parity-capture: cut on the real clock; on the pinned clock it settles, or crashes when
# PINNED_CRASH is set (no JSON, no frame).
FAKE_REPLAY_CAPTURE = textwrap.dedent(
    """
    import json, os, sys
    from pathlib import Path
    a = sys.argv[1:]
    pinned = "--deterministic-clock" in a
    if pinned and os.environ.get("PINNED_CRASH"):
        sys.exit(101)
    Path(a[a.index("--dump-frame") + 1]).write_bytes(b"P6\\n1 1\\n255\\n\\0\\0\\0")
    stats = %s if pinned else %s
    print(json.dumps({"status": "ok", "settle_stats": stats}))
    """
) % (json.dumps(FULL).replace("false", "False").replace("true", "True"),
     json.dumps(CUT).replace("false", "False").replace("true", "True"))


class ReplayBoardDiff(unittest.TestCase):
    """The a1-style board80 diff: two arms' replay captures of one site."""

    def test_a_pair_where_one_side_fell_back_is_not_comparable_not_a_diff(self):
        with tempfile.TemporaryDirectory() as t:
            base = replay_dir(Path(t) / "base", "digitalocean", 244, CUT)
            cand = replay_dir(Path(t) / "cand", "digitalocean", 0, FULL)
            verdict, why = realsite_har.compare_dirs(base, cand)
        self.assertEqual(verdict, "not_comparable")
        self.assertIn("base settle cut short at 100 virtual ms", why)
        self.assertIn("fell back to the pre-settle frame", why)

    def test_a_cut_on_the_candidate_only_is_a_possible_slowdown_not_quiet(self):
        with tempfile.TemporaryDirectory() as t:
            base = replay_dir(Path(t) / "base", "a", 244, FULL)
            cand = replay_dir(Path(t) / "cand", "a", 244, CUT)
            verdict, why = realsite_har.compare_dirs(base, cand)
        self.assertEqual(verdict, "cand_cut")
        self.assertIn("candidate-only cut (possible slowdown)", why)

    def test_a_memory_cut_on_the_candidate_only_is_not_comparable_not_a_slowdown(self):
        # REPLAY-INTERRUPT-DEFAULT: the memory cap is the tool's limit, not the candidate's speed.
        with tempfile.TemporaryDirectory() as t:
            base = replay_dir(Path(t) / "base", "wordpress", 244, FULL)
            cand = replay_dir(Path(t) / "cand", "wordpress", 244, None)
            (cand / "replay.json").write_text(json.dumps({"status": "cut", "capture": MEMORY,
                                                          "not_comparable": capture_settle.cut_reason(MEMORY)}), encoding="utf-8")
            for b, c in ((base, cand), (cand, base)):
                verdict, why = realsite_har.compare_dirs(b, c)
                self.assertEqual(verdict, "not_comparable", why)
                self.assertIn("cut: memory", why)

    def test_compare_exits_2_when_nothing_could_be_compared(self):
        with tempfile.TemporaryDirectory() as t:
            replay_dir(Path(t) / "base", "a", 244, CUT)
            replay_dir(Path(t) / "cand", "a", 0, FULL)
            with contextlib.redirect_stdout(io.StringIO()) as out:
                rc = realsite_har.compare_main(Path(t) / "base", Path(t) / "cand", [])
        self.assertEqual(rc, 2, out.getvalue())
        self.assertIn("nothing could be compared", out.getvalue())

    def test_a_replay_json_whose_root_is_not_an_object_is_read_as_no_record(self):
        with tempfile.TemporaryDirectory() as t:
            for root in ("[]", "null", "3"):
                (Path(t) / "replay.json").write_text(root, encoding="utf-8")
                self.assertIsNone(capture_settle.dir_cut_reason(t))

    def test_full_settles_on_both_sides_are_compared(self):
        with tempfile.TemporaryDirectory() as t:
            base = replay_dir(Path(t) / "base", "a", 244, FULL)
            cand = replay_dir(Path(t) / "cand", "a", 0, None)
            self.assertEqual(realsite_har.compare_dirs(base, cand), ("differ", "16 pixels"))
            same = replay_dir(Path(t) / "same", "a", 244, FULL)
            self.assertEqual(realsite_har.compare_dirs(base, same), ("identical", ""))


    def test_a_candidate_cut_on_the_real_clock_is_named_even_when_its_pinned_retry_settled(self):
        # #1871 R1 HOLD 1: dir_cut_reason ignored settle_retry, so this read IDENTICAL, exit 0.
        with tempfile.TemporaryDirectory() as t:
            replay_dir(Path(t) / "base", "a", 244, FULL)
            cand = replay_dir(Path(t) / "cand", "a", 244, FULL, first=FIRST_CUT)
            verdict, why = realsite_har.compare_dirs(Path(t) / "base" / "a", cand)
            self.assertEqual(verdict, "cand_cut")
            self.assertIn("candidate-only cut (possible slowdown)", why)
            self.assertIn("pinned retry settled", why)
            with contextlib.redirect_stdout(io.StringIO()) as out:
                rc = realsite_har.compare_main(Path(t) / "base", Path(t) / "cand", [])
        self.assertEqual(rc, 1, out.getvalue())
        self.assertIn("cand_cut=['a']", out.getvalue())

    def test_first_passes_cut_on_the_base_too_are_load_noise_and_compared(self):
        with tempfile.TemporaryDirectory() as t:
            for base_first in (FIRST_CUT, None):
                root = Path(t) / str(bool(base_first))
                base = replay_dir(root / "base", "a", 244, FULL, first=base_first)
                cand = replay_dir(root / "cand", "a", 244, FULL, first=FIRST_CUT if base_first else None)
                self.assertEqual(realsite_har.compare_dirs(base, cand), ("identical", ""))
            # The base's first pass cut alone: no slowdown on the candidate.
            base = replay_dir(Path(t) / "b2", "a", 244, FULL, first=FIRST_CUT)
            cand = replay_dir(Path(t) / "c2", "a", 244, FULL)
            self.assertEqual(realsite_har.compare_dirs(base, cand), ("identical", ""))

    def test_a_cut_capture_whose_pinned_retry_crashed_is_never_compared_as_a_frame(self):
        # #1871 R1 HOLD 2: the cut first pass's frame stayed and read DIFFER (or IDENTICAL).
        with tempfile.TemporaryDirectory() as t:
            ok = replay_dir(Path(t) / "ok", "a", 244, FULL)
            crashed = replay_dir(Path(t) / "crashed", "a", 244, None, first=FIRST_CUT, status="crash")
            verdict, why = realsite_har.compare_dirs(ok, crashed)
            self.assertEqual(verdict, "cand_cut")
            self.assertIn("pinned retry ended crash", why)
            verdict, why = realsite_har.compare_dirs(crashed, ok)
            self.assertEqual(verdict, "not_comparable")
            self.assertIn("pinned retry ended crash", why)

    def test_a_capture_that_did_not_end_ok_is_missing_not_a_frame(self):
        with tempfile.TemporaryDirectory() as t:
            ok = replay_dir(Path(t) / "ok", "a", 244, FULL)
            timed_out = replay_dir(Path(t) / "to", "a", 244, None, status="timeout")
            self.assertEqual(realsite_har.compare_dirs(ok, timed_out), ("missing", "cand timeout"))

    def test_replay_removes_the_cut_frame_before_the_pinned_retry(self):
        # The retry crashes: no frame is left behind, and the directory reads cut.
        sys.path.insert(0, str(REPO / "scripts" / "tests"))
        from test_realsite_archive_inputs import STUB_SERVER, entry, har
        import gzip
        import os
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            (d / "server.py").write_text(STUB_SERVER, encoding="utf-8")
            (d / "capture.py").write_text(FAKE_REPLAY_CAPTURE, encoding="utf-8")
            capture = d / "capture.sh"
            capture.write_text("#!/bin/sh\nexec %s %s \"$@\"\n" % (sys.executable, d / "capture.py"), encoding="utf-8")
            capture.chmod(capture.stat().st_mode | stat.S_IEXEC)
            with gzip.open(d / "rustkit.har.gz", "wt", encoding="utf-8") as f:
                json.dump(har(entry("https://a.test/", text="<html>x</html>")), f)
            for crash in ("1", ""):
                out = d / ("crash" if crash else "settled")
                os.environ["PINNED_CRASH"] = crash
                try:
                    res = realsite_har.replay_site(d / "rustkit.har.gz", "https://a.test/", str(capture), out,
                                                   server=d / "server.py", width=4, height=4, timeout_ms=5000)
                finally:
                    os.environ.pop("PINNED_CRASH", None)
                self.assertEqual(res["settle_retry"]["first"], FIRST_CUT)
                if crash:
                    self.assertEqual(res["status"], "crash")
                    self.assertFalse((out / "rustkit.ppm").exists(), "the cut first pass's frame was left")
                    self.assertIn("pinned retry ended crash", capture_settle.dir_cut_reason(out))
                else:
                    self.assertEqual(res["status"], "ok")
                    self.assertTrue((out / "rustkit.ppm").exists())
                    self.assertIsNone(capture_settle.dir_cut_reason(out))
                    self.assertEqual(capture_settle.dir_first_cut(out), FIRST_CUT)

    def test_a_site_in_one_root_only_is_missing_not_left_out(self):
        with tempfile.TemporaryDirectory() as t:
            replay_dir(Path(t) / "base", "a", 244, FULL)
            replay_dir(Path(t) / "cand", "a", 244, FULL)
            replay_dir(Path(t) / "base", "b", 244, FULL)
            with contextlib.redirect_stdout(io.StringIO()) as out:
                rc = realsite_har.compare_main(Path(t) / "base", Path(t) / "cand", [])
        self.assertIn("missing=['b']", out.getvalue())
        self.assertEqual(rc, 0, out.getvalue())


class GateAB(unittest.TestCase):
    """stages.ab_site: the batch's 19-site A/B, with fake parity-capture binaries."""

    FAKE = textwrap.dedent("""\
        #!{python}
        import json, pathlib, sys
        args = sys.argv[1:]
        with open(sys.argv[0] + '.argv', 'a') as f:
            f.write(json.dumps(args) + '\\n')
        mode, level = pathlib.Path(sys.argv[0]).name.split('-')
        pathlib.Path(args[args.index('--dump-frame') + 1]).write_bytes(b'P6\\n4 4\\n255\\n' + bytes([int(level)]) * 48)
        out = {{'status': 'ok'}}
        if mode == 'mem':
            out = {mem}
        elif mode == 'cutpin' or (mode == 'cut' and '--deterministic-clock' not in args):
            out['settle_stats'] = {cut}
        print(json.dumps(out))
        """)

    def bins(self, t, *names):
        out = []
        for n in names:
            p = Path(t) / n
            p.write_text(self.FAKE.format(python=sys.executable, cut=repr(CUT), mem=repr(MEMORY)), encoding="utf-8")
            p.chmod(p.stat().st_mode | stat.S_IXUSR)
            out.append(p)
        return out

    def test_a_cut_capture_is_retried_pinned_and_a_still_cut_one_is_never_a_mover(self):
        with tempfile.TemporaryDirectory() as t:
            a, b = self.bins(t, "ok-255", "cutpin-0")
            line = stages.ab_site(a, b, Path(t), {"id": "digitalocean", "url": "https://x.test/"}, False)
            self.assertIn("NOT COMPARABLE", line)
            self.assertEqual(parse.ab_rows(line), [], "a not-comparable line is no row, so never a mover")
            self.assertEqual([s for s, _ in parse.ab_not_comparable(line)], ["digitalocean"])
            self.assertIn("not comparable 1 (digitalocean)", stages.ab_summary("ab", False, line, 1))
            self.assertEqual(len((Path(t) / "cutpin-0.argv").read_text(encoding="utf-8").splitlines()), 4,
                             "two captures a pass, a pass on each clock")

    def test_a_retry_that_settles_is_compared_on_the_pinned_clock(self):
        with tempfile.TemporaryDirectory() as t:
            a, b = self.bins(t, "ok-255", "cut-0")
            line = stages.ab_site(a, b, Path(t), {"id": "alpha", "url": "https://x.test/"}, False)
            rows = parse.ab_rows(line)
            self.assertEqual(len(rows), 1, line)
            self.assertTrue(rows[0]["mover"], "a real difference on comparable captures still moves")
            self.assertIn("retried on the pinned clock", line)
            argv = [json.loads(l) for l in (Path(t) / "cut-0.argv").read_text(encoding="utf-8").splitlines()]
            self.assertEqual(["--deterministic-clock" in x for x in argv], [False, False, True, True])


    def test_a_candidate_only_cut_is_named_even_when_the_pinned_retry_settles(self):
        with tempfile.TemporaryDirectory() as t:
            a, b = self.bins(t, "ok-255", "cut-255")
            line = stages.ab_site(a, b, Path(t), {"id": "alpha", "url": "https://x.test/"}, False)
            self.assertIn("CANDIDATE-ONLY CUT (possible slowdown)", line)
            self.assertEqual(parse.ab_cand_only(line), ["alpha"])
            self.assertEqual(parse.ab_retried(line), ["alpha"])
            self.assertFalse(parse.ab_rows(line)[0]["mover"], "the pixels match on the pinned retry")
            summary = stages.ab_summary("ab", False, line, 1)
            self.assertIn("retried pinned 1 (alpha)", summary)
            self.assertIn("candidate-only cut 1 (alpha)", summary)
            notes = stages.ab_cut_notes(line, 19)
            self.assertTrue(any(n.startswith("NOTE-JUDGE A/B alpha cut on the candidate only") for n in notes), notes)
            self.assertTrue(any("alpha retried on the pinned clock" in n for n in notes), notes)

    def test_a_base_only_cut_is_retried_without_the_slowdown_mark(self):
        with tempfile.TemporaryDirectory() as t:
            a, b = self.bins(t, "cut-255", "ok-255")
            line = stages.ab_site(a, b, Path(t), {"id": "alpha", "url": "https://x.test/"}, False)
            self.assertNotIn("CANDIDATE-ONLY", line)
            self.assertEqual(parse.ab_retried(line), ["alpha"])

    def test_a_memory_cut_on_the_candidate_only_is_not_comparable_without_the_slowdown_mark(self):
        with tempfile.TemporaryDirectory() as t:
            a, b = self.bins(t, "ok-255", "mem-255")
            line = stages.ab_site(a, b, Path(t), {"id": "wordpress", "url": "https://x.test/"}, False)
            self.assertIn("NOT COMPARABLE", line)
            self.assertIn("cut: memory", line)
            self.assertNotIn("CANDIDATE-ONLY", line)
            self.assertEqual(parse.ab_cand_only(line), [])
            self.assertEqual(parse.ab_rows(line), [], "never a mover")

    def test_a_memory_cut_beside_a_real_settle_cut_keeps_the_slowdown_mark(self):
        # #1879 R2 nit 1: only a candidate whose cuts are all the memory cap loses the mark.
        mem, settle = capture_settle.cut_reason(MEMORY), capture_settle.cut_reason({"settle_stats": CUT})
        self.assertTrue(stages._cand_only([None, mem, None, settle]))
        self.assertFalse(stages._cand_only([None, mem, None, mem]))
        frames = {("base", 1): "a", ("base", 2): "a", ("head", 1): "b", ("head", 2): "a"}
        same, line = stages.replay_verdict("x", frames, {("head", 1): mem, ("head", 2): settle})
        self.assertTrue(line.startswith("NOTE-JUDGE"), line)

    def test_most_sites_not_comparable_is_a_note_judge(self):
        text = "\n".join("s%d          NOT COMPARABLE (A0 settle cut short at 100 virtual ms)" % i for i in range(10))
        notes = stages.ab_cut_notes(text, 19)
        self.assertTrue(any(n.startswith("NOTE-JUDGE A/B 10 of 19 sites NOT COMPARABLE") for n in notes), notes)
        self.assertFalse(any("of 19 sites" in n for n in stages.ab_cut_notes(text, 25)))


class RsPair(unittest.TestCase):
    def rec(self, settle, passed):
        chk = {"pass": passed}
        rk = {"status": "ok", "settle_stats": settle} if settle else {"status": "ok"}
        return {"id": "digitalocean", "rustkit": rk, "loads": dict(chk), "readable": dict(chk),
                "looks_right": dict(chk)}

    def test_a_base_cut_or_both_cut_is_not_comparable(self):
        for base, cand in ((CUT, FULL), (CUT, CUT)):
            res = rs_pair.compare({"digitalocean": self.rec(base, True)}, {"digitalocean": self.rec(cand, False)})
            self.assertTrue(res["green"], res)
            self.assertEqual(res["lost"], [])
            self.assertEqual(res["not_comparable"], ["digitalocean"])
            self.assertIn("NOT COMPARABLE: base settle cut short", rs_pair.report(res))

    def test_a_cut_on_the_candidate_only_while_the_base_settled_is_lost(self):
        # R2 on #1871: a candidate slow enough to be cut is what RS-PAIR exists to catch.
        res = rs_pair.compare({"digitalocean": self.rec(FULL, True)}, {"digitalocean": self.rec(CUT, False)})
        self.assertFalse(res["green"], res)
        self.assertEqual(res["lost"], ["digitalocean:cut"])
        self.assertIn("candidate-only cut (possible slowdown)", rs_pair.report(res))
        self.assertTrue(rs_pair.report(res).endswith("RS-PAIR RED: lost ['digitalocean:cut']"))

    def test_a_memory_cut_on_either_side_is_not_comparable_never_lost(self):
        # REPLAY-INTERRUPT-DEFAULT: a candidate-only memory cut is the tool's cap, not a slowdown.
        mem = dict(self.rec(None, False), rustkit=dict(MEMORY), cut="memory")
        for base, cand in ((self.rec(FULL, True), mem), (mem, self.rec(FULL, False))):
            res = rs_pair.compare({"digitalocean": base}, {"digitalocean": cand})
            self.assertTrue(res["green"], res)
            self.assertEqual(res["lost"], [])
            self.assertEqual(res["not_comparable"], ["digitalocean"])
            self.assertIn("cut: memory", rs_pair.report(res))

    def test_a_loss_on_full_settles_is_still_lost(self):
        res = rs_pair.compare({"digitalocean": self.rec(FULL, True)}, {"digitalocean": self.rec(None, False)})
        self.assertFalse(res["green"])


class GateReplay(unittest.TestCase):
    def test_a_cut_replay_is_not_comparable_rather_than_identical_or_a_mover(self):
        frames = {("base", 1): "aaa", ("base", 2): "aaa", ("head", 1): "aaa", ("head", 2): "aaa"}
        same, line = stages.replay_verdict("digitalocean", frames, {("base", 2): "settle cut short at 100 virtual ms"})
        self.assertFalse(same)
        self.assertIn("NOT COMPARABLE", line)
        self.assertNotIn("NOTE-JUDGE", line)
        self.assertTrue(stages.replay_verdict("digitalocean", frames)[0])

    def test_a_replay_cut_on_the_head_only_is_a_note_judge(self):
        frames = {("base", 1): "aaa", ("base", 2): "aaa", ("head", 1): "aaa", ("head", 2): "aaa"}
        same, line = stages.replay_verdict("digitalocean", frames, {("head", 1): "settle cut short at 100 virtual ms"})
        self.assertFalse(same)
        self.assertTrue(line.startswith("NOTE-JUDGE replay digitalocean: candidate-only cut (possible slowdown)"), line)


    def test_a_memory_cut_on_the_head_only_is_not_comparable_not_a_note_judge(self):
        frames = {("base", 1): "aaa", ("base", 2): "aaa", ("head", 1): "MISSING", ("head", 2): "aaa"}
        same, line = stages.replay_verdict("wordpress", frames, {("head", 1): capture_settle.cut_reason(MEMORY)})
        self.assertFalse(same)
        self.assertIn("NOT COMPARABLE", line)
        self.assertIn("cut: memory", line)
        self.assertNotIn("NOTE-JUDGE", line)


class CutReason(unittest.TestCase):
    def test_reads_a_capture_a_replay_record_and_a_board_record(self):
        self.assertIsNone(capture_settle.cut_reason({"status": "ok"}))
        self.assertIsNone(capture_settle.cut_reason({"settle_stats": FULL}))
        self.assertIn("cut short", capture_settle.cut_reason({"settle_stats": {"cut_short": True}}))
        self.assertIn("fell back", capture_settle.cut_reason({"capture": {"settle_stats": CUT}}))
        self.assertIn("fell back", capture_settle.cut_reason({"rustkit": {"settle_stats": CUT}}))

    def test_a_memory_cut_reads_as_cut_memory_and_pairs_not_comparable_on_either_side(self):
        why = capture_settle.cut_reason(MEMORY)
        self.assertTrue(why.startswith("cut: memory"), why)
        self.assertEqual(capture_settle.cut_reason({"rustkit": MEMORY}), why)
        self.assertEqual(capture_settle.cut_reason({"status": "cut", "cut": "memory"}), "cut: memory")
        for base, cand in ((None, why), (why, None), (why, why)):
            self.assertEqual(capture_settle.pair_verdict(base, cand)[0], "not_comparable")
        self.assertEqual(capture_settle.pair_verdict(None, capture_settle.cut_reason({"settle_stats": CUT}))[0], "cand_cut")



class PixelDiff(unittest.TestCase):
    """stages.pdiff reads the same without numpy (the hosted CI runner has none) as with it."""

    def test_the_pure_python_diff_matches_numpy(self):
        a = bytes([10, 20, 30] * 16)
        b = bytearray(a)
        b[0:3] = bytes([19, 20, 30])  # one channel off by 9: moved
        b[3:6] = bytes([18, 20, 30])  # off by 8: not moved
        b = bytes(b)
        raw = stages.pdiff(stages.RawPixels(4, 4, a), stages.RawPixels(4, 4, b))
        self.assertEqual(raw, 100 / 16)
        self.assertEqual(stages.pdiff(stages.RawPixels(4, 4, a), stages.RawPixels(4, 3, a[:36])), 100.0)
        try:
            import numpy as np
        except ImportError:
            return
        arr = lambda px: np.frombuffer(px, dtype=np.uint8).astype(np.int16).reshape(4, 4, 3)
        self.assertEqual(stages.pdiff(arr(a), arr(b)), raw)


if __name__ == "__main__":
    unittest.main()
