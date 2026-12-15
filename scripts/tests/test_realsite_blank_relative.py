#!/usr/bin/env python3
"""LOADS "blank frame" is judged against Chrome's own frame for the site, not only a fixed floor.

chatgpt (board site since 2026-12-07) scored "blank frame (1.99% non-background)" although
RustKit's frame showed the whole page: Chrome's own frame of that sparse white page is only
3.29 % non-background. Rule (coordinator, 2026-12-07): a frame is blank only when it is under
BLANK_MIN_FRACTION (2 %) AND under half of Chrome's own fraction for the site; with no Chrome
frame, the plain 2 % floor. LOADS failing also zeroed READABLE (it reads RustKit's words only
when LOADS passed), so the site lost two points for one wrong verdict. scorer_v2's BLANK_SHELL
uses the same rule.

No browser and no network: the Chrome and RustKit captures are stubbed.
"""

import json
import shutil
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parent.parent.parent
sys.path.insert(0, str(REPO / "scripts"))

import parity_image  # noqa: E402
import realsite_board  # noqa: E402
import scorer_v2  # noqa: E402

# chatgpt on the board, 2026-12-07: RustKit's frame and Chrome's chrome-a.png.
CHATGPT_RUSTKIT, CHATGPT_CHROME = 0.0199, 0.0329


class FrameIsBlank(unittest.TestCase):

    def test_chatgpt_numbers_are_not_blank(self):
        self.assertFalse(realsite_board.frame_is_blank(CHATGPT_RUSTKIT, CHATGPT_CHROME))

    def test_without_a_chrome_frame_the_plain_floor_holds(self):
        self.assertTrue(realsite_board.frame_is_blank(CHATGPT_RUSTKIT, None))

    def test_under_half_of_chrome_is_blank(self):
        self.assertTrue(realsite_board.frame_is_blank(0.0100, CHATGPT_CHROME))
        self.assertTrue(realsite_board.frame_is_blank(0.0199, 0.05))

    def test_a_blank_oracle_is_no_reference(self):
        # #1774 R1 nit 2: Chrome's frame at 0 % let a fully blank RustKit frame pass (0 < 0.5 * 0
        # is false). Chrome's own frame must clear the same floor before it can relax it.
        self.assertTrue(realsite_board.frame_is_blank(0.0, 0.0))
        self.assertTrue(realsite_board.frame_is_blank(0.0100, 0.0150))
        self.assertTrue(scorer_v2.frame_is_blank(0.0, 0.0))

    def test_at_or_over_the_floor_is_never_blank(self):
        self.assertFalse(realsite_board.frame_is_blank(0.02, 0.50))
        self.assertFalse(realsite_board.frame_is_blank(0.30, None))


class Fraction(unittest.TestCase):

    def test_a_png_reads_the_same_as_the_ppm(self):
        d = Path(tempfile.mkdtemp(prefix="blankrel_"))
        try:
            w, h = 8, 4
            rgb = bytearray()
            for y in range(h):
                for x in range(w):
                    rgb += bytes((0, 0, 0)) if (x < 3 and y == 1) else bytes((255, 255, 255))
            (d / "f.ppm").write_bytes(b"P6\n%d %d\n255\n" % (w, h) + bytes(rgb))
            parity_image.write_png(d / "f.png", parity_image.Image(w, h, bytes(rgb)))
            ppm = realsite_board.non_background_fraction(d / "f.ppm")
            self.assertAlmostEqual(ppm, 3 / 32)
            self.assertEqual(realsite_board.non_background_fraction(d / "f.png"), ppm)
        finally:
            shutil.rmtree(d, ignore_errors=True)


