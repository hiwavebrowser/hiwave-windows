#!/usr/bin/env python3
"""ANIM-BLIND-GATES (scripts/gate/anim.py): the gate's animation leg, without a browser.

Every other capture stage (campaign, board, A/B, WPT) runs parity-capture without --animations, so no CSS
animation or transition ever runs in the gate and a change to animation cost can't show (#1674: 0 A/B movers,
a 5x win visible only on a fixture with the flag). The anim stage captures fixtures/anim_gate/ with
--animations --live-ms 10000 --frame-stages in both arms and reports turns, animation relayouts, build/layout/
render ms and the final frame.

1. The capture command turns animations on, runs the live loop, prints frame stages and keeps the page offline.
2. A run's log is read into counts: live_stats, the summed frame stages, `relayout cause=animation` lines.
3. The judge: a candidate capture that fails where develop's ran is RED; more animation relayouts beyond the
   margin, or a different final frame while each arm is stable, is a NOTE-JUDGE; anything else is reported.
4. The fixtures exist, animate, load nothing and have a period that doesn't divide the live window, so the
   final frame is mid-animation.
5. The stage is a full-tier stage in the captures lane.

Pure Python standard library only (script-guards CI lane).
Run: python3 scripts/tests/test_gate_anim.py
"""
import re
import sys
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
GATE = REPO / "scripts" / "gate"
sys.path.insert(0, str(GATE))
import anim  # noqa: E402

STDOUT = ('{"status":"ok","html_file":"x.html","width":1280,"height":800,'
          '"live_stats":{"wall_ms":10001,"busy_ms":45,"turns":189,"timer_callbacks":0,"requests":0,'
          '"relayouts":187,"idle_at_end":false,"pacing":"content-thread"},"elapsed_ms":10400,"error":null}\n')
STDERR = """\
libEGL warning: egl: failed to create dri2 screen
Frame stages turn=1 t_ms=0.005 busy_ms=0.913 wait_ms=0.000 script_ms=0.077 host_ms=0.017 host_calls=35 canvas_raster_ms=0.000 canvas_draws=0 build_ms=0.000 layout_ms=0.000 display_list_ms=0.000 snapshot_ms=0.000 svg_ms=0.000 render_ms=0.000 acquire_ms=0.000 execute_ms=0.000 present_ms=0.000 renders=0 other_ms=0.836
\x1b[2m2026-12-05T20:58:49.997187Z\x1b[0m \x1b[32m INFO\x1b[0m relayout{id=EngineViewId(1)}: rustkit_engine: relayout cause=animation causes={animation:1} mutations={} tree_reused=false took_ms=0.4
Frame stages turn=2 t_ms=16.166 busy_ms=0.855 wait_ms=15.237 script_ms=0.146 host_ms=0.001 host_calls=4 canvas_raster_ms=0.000 canvas_draws=0 build_ms=0.166 layout_ms=0.027 display_list_ms=0.015 snapshot_ms=0.005 svg_ms=0.003 render_ms=0.163 acquire_ms=0.000 execute_ms=0.127 present_ms=0.000 renders=1 other_ms=0.331
2026-12-05T20:58:50.0Z  INFO relayout{id=EngineViewId(1)}: rustkit_engine: relayout cause=animation causes={animation:1} took_ms=0.3
2026-12-05T20:58:50.1Z  INFO relayout{id=EngineViewId(1)}: rustkit_engine: relayout cause=script causes={script:1} took_ms=0.3
"""


def run(anim_relayouts, ok=True):
    return {"ok": ok, "turns": 189, "renders": 180, "relayouts": anim_relayouts, "anim_relayouts": anim_relayouts,
            "build_ms": 1.0, "layout_ms": 1.0, "render_ms": 1.0, "busy_ms": 10.0} if ok else None


class Command(unittest.TestCase):
    def test_the_capture_runs_animations_in_the_live_loop_with_frame_stages(self):
        cmd = [str(c) for c in anim.capture_cmd(Path("/b/parity-capture"), Path("/f/x.html"), Path("/o/x.ppm"))]
        self.assertEqual(cmd[0], "/b/parity-capture")
        for flag in ("--animations", "--frame-stages"):
            self.assertIn(flag, cmd)
        self.assertEqual(cmd[cmd.index("--live-ms") + 1], str(anim.LIVE_MS))
        self.assertEqual(anim.LIVE_MS, 10000)
        self.assertEqual(cmd[cmd.index("--html-file") + 1], "/f/x.html")
        self.assertEqual(cmd[cmd.index("--dump-frame") + 1], "/o/x.ppm")
        self.assertNotIn("--url", cmd)
        self.assertNotIn("--deterministic-clock", cmd)   # it leaves CSS animations at their start (measured)

    def test_the_engine_log_is_on_at_info_so_the_relayout_lines_print(self):
        self.assertIn("rustkit_engine=info", anim.capture_env({})["RUST_LOG"])


