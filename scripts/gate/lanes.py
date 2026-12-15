"""Parallel lanes (`gate.py run --lanes`): the stages that do not depend on each other, side by side.

    crates     every crate suite, the script and tool tests, the release builds      (the one lane that runs cargo)
    captures   the parity campaign, the chrome board, the 19-site A/B, the animation leg, WPT Tier-1
               (capture binaries only)
    test262    the test262 head and base runs and their comparison                   (the runners only)

Everything else keeps its place in the row: merge and the members' tests before the lanes, the engine stage (the
Linux verdict), the counts and the real window after them. Stages inside a lane run in their usual order.

What makes the three independent:
  - one cargo target dir, one lane that builds in it. The two builds the other lanes need are done before the
    lanes start, in a row (`builds-pc`: the candidate's capture binary into bins/parity-capture; `test262-build`:
    the head runner into bins/test262-runner). The machine's cargo serialiser would queue two lanes' cargo
    commands behind each other anyway; this way nothing waits and nothing changes under a running lane;
  - the captures lane reads bins/parity-capture and the bank, and puts its campaign arms at
    target/release/parity-capture, which the crates lane's builds (the app, twice) do not touch;
  - a lane's commands skip the per-command load gate (the load is the other lanes'); the load is gated once,
    before the lanes start.

A red in any lane stops the gate: the other lanes' running commands are stopped (their own process groups only),
the stage that was cut short stays not-done, and the RED line names the lane and the stage. Rerun the same command
to resume: stages already green in the run dir are skipped.

Timing: every stage still gets its line in timing.jsonl (with "lane"); lanes.json holds one record per lanes
block (its wall time and each lane's), and `gate.py timing` prints the block and the gate's elapsed time. What
lanes save against a run in a row is measured by gating one candidate both ways: a stage beside two others is slower.

While the lanes run, <run dir>/lanes.running exists. Nothing that measures (Speedometer, any stress arm) may run
on the machine while it does: the job that wraps the gate checks for it.

Default is off: without --lanes the gate runs every stage in a row, as before.
"""
from __future__ import annotations

import json
import signal
import threading
import time

import stages

CAPTURES = ("campaign", "board", "ab", "anim", "wpt")
LANES = ("crates", "captures", "test262")


def lane_of(stage: str) -> str | None:
    if stage in CAPTURES:
        return "captures"
    if stage == "test262":
        return "test262"
    if stage in ("scripts", "builds") or stage in {n for n, _, _ in stages.SUITES}:
        return "crates"
    return None


def split(todo):
    """(before, {lane: [stage, ...]}, after) for a stage list in gate order. `before` is what precedes the first
    lane stage; every other stage without a lane goes after the lanes, in its order (the counts read what the
    crates lane wrote, the engine stage and the real window want the machine to themselves)."""
    before, after, lanes = [], [], {l: [] for l in LANES}
    seen = False
    for s in todo:
        lane = lane_of(s[0])
        if lane:
            lanes[lane].append(s)
            seen = True
        else:
            (after if seen else before).append(s)
    return before, {l: v for l, v in lanes.items() if v}, after


def plan_text(lanes: dict) -> str:
    return " | ".join("%s: %s" % (l, " ".join(n for n, _, _ in v)) for l, v in lanes.items())


def run(ctx, lanes: dict, st: dict, step) -> bool:
    """Run the lanes side by side. `step(ctx, name, fn) -> bool` runs one stage the way the sequential gate does
    (skip when done, the disk floor, timing, DONE and state); False from it stops its lane and reds the gate."""
    todo = {l: [s for s in v if s[0] not in st["done"]] for l, v in lanes.items()}
    todo = {l: v for l, v in todo.items() if v}
    if not todo:
        return True
    ctx.wait_lock("lanes")
    ctx.wait_load("lanes")
    # the two builds another lane depends on, in a row, before anything runs side by side
    pre, names = [], {n for v in todo.values() for n, _, _ in v}
    if "builds" in names:
        pre.append(("builds-pc", "pc", stages.prebuild_pc))
    if "test262" in names:
        pre.append(("test262-build", "t262-build", stages.prebuild_t262))
    for name, key, fn in pre:
        if not ctx.timed(name, fn):
            ctx.log("RED %s (before the lanes); GATE STOP" % name)
            return False
        ctx.prebuilt = ctx.prebuilt | {key}
        ctx.log("DONE %s" % name)

    cancel, guard = threading.Event(), threading.Lock()
    red, walls = [], {}
    marker = ctx.dir / "lanes.running"
    marker.write_text("%s since %s\n" % (plan_text(todo), time.strftime("%Y-%m-%d %H:%M:%S")), encoding="utf-8")
    ctx.log("LANES START %s" % plan_text(todo))

    def work(lane, items):
        lctx, t0 = ctx.for_lane(lane, cancel), time.time()
        try:
            for name, _, fn in items:
                if cancel.is_set():
                    lctx.log("lane stopped before %s (another lane went red)" % name)
                    break
                if not step(lctx, name, fn):
                    with guard:
                        # A stage cut short for another lane's red (lctx.cut) is not a red. Any other False is: a
                        # red in the same instant as another lane's is kept too. The first red names the gate's red.
                        if not lctx.cut:
                            red.append((lane, name))
                        cancel.set()
                    break
        except BaseException as e:  # a crash in the tool inside a lane is that lane's red
            with guard:
                red.append((lane, "%s: %s" % (type(e).__name__, e)))
                cancel.set()
        finally:
            walls[lane] = round(time.time() - t0, 1)

    old = {}

    def on_signal(signum, frame):  # the gate itself is told to stop: stop the lanes' commands, then go
        red.append(("gate", "signal %d" % signum))
        cancel.set()
    for sig in (signal.SIGTERM, signal.SIGINT):
        try:
            old[sig] = signal.signal(sig, on_signal)
        except ValueError:  # not the main thread (tests)
            pass
    t0 = time.time()
    threads = [threading.Thread(target=work, args=(l, v), name="lane-" + l) for l, v in todo.items()]
    try:
        for t in threads:
            t.start()
        while any(t.is_alive() for t in threads):
            time.sleep(0.2)
    finally:
        for sig, h in old.items():
            signal.signal(sig, h)
        marker.unlink(missing_ok=True)
    t1 = time.time()
    blocks = json.loads((ctx.dir / "lanes.json").read_text(encoding="utf-8")) if (ctx.dir / "lanes.json").exists() else []
    blocks.append({"start": round(t0), "end": round(t1), "wall_s": round(t1 - t0, 1), "lanes": walls,
                   "red": list(red[0]) if red else None, "also_red": [list(r) for r in red[1:]]})
    (ctx.dir / "lanes.json").write_text(json.dumps(blocks, indent=1), encoding="utf-8")
    if red:
        also = "; also red: %s" % ", ".join("%s at %s" % r for r in red[1:]) if red[1:] else ""
        ctx.log("RED lanes: lane %s went red at %s; the other lanes were stopped%s; GATE STOP (rerun the same command to resume)"
                % (red[0] + (also,)))
        return False
    ctx.log("LANES DONE in %ds (%s)" % (t1 - t0, ", ".join("%s %ds" % (l, w) for l, w in walls.items())))
    return True