def score(rustkit_fraction, chrome_fraction):
    out = Path(tempfile.mkdtemp(prefix="blankrel_"))

    def chrome(url, png, text_json, width, height, env, har_path=None):
        Path(png).write_bytes(b"png")
        Path(text_json).write_text(json.dumps({"url": url, "text": "Where should we begin"}), encoding="utf-8")
        return {"status": "ok", "final_url": url, "http_status": 200,
                "browser_version": realsite_board.PINNED_CHROME_VERSION}

    def rustkit(cmd, timeout, env=None, **_kw):
        Path(cmd[cmd.index("--dump-frame") + 1]).write_bytes(b"ppm")
        Path(cmd[cmd.index("--dump-display-list") + 1]).write_text(json.dumps(
            {"commands": [{"op": "text", "text": "Where should we begin", "x": 500, "y": 400}]}), encoding="utf-8")
        return {"status": "ok"}, None, 0

    def fraction(path):
        return chrome_fraction if Path(path).suffix == ".png" else rustkit_fraction

    try:
        with mock.patch.object(realsite_board, "chrome_capture", chrome), \
             mock.patch.object(realsite_board, "run_json", rustkit), \
             mock.patch.object(realsite_board, "probe_access",
                               lambda url: {"status": 200, "vendor": None, "blocked": False}), \
             mock.patch.object(realsite_board, "pixel_diff",
                               lambda a, b, d, env: {"diffPercent": 1.0}), \
             mock.patch.object(realsite_board, "non_background_fraction", fraction):
            return realsite_board.score_site({"id": "chatgpt", "url": "https://chatgpt.com/"},
                                             Path("/bin/true"), out, 1280, 800, {})
    finally:
        shutil.rmtree(out, ignore_errors=True)


class Site(unittest.TestCase):

    def test_chatgpt_loads_and_its_words_are_read(self):
        r = score(CHATGPT_RUSTKIT, CHATGPT_CHROME)
        self.assertTrue(r["loads"]["pass"], r["loads"])
        self.assertEqual(r["chrome_non_background_fraction"], CHATGPT_CHROME)
        self.assertTrue(r["readable"]["pass"], r["readable"])

    def test_under_half_of_chrome_stays_blank_and_names_chrome(self):
        r = score(0.0100, CHATGPT_CHROME)
        self.assertFalse(r["loads"]["pass"])
        self.assertEqual(r["loads"]["why"], "blank frame (1.00% non-background; Chrome 3.29%)")


    def test_a_blank_rustkit_frame_against_a_blank_chrome_frame_is_oracle_blank(self):
        r = score(0.0, 0.0)
        self.assertFalse(r["loads"]["pass"], r["loads"])
        self.assertEqual(r["loads"]["why"],
                         "oracle-blank: blank frame (0.00% non-background; Chrome 0.00% is under the floor too)")


class ScorerV2(unittest.TestCase):

    def record(self):
        return {
            "id": "chatgpt",
            "loads": {"pass": False, "why": "blank frame (1.99% non-background)"},
            "readable": {"pass": False, "chrome_words": 60, "rustkit_words": 0},
            "looks_right": {"pass": False},
            "rustkit": {"script_stats": {"ran": 16, "threw": 1}},
        }

    def features(self, frac):
        return {"non_bg_fraction": frac, "color_count": 271,
                "region_fractions": {"top": 0.02, "mid": 0.01, "bot": 0.01, "mid_center": 0.01},
                "v_span": 0.9888, "h_span": 0.9}

    def test_chatgpt_is_not_a_blank_shell(self):
        cat, _, _ = scorer_v2.classify_frame("chatgpt", self.record(), self.features(0.0176),
                                             {"color_count": 900, "non_bg_fraction": 0.0329})
        self.assertNotEqual(cat, "BLANK_SHELL")

    def test_a_blank_frame_against_a_blank_chrome_frame_is_a_blank_shell(self):
        rec = self.record()
        rec["readable"]["rustkit_words"] = 0
        cat, _, _ = scorer_v2.classify_frame("chatgpt", rec, self.features(0.0),
                                             {"color_count": 1, "non_bg_fraction": 0.0})
        self.assertEqual(cat, "BLANK_SHELL")

    def test_under_half_of_chrome_is_still_a_blank_shell(self):
        cat, _, _ = scorer_v2.classify_frame("chatgpt", self.record(), self.features(0.0100),
                                             {"color_count": 900, "non_bg_fraction": 0.0329})
        self.assertEqual(cat, "BLANK_SHELL")


if __name__ == "__main__":
    unittest.main()
