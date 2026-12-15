"""tools/frames/summarize.py (SCROLL-LAG phase 1): percentiles, long frames, causes, and the
full-page rebuild flag during a scroll, on a frame log written by hand in the engine's format
(crates/rustkit-engine/src/frame_log.rs, pinned by frame_log_tests)."""

import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "frames"))

import summarize  # noqa: E402


def frame(t, ms, cause="raster", inp=None, rebuild=False, new=True, role="page"):
    phases = {p: 0.0 for p in summarize.PHASES}
    phases[cause] = ms
    return {
        "t_ms": t, "interval_ms": 16.0, "view": 3, "role": role, "url": "https://shop.test/sch",
        "nav": 1, "generation": int(t), "new": new, "input": inp, "input_to_present_ms": 20.0 if inp else None,
        "phases_ms": phases, "threads": {"page": "main", "present": "main"},
        "counters": {"elements_restyled": 5, "boxes_laid_out": 9, "display_items": 40, "layout_passes": 1,
                     "style_builds": 1, "full_rebuilds": int(rebuild), "full_rebuild": rebuild},
        "raster": {"commands": 40, "culled": 0, "quads": 10},
        "frame_ms": ms, "over_16ms": ms > 16.7, "over_50ms": ms > 50.0,
    }


WHEEL = {"kind": "trackpad", "dx": 0.0, "dy": -12.0, "phase": "changed", "events": 1}


class SummarizeTests(unittest.TestCase):
    def write(self, rows):
        f = tempfile.NamedTemporaryFile("w", suffix=".jsonl", delete=False)
        f.write(json.dumps({"frame_log": 1, "pid": 1}) + "\n")
        for r in rows:
            f.write(json.dumps(r) + "\n")
        f.close()
        return f.name

    def test_percentiles_long_frames_causes_and_rebuilds(self):
        rows = [frame(0, 4.0)]
        rows += [frame(1000 + i * 16, 8.0, "raster", WHEEL) for i in range(10)]
        rows.append(frame(1200, 80.0, "style", rebuild=True))  # the listener's restyle, in the tail
        rows.append(frame(5000, 30.0, "script"))  # long, not in a scroll
        rows.append(frame(5100, 500.0, "script", role="chrome"))  # the app's own view: left out
        rows.append(frame(5200, 900.0, "raster", new=False))  # a redraw: left out
        frames = summarize.load(self.write(rows))
        self.assertEqual(len(frames), 15, "the header is not a frame")
        text = summarize.summarize(frames)
        self.assertIn("frames: 13 (11 during a scroll)", text)
        self.assertIn("long frames: 2 over 16.7 ms, 1 over 50 ms", text)
        self.assertIn("long scroll frames: 1 over 16.7 ms, 1 over 50 ms", text)
        self.assertIn("frame time, all: n=13 p50=8.0", text)
        self.assertIn("FULL-PAGE REBUILDS DURING A SCROLL: 1", text)
        self.assertRegex(text, r"style\s+frames=1\s+long=1\s+scroll=1")
        self.assertRegex(text, r"raster\s+frames=11\s+long=0\s+scroll=10")
        worst = text.split("worst 13 frames:")[1]
        self.assertLess(worst.index("frame=80.0ms"), worst.index("frame=30.0ms"))
        self.assertNotIn("500.0", text)

    def test_a_gestures_first_frame_is_not_a_scroll_interval(self):
        began = dict(WHEEL, phase="began")
        rows = [frame(0, 5.0, inp=began), frame(16, 5.0, inp=WHEEL), frame(32, 5.0, inp=WHEEL)]
        second = frame(5000, 5.0, inp=began)
        second["interval_ms"] = 4968.0  # the idle gap between the two gestures
        rows += [second, frame(5016, 5.0, inp=WHEEL)]
        text = summarize.summarize(summarize.load(self.write(rows)))
        self.assertIn("interval between scroll frames: n=3 p50=16.0 p95=16.0 p99=16.0 max=16.0", text)

    def test_a_rebuild_outside_a_scroll_is_not_flagged(self):
        rows = [frame(0, 8.0, inp=WHEEL), frame(2000, 60.0, "style", rebuild=True)]
        text = summarize.summarize(summarize.load(self.write(rows)))
        self.assertIn("full-page rebuilds during a scroll: none", text)

    def test_the_acquire_wait_is_reported_apart_and_not_counted_as_work(self):
        # SCROLL-LAG-2 A4: 15 ms waiting for the drawable, 5 ms of work, at 60 fps.
        rows = []
        for i in range(10):
            f = frame(1000 + i * 16.7, 5.0, "raster", WHEEL)
            f["interval_ms"] = 16.7
            f["acquire_wait_ms"] = 15.0
            rows.append(f)
        text = summarize.summarize(summarize.load(self.write(rows)))
        self.assertIn("long frames: 0 over 16.7 ms, 0 over 50 ms", text)
        self.assertIn("frame time, scroll: n=10 p50=5.0", text)
        self.assertIn("acquire wait for the drawable (vsync; not in frame time), scroll: n=10 p50=15.0", text)
        self.assertIn("acquire_wait=15.0ms", text)

    def test_an_acquire_wait_over_one_vsync_is_flagged_as_gpu_backpressure(self):
        # #1868 R2: on Metal the acquire also blocks while earlier frames' GPU work holds every
        # drawable. A wait longer than one vsync interval is not pacing: a GPU-bound frame.
        rows = []
        for i in range(10):
            f = frame(1000 + i * 16.7, 5.0, "raster", WHEEL)
            f["acquire_wait_ms"] = 11.0
            rows.append(f)
        slow = frame(1200, 6.0, "raster", WHEEL)
        slow["acquire_wait_ms"] = 30.0
        rows.append(slow)
        text = summarize.summarize(summarize.load(self.write(rows)))
        self.assertIn("long frames: 0 over 16.7 ms, 0 over 50 ms", text)
        self.assertIn("GPU backpressure (acquire wait over 16.7 ms): 1 frames (1 during a scroll), p95=30.0 ms", text)
        flagged = [l for l in text.splitlines() if "GPU-BACKPRESSURE" in l]
        self.assertEqual(len(flagged), 1, text)
        self.assertIn("acquire_wait=30.0ms", flagged[0])

    def test_an_older_log_has_its_composite_taken_out_of_frame_time(self):
        # Logs written before acquire_wait_ms counted the acquire as the "composite" phase, inside
        # frame_ms and the long marks: summarize reads them the new way.
        rows = []
        for i in range(10):
            f = frame(1000 + i * 16.7, 5.0, "raster", WHEEL)
            f["phases_ms"]["composite"] = 15.0
            f["frame_ms"] = 20.0
            f["over_16ms"] = True
            rows.append(f)
        text = summarize.summarize(summarize.load(self.write(rows)))
        self.assertIn("long frames: 0 over 16.7 ms, 0 over 50 ms", text)
        self.assertIn("frame time, scroll: n=10 p50=5.0", text)
        self.assertIn("acquire wait for the drawable (vsync; not in frame time), scroll: n=10 p50=15.0", text)
        self.assertRegex(text, r"raster\s+frames=10")

    def test_percentile_is_nearest_rank(self):
        self.assertEqual(summarize.pct([1, 2, 3, 4, 5, 6, 7, 8, 9, 10], 50), 5)
        self.assertEqual(summarize.pct([1, 2, 3, 4, 5, 6, 7, 8, 9, 10], 95), 10)
        self.assertEqual(summarize.pct([], 99), 0.0)


if __name__ == "__main__":
    raise SystemExit(unittest.main(verbosity=2))
