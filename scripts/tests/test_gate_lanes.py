#!/usr/bin/env python3
"""GATE-TOOL parallel lanes (scripts/gate/lanes.py, `gate.py run --lanes`): which stage goes in which lane, that
the lanes really overlap, that a red in one stops the others and is named, that a rerun resumes, and that the
default (no --lanes) is untouched. No cargo, no browser: the stages here are small Python functions and `sleep`.

Pure Python standard library only (script-guards CI lane).
Run: python3 scripts/tests/test_gate_lanes.py
"""
import contextlib
import io
import json
import os
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

GATE = Path(__file__).resolve().parents[1] / "gate"
sys.path.insert(0, str(GATE))
import alarm  # noqa: E402
import config  # noqa: E402
import gate  # noqa: E402
import lanes  # noqa: E402
import runner  # noqa: E402
import stages  # noqa: E402
from store import Store  # noqa: E402

SHA_A, SHA_B = "a" * 40, "b" * 40


def cfg(extra="", member_tier="full"):
    return config.parse("""
number = 9
base = "%s"
base_tree = "%s"
worktree = "/nonexistent/wt"
disk_floor_gb = 0
%s
[[member]]
pr = 1
head = "%s"
tier = "%s"
""" % (SHA_A, SHA_B, extra, SHA_A, member_tier))


class Bed:
    """A run dir, a store without a wall-clock limiter (commands run bare) and a Ctx whose checkout is a temp dir."""

    def __init__(self, d, **kw):
        self.b = cfg(**kw)
        self.ctx = runner.Ctx(self.b, Store(Path(d) / "store"), Path(d) / "run")
        self.ctx.wt = Path(d) / "wt"
        (self.ctx.wt / "target/release/examples").mkdir(parents=True)
        self.st = self.ctx.state()
        self.step = gate.make_step(self.st, self.b, "9")

    def times(self):
        return self.ctx.times.read_text(encoding="utf-8") if self.ctx.times.exists() else ""

    def timing(self):
        p = self.ctx.timing
        return [json.loads(l) for l in p.read_text(encoding="utf-8").splitlines()] if p.exists() else []


class Split(unittest.TestCase):
    def test_a_full_batch_splits_into_three_lanes_with_the_row_kept_before_and_after(self):
        todo = stages.stages(cfg('linux_seat = "talos"'))
        before, side, after = lanes.split(todo)
        self.assertEqual([n for n, _, _ in before], ["merge", "members"])
        self.assertEqual([n for n, _, _ in after], ["engine", "counts", "realwindow"])
        self.assertEqual(list(side), ["crates", "captures", "test262"])
        self.assertEqual([n for n, _, _ in side["captures"]], ["campaign", "board", "ab", "anim", "wpt"])
        self.assertEqual([n for n, _, _ in side["test262"]], ["test262"])
        crates = [n for n, _, _ in side["crates"]]
        self.assertEqual(crates[-2:], ["scripts", "builds"])
        self.assertEqual(crates[:-2], [n for n, _, _ in stages.SUITES if n not in ("headless", "r1")])   # suite order kept
        # nothing lost, nothing twice
        self.assertEqual(sorted(n for n, _, _ in todo), sorted([n for n, _, _ in before + after] + [n for v in side.values() for n, _, _ in v]))

    def test_without_a_linux_seat_the_counts_move_behind_the_lanes(self):
        todo = stages.stages(cfg())
        names = [n for n, _, _ in todo]
        self.assertLess(names.index("counts"), names.index("campaign"))           # the row has the counts first
        before, side, after = lanes.split(todo)
        self.assertEqual([n for n, _, _ in after], ["counts", "realwindow"])      # with lanes they read finished logs
        self.assertIn("headless", [n for n, _, _ in side["crates"]])

    def test_a_light_batch_has_two_lanes_and_a_skipped_stage_stays_out(self):
        _, side, _ = lanes.split(stages.stages(cfg(member_tier="light")))
        self.assertEqual({l: [n for n, _, _ in v][-1] for l, v in side.items()}, {"crates": "builds", "captures": "campaign"})
        _, side, _ = lanes.split(stages.stages(cfg('stages_skip = ["test262", "app1"]')))
        self.assertNotIn("test262", side)
        self.assertNotIn("app1", [n for n, _, _ in side["crates"]])

    def test_every_stage_of_the_gate_has_a_decided_place(self):
        # A new stage must be put in a lane, or in the row, on purpose: this list is the row.
        row = {"merge", "members", "engine", "counts", "realwindow"}
        for b in (cfg(), cfg('linux_seat = "talos"')):
            for n, _, _ in stages.stages(b):
                self.assertTrue(lanes.lane_of(n) in lanes.LANES or n in row, n)

    def test_the_stages_command_shows_the_lanes_only_when_asked(self):
        with tempfile.TemporaryDirectory() as d:
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                gate.main(["--store", d, "stages", str(GATE / "example-batch144.toml"), "--lanes"])
            self.assertRegex(out.getvalue(), r"campaign\s+light\s+captures")
            self.assertRegex(out.getvalue(), r"test262\s+full\s+test262")
            plain = io.StringIO()
            with contextlib.redirect_stdout(plain):
                gate.main(["--store", d, "stages", str(GATE / "example-batch144.toml")])
            self.assertNotIn("captures", plain.getvalue())