class Parse(unittest.TestCase):
    def test_a_run_is_read_into_counts(self):
        r = anim.parse_run(STDOUT, STDERR)
        self.assertTrue(r["ok"])
        self.assertEqual((r["turns"], r["relayouts"], r["anim_relayouts"], r["renders"]), (189, 187, 2, 1))
        self.assertAlmostEqual(r["build_ms"], 0.166, places=3)
        self.assertAlmostEqual(r["layout_ms"], 0.027, places=3)
        self.assertAlmostEqual(r["render_ms"], 0.163, places=3)
        self.assertAlmostEqual(r["busy_ms"], 1.768, places=3)

    def test_a_failed_or_missing_result_is_none(self):
        self.assertIsNone(anim.parse_run("", STDERR))
        self.assertIsNone(anim.parse_run('{"status":"timeout","error":"capture exceeded"}\n', STDERR))
        self.assertIsNone(anim.parse_run('{"status":"ok"}\n', STDERR))   # no live_stats: the live loop didn't run


class Judge(unittest.TestCase):
    def test_same_counts_and_frames_pass_with_a_line(self):
        v, line = anim.judge("f", [run(10), run(10)], [run(10), run(11)], ["a", "a"], ["a", "a"])
        self.assertEqual(v, "ok")
        self.assertIn("f", line)
        self.assertIn("anim relayouts A 10 B 10", line)

    def test_a_candidate_failure_where_develop_ran_is_red(self):
        v, _ = anim.judge("f", [run(10), run(10)], [run(10), None], ["a", "a"], ["a", None])
        self.assertEqual(v, "red")

    def test_both_arms_failing_is_a_note_not_a_red(self):
        v, _ = anim.judge("f", [None, None], [None, None], [None, None], [None, None])
        self.assertEqual(v, "note")

    def test_more_animation_relayouts_beyond_the_margin_is_a_judge_note(self):
        # the #1674 shape the other way round: 0 relayouts on develop, 187 on the candidate
        v, line = anim.judge("f", [run(0), run(0)], [run(187), run(187)], ["a", "a"], ["a", "a"])
        self.assertEqual(v, "judge")
        self.assertIn("more animation relayouts", line)

    def test_fewer_animation_relayouts_is_reported_not_judged(self):
        v, line = anim.judge("f", [run(187), run(187)], [run(0), run(0)], ["a", "a"], ["a", "a"])
        self.assertEqual(v, "ok")
        self.assertIn("fewer animation relayouts", line)

    def test_a_small_rise_inside_the_margin_passes(self):
        self.assertEqual(anim.judge("f", [run(100), run(100)], [run(120), run(120)], ["a"] * 2, ["a"] * 2)[0], "ok")

    def test_a_different_final_frame_with_each_arm_stable_is_a_judge_note(self):
        v, line = anim.judge("f", [run(5), run(5)], [run(5), run(5)], ["a", "a"], ["b", "b"])
        self.assertEqual(v, "judge")
        self.assertIn("final frame", line)

    def test_an_unstable_arm_frame_is_reported_not_judged(self):
        v, line = anim.judge("f", [run(5), run(5)], [run(5), run(5)], ["a", "c"], ["b", "b"])
        self.assertEqual(v, "ok")
        self.assertIn("unstable", line)


class Capture(unittest.TestCase):
    def test_a_missing_binary_is_a_failed_capture_not_a_traceback(self):
        # #1702 R1 nit 1: a bank without parity-capture raised FileNotFoundError and ended the stage.
        import tempfile
        with tempfile.TemporaryDirectory() as d:
            self.assertEqual(anim.capture(Path(d) / "no-such-parity-capture", anim.FIXTURES[0], Path(d) / "f.ppm"),
                             (None, None))


class Fixtures(unittest.TestCase):
    def test_every_fixture_exists_animates_and_loads_nothing(self):
        self.assertEqual(len(anim.FIXTURES), 3)
        for name in anim.FIXTURES:
            p = REPO / "fixtures" / "anim_gate" / (name + ".html")
            self.assertTrue(p.exists(), p)
            text = p.read_text(encoding="utf-8")
            self.assertRegex(text, r"\banimation\s*:")
            self.assertNotRegex(text, r"(?i)<script|https?://|url\(")

    def test_no_period_divides_the_live_window(self):
        # A period that divides 10 s ends the window on the animation's first frame, which is also what a
        # capture without --animations draws (measured with a 2 s period).
        for name in anim.FIXTURES:
            text = (REPO / "fixtures" / "anim_gate" / (name + ".html")).read_text(encoding="utf-8")
            periods = [float(v) * (1000 if u == "s" else 1) for v, u in re.findall(r"animation\s*:[^;]*?\b([0-9.]+)(m?s)\b", text)]
            self.assertTrue(periods, name)
            for ms in periods:
                self.assertNotEqual(anim.LIVE_MS % ms, 0, "%s: %s ms" % (name, ms))


class Stage(unittest.TestCase):
    def test_anim_is_a_full_stage_in_the_captures_lane(self):
        import config
        import lanes
        import stages

        def batch(tier):
            return config.parse('number = 9\nbase = "%s"\nbase_tree = "%s"\nworktree = "/nonexistent/wt"\n'
                                '[floors]\nengine = 10\n[[member]]\npr = 1\nhead = "%s"\ntier = "%s"\nmovers = "none"\n'
                                % ("a" * 40, "b" * 40, "a" * 40, tier))
        self.assertEqual(lanes.lane_of("anim"), "captures")
        self.assertIn("anim", lanes.CAPTURES)
        self.assertIn(("anim", "full"), [(n, t) for n, t, _ in stages.stages(batch("full"))])
        self.assertNotIn("anim", [n for n, _, _ in stages.stages(batch("light"))])


if __name__ == "__main__":
    unittest.main()