class Run(unittest.TestCase):
    def test_the_lanes_overlap_keep_their_order_and_every_stage_is_timed_with_its_lane(self):
        with tempfile.TemporaryDirectory() as d:
            bed = Bed(d)
            order, live, peak = [], set(), [0]

            def stage(name):
                def fn(c):
                    live.add(c.lane)
                    peak[0] = max(peak[0], len(live))
                    order.append(name)
                    time.sleep(0.3)
                    live.discard(c.lane)
                    return True
                return (name, "light", fn)
            side = {"crates": [stage("js"), stage("net")], "captures": [stage("campaign"), stage("board")], "test262": [stage("css")]}
            t0 = time.time()
            self.assertTrue(lanes.run(bed.ctx, side, bed.st, bed.step))
            wall = time.time() - t0
            self.assertEqual(peak[0], 3)                                    # three lanes were running at once
            self.assertLess(wall, 1.2)                                      # 5 x 0.3 s of stages in about 0.6 s
            self.assertLess(order.index("js"), order.index("net"))          # a lane keeps its own order
            self.assertLess(order.index("campaign"), order.index("board"))
            self.assertEqual(sorted(bed.st["done"]), ["board", "campaign", "css", "js", "net"])
            self.assertEqual({r["stage"]: r["lane"] for r in bed.timing()},
                             {"js": "crates", "net": "crates", "campaign": "captures", "board": "captures", "css": "test262"})
            times = bed.times()
            self.assertIn("LANES START crates: js net | captures: campaign board | test262: css", times)
            self.assertRegex(times, r"\(captures\) DONE board")
            self.assertRegex(times, r"\] LANES DONE in \d+s")
            self.assertIn("DONE board", (bed.ctx.dir / "lanes/captures.txt").read_text(encoding="utf-8"))     # the lane's own log, untagged
            self.assertNotIn("js", (bed.ctx.dir / "lanes/captures.txt").read_text(encoding="utf-8"))
            self.assertFalse((bed.ctx.dir / "lanes.running").exists())                        # the marker is gone
            blk = json.loads((bed.ctx.dir / "lanes.json").read_text(encoding="utf-8"))[0]
            self.assertEqual(sorted(blk["lanes"]), ["captures", "crates", "test262"])
            self.assertIsNone(blk["red"])
            summary = runner.timing_summary(bed.ctx.dir)
            self.assertIn("lanes block: wall", summary)
            self.assertIn("ELAPSED", summary)

    def test_the_marker_exists_while_the_lanes_run(self):
        with tempfile.TemporaryDirectory() as d:
            bed = Bed(d)
            seen = []
            side = {"crates": [("js", "light", lambda c: seen.append((c.dir / "lanes.running").exists()) or True)]}
            self.assertTrue(lanes.run(bed.ctx, side, bed.st, bed.step))
            self.assertEqual(seen, [True])

    def test_a_red_in_one_lane_stops_the_others_and_the_gate_names_the_lane(self):
        with tempfile.TemporaryDirectory() as d:
            bed = Bed(d)
            started = threading.Event()

            pidfile = Path(d) / "sleeper.pid"

            def long_command(c):
                started.set()
                # job control puts the sleep in a process group of its own, as the wall-clock limiter does with
                # every command: stopping the command's own group would leave this sleep running
                return c.sh("sleeper", ["bash", "-c", "set -m; sleep 30 & echo $! > %s; wait" % pidfile]) == 0

            def red(c):
                started.wait(5)
                time.sleep(0.3)        # let the sleep be well under way
                return False
            never = []
            side = {"crates": [("js", "light", long_command), ("net", "light", lambda c: never.append("net") or True)],
                    "captures": [("campaign", "light", red), ("board", "full", lambda c: never.append("board") or True)]}
            t0 = time.time()
            self.assertFalse(lanes.run(bed.ctx, side, bed.st, bed.step))
            self.assertLess(time.time() - t0, 10)                           # the 30 s command was stopped, not waited for
            time.sleep(0.5)
            with self.assertRaises(ProcessLookupError):                     # the work itself is gone, not just its wrapper
                os.kill(int(pidfile.read_text(encoding="utf-8")), 0)
            self.assertEqual(never, [])                                     # nothing started after the red
            self.assertEqual(bed.st["done"], [])                            # the cut stage is not done
            times = bed.times()
            self.assertRegex(times, r"\] \(captures\) RED campaign; GATE STOP \(resume: gate.py run 9 --lanes\)")
            self.assertRegex(times, r"\] RED lanes: lane captures went red at campaign; the other lanes were stopped")
            self.assertRegex(times, r"\(crates\) lane stopped at js \(another lane went red\)")
            self.assertNotRegex(times, r"\(crates\) RED")                   # the cut lane is not a second red
            recs = {r["stage"]: r for r in bed.timing()}
            self.assertTrue(recs["js"].get("cancelled"))
            self.assertNotIn("cancelled", recs["campaign"])
            self.assertEqual(json.loads((bed.ctx.dir / "lanes.json").read_text(encoding="utf-8"))[0]["red"], ["captures", "campaign"])
            self.assertFalse((bed.ctx.dir / "lanes.running").exists())
            # the alarm sees a lane's red although the lane's name comes first on the line
            self.assertTrue(alarm.scan("[12:00:00] (captures) RED campaign: head not reproducible"))
            self.assertTrue(alarm.scan("[12:00:00] (captures) NOTE-JUDGE board mover x"))
            self.assertFalse(alarm.scan("[12:00:00] (captures) DONE campaign"))

    def test_a_crash_inside_a_lane_stage_is_that_lanes_red(self):
        with tempfile.TemporaryDirectory() as d:
            bed = Bed(d)
            side = {"crates": [("js", "light", lambda c: 1 / 0)], "test262": [("test262x", "full", lambda c: True)]}
            self.assertFalse(lanes.run(bed.ctx, side, bed.st, bed.step))
            self.assertIn("ZeroDivisionError", bed.times())
            self.assertRegex(bed.times(), r"RED lanes: lane crates went red at js")

    def test_a_rerun_skips_what_is_green_and_runs_the_rest(self):
        with tempfile.TemporaryDirectory() as d:
            bed = Bed(d)
            ran, fail = [], [True]
            mk = lambda n, ok=lambda: True: (n, "light", lambda c: ran.append(n) or ok())
            side = {"crates": [mk("js"), mk("net", lambda: not fail[0]), mk("css")], "captures": [mk("campaign")]}
            self.assertFalse(lanes.run(bed.ctx, side, bed.st, bed.step))
            self.assertIn("js", bed.st["done"])
            self.assertNotIn("net", bed.st["done"])
            first = list(ran)
            fail[0] = False
            del ran[:]
            self.assertTrue(lanes.run(bed.ctx, side, bed.st, bed.step))
            self.assertNotIn("js", ran)                                     # green before: not run again
            self.assertEqual([n for n in ran if n in ("net", "css")], ["net", "css"])
            self.assertEqual(first.count("campaign") + ran.count("campaign"), 1)   # in whichever run it got to start
            self.assertEqual(sorted(bed.st["done"]), ["campaign", "css", "js", "net"])
            self.assertEqual(len(json.loads((bed.ctx.dir / "lanes.json").read_text(encoding="utf-8"))), 2)   # one record per lanes block
            self.assertTrue(lanes.run(bed.ctx, side, bed.st, bed.step))     # all green: nothing to do, no third block
            self.assertEqual(len(json.loads((bed.ctx.dir / "lanes.json").read_text(encoding="utf-8"))), 2)

    def test_the_builds_other_lanes_need_run_first_in_a_row_and_the_lane_stage_skips_them(self):
        with tempfile.TemporaryDirectory() as d:
            bed = Bed(d)
            bed.ctx.dry = True                       # cargo is logged, not run
            for f in ("hiwave", "parity-capture", "examples/test262"):
                (bed.ctx.wt / "target/release" / f).write_text(f, encoding="utf-8")
            seen = {}

            def builds(c):
                seen["prebuilt"], seen["lanes_running"] = set(c.prebuilt), (c.dir / "lanes.running").exists()
                return stages.stage_builds(c)
            side = {"crates": [("builds", "light", builds)], "test262": [("test262", "full", lambda c: "t262-build" in c.prebuilt)]}
            self.assertTrue(lanes.run(bed.ctx, side, bed.st, bed.step))
            self.assertEqual(seen, {"prebuilt": {"pc", "t262-build"}, "lanes_running": True})
            times = bed.times()
            self.assertLess(times.index("DONE builds-pc"), times.index("LANES START"))        # before the lanes
            self.assertLess(times.index("DONE test262-build"), times.index("LANES START"))
            logs = sorted(p.name for p in (bed.ctx.dir / "logs").iterdir())
            self.assertEqual(logs, ["pc.log", "release.log", "releaseth.log", "t262-build.log"])   # pc built once, not again in the lane
            self.assertEqual(sorted(p.name for p in (bed.ctx.dir / "bins").iterdir()), ["hiwave", "hiwave-th", "parity-capture", "test262-runner"])
            pre = [r for r in bed.timing() if r["stage"] in ("builds-pc", "test262-build")]
            self.assertEqual([("lane" in r) for r in pre], [False, False])                   # timed as stages of the row

    def test_in_a_row_the_builds_stage_still_builds_all_three(self):
        with tempfile.TemporaryDirectory() as d:
            bed = Bed(d)
            bed.ctx.dry = True
            for f in ("hiwave", "parity-capture"):
                (bed.ctx.wt / "target/release" / f).write_text(f, encoding="utf-8")
            self.assertTrue(stages.stage_builds(bed.ctx))
            self.assertEqual(sorted(p.name for p in (bed.ctx.dir / "logs").iterdir()), ["pc.log", "release.log", "releaseth.log"])

    def test_a_lane_skips_the_per_command_load_gate_and_the_row_does_not(self):
        with tempfile.TemporaryDirectory() as d:
            bed = Bed(d)
            old = runner.load1
            runner.load1 = lambda: 99.0              # a machine far over the limit
            try:
                lane = bed.ctx.for_lane("crates", threading.Event())
                t0 = time.time()
                self.assertEqual(lane.wait_load("x"), 0.0)
                self.assertLess(time.time() - t0, 1)
                self.assertNotIn("load gate", bed.times())
                self.assertGreater(bed.ctx.wait_load("y", cap_s=0), -1)     # the row's gate runs (and gives up at its cap)
                self.assertIn("STARTING ANYWAY", bed.times())
            finally:
                runner.load1 = old

    def test_a_command_outside_lanes_is_not_cancellable_and_check_cancel_is_a_no_op(self):
        with tempfile.TemporaryDirectory() as d:
            bed = Bed(d)
            self.assertIsNone(bed.ctx.cancel)
            bed.ctx.check_cancel()
            self.assertEqual(bed.ctx.sh("t", ["true"], wait=False), 0)
            self.assertEqual(bed.ctx.sh("f", ["false"], wait=False), 1)     # a plain red, no exception
            ev = threading.Event()
            lane = bed.ctx.for_lane("crates", ev)
            self.assertEqual(lane.sh("f2", ["false"], wait=False), 1)       # in a lane, a red of its own is still just a red
            ev.set()
            with self.assertRaises(runner.Cancelled):
                lane.sh("t2", ["true"], wait=False)                         # after another lane's red nothing starts

    def test_a_command_that_ends_red_on_its_own_is_red_although_another_lane_just_went_red(self):
        with tempfile.TemporaryDirectory() as d:
            bed = Bed(d)
            ev = threading.Event()
            lane = bed.ctx.for_lane("crates", ev)
            threading.Timer(0.05, ev.set).start()                           # another lane's red, while this one runs
            # the command ends by itself (exit 3) before the lane runner looks at the cancel flag (every 0.5 s),
            # so nothing stopped it: its exit code is its own red, not a cut
            self.assertEqual(lane.sh("own", ["bash", "-c", "sleep 0.2; exit 3"], wait=False), 3)
            # a command the cancel does stop is a cut
            ev2 = threading.Event()
            lane2 = bed.ctx.for_lane("captures", ev2)
            threading.Timer(0.3, ev2.set).start()
            with self.assertRaises(runner.Cancelled):
                lane2.sh("stopped", ["sleep", "20"], wait=False)

    def test_two_lanes_red_in_the_same_instant_are_both_red_and_the_first_names_the_gate(self):
        with tempfile.TemporaryDirectory() as d:
            bed = Bed(d)
            both = threading.Barrier(2)

            def red(c):
                both.wait(5)                                                # both lanes go red together
                return False
            side = {"crates": [("js", "light", red)], "captures": [("campaign", "light", red)]}
            self.assertFalse(lanes.run(bed.ctx, side, bed.st, bed.step))
            times = bed.times()
            self.assertRegex(times, r"\(crates\) RED js; GATE STOP")
            self.assertRegex(times, r"\(captures\) RED campaign; GATE STOP")
            self.assertNotIn("lane stopped at", times)                     # neither red is logged as a cut
            block = json.loads((bed.ctx.dir / "lanes.json").read_text(encoding="utf-8"))[0]
            reds = [block["red"]] + block["also_red"]
            self.assertEqual(sorted(map(tuple, reds)), [("captures", "campaign"), ("crates", "js")])
            self.assertRegex(times, r"RED lanes: lane %s went red at %s; the other lanes were stopped; also red: %s at %s;"
                             % (reds[0][0], reds[0][1], reds[1][0], reds[1][1]))
            self.assertNotIn("cancelled", json.dumps(bed.timing()))

    def test_lanes_marking_stages_done_at_once_keep_every_stage_in_the_saved_state(self):
        with tempfile.TemporaryDirectory() as d:
            bed = Bed(d)
            names = ["s%02d" % i for i in range(40)]
            side = {lane: [(n, "light", lambda c: True) for n in names[i::4]]
                    for i, lane in enumerate(["crates", "captures", "test262", "extra"])}
            self.assertTrue(lanes.run(bed.ctx, side, bed.st, bed.step))
            self.assertEqual(sorted(bed.st["done"]), names)
            self.assertEqual(sorted(json.loads(bed.ctx.state_path.read_text(encoding="utf-8"))["done"]), names)


if __name__ == "__main__":
    unittest.main()
