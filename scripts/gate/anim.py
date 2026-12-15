"""ANIM-BLIND-GATES: the gate's animation leg.

Every other capture stage (campaign, board, A/B, WPT) runs parity-capture without --animations, so no CSS
animation or transition runs anywhere in the gate, and a change to what an animation costs can't show: #1674
moved nothing in the 19-site A/B, and its 5x win showed only on a fixture captured with the flag.

This leg captures each fixture in fixtures/anim_gate/ with --animations --live-ms 10000 --frame-stages, develop's
binary (A) and the candidate's (B) as A, B, A, B, and reports per fixture: live turns, animation relayouts
(`relayout cause=animation` lines), summed build/layout/render ms from the frame stages, and the final frame.
An animation relayout is one whose line names `animation` as its cause (`cause=`, the first of `causes=`); a
relayout whose first cause is another (a script write the same turn) is not counted. The fixtures have no
scripts, so on them every animation relayout is counted.

The final frame is the frame at a fixed clock: the live loop's last frame is the same run to run and across
binaries (a Linux lane machine, 2026-12-06), where a --deterministic-clock capture leaves every CSS animation at
its start. Each fixture's period doesn't divide the 10 s window, so that frame is mid-animation.

Judging (`judge`):
  RED         the candidate's capture fails where develop's ran;
  NOTE-JUDGE  more animation relayouts than develop beyond RELAYOUT_MARGIN, or a different final frame while
              each arm's two frames agree;
  reported    everything else, wins included. Milliseconds are reported, never judged: in the captures lane
              they share the machine with the other lanes.

Standalone: python3 scripts/gate/anim.py --a <develop parity-capture> --b <candidate parity-capture> --out DIR
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import statistics
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
FIXTURE_DIR = REPO / "fixtures" / "anim_gate"
FIXTURES = ("bgsize_sweep", "transform_opacity", "layout_move")
LIVE_MS = 10000
TIMEOUT_MS = 60000
# A candidate is judged for more animation relayouts above develop's median x 1.25 + 5 (the + 5 keeps a fixture
# at 0 on develop from judging on noise).
RELAYOUT_MARGIN = (1.25, 5)

FRAME_LINE = re.compile(r"Frame stages ((?:[a-z_]+=[-0-9.]+ ?)+)")
ANIM_RELAYOUT = re.compile(r"relayout cause=animation\b")
ANSI = re.compile(r"\x1b\[[0-9;]*m")


def capture_cmd(binary, html, frame):
    return [binary, "--html-file", html, "--width", "1280", "--height", "800", "--animations",
            "--live-ms", str(LIVE_MS), "--frame-stages", "--timeout-ms", str(TIMEOUT_MS), "--dump-frame", frame]


def capture_env(base):
    env = dict(base)
    env["RUST_LOG"] = "warn,rustkit_engine=info"
    return env


def parse_run(stdout: str, stderr: str):
    """The run's counts, or None when it has no ok result with live_stats."""
    result = None
    for line in stdout.splitlines():
        line = line.strip()
        if line.startswith("{") and '"status"' in line:
            try:
                result = json.loads(line)
            except ValueError:
                pass
    if not result or result.get("status") != "ok" or not isinstance(result.get("live_stats"), dict):
        return None
    live = result["live_stats"]
    sums = {"build_ms": 0.0, "layout_ms": 0.0, "render_ms": 0.0, "busy_ms": 0.0, "renders": 0}
    anim_relayouts = 0
    for line in ANSI.sub("", stderr).splitlines():
        m = FRAME_LINE.search(line)
        if m:
            fields = dict(kv.split("=", 1) for kv in m.group(1).split())
            for k in ("build_ms", "layout_ms", "render_ms", "busy_ms"):
                sums[k] += float(fields.get(k, 0))
            sums["renders"] += int(float(fields.get("renders", 0)))
        elif ANIM_RELAYOUT.search(line):
            anim_relayouts += 1
    return {"ok": True, "turns": live.get("turns", 0), "relayouts": live.get("relayouts", 0),
            "anim_relayouts": anim_relayouts, **sums}


def _median(runs, key):
    vals = [r[key] for r in runs if r]
    return statistics.median(vals) if vals else None


def judge(name, runs_a, runs_b, frames_a, frames_b):
    """(verdict, line): verdict is "ok", "note" (nothing to compare), "judge" (NOTE-JUDGE) or "red"."""
    ok_a, ok_b = [r for r in runs_a if r], [r for r in runs_b if r]
    fails = "failed A %d B %d" % (len(runs_a) - len(ok_a), len(runs_b) - len(ok_b))
    if ok_a and len(ok_b) < len(runs_b):
        return "red", "%-18s candidate capture failed where develop's ran (%s)" % (name, fails)
    if not ok_a or not ok_b:
        return "note", "%-18s nothing to compare (%s)" % (name, fails)
    fmt = lambda v: "%.0f" % v
    ra, rb = _median(ok_a, "anim_relayouts"), _median(ok_b, "anim_relayouts")
    parts = ["anim relayouts A %s B %s" % (fmt(ra), fmt(rb))]
    for key in ("turns", "renders", "build_ms", "layout_ms", "render_ms", "busy_ms"):
        parts.append("%s A %s B %s" % (key.replace("_ms", ""), fmt(_median(ok_a, key)), fmt(_median(ok_b, key))))
    verdict = "ok"
    k, add = RELAYOUT_MARGIN
    if rb > ra * k + add:
        verdict = "judge"
        parts.append("more animation relayouts")
    elif ra > rb * k + add:
        parts.append("fewer animation relayouts")
    fa, fb = set(frames_a), set(frames_b)
    if None in fa or None in fb:
        parts.append("final frame missing")
    elif len(fa) > 1 or len(fb) > 1:
        parts.append("final frame unstable (A %d, B %d distinct)" % (len(fa), len(fb)))
    elif fa != fb:
        verdict = "judge"
        parts.append("final frame differs")
    else:
        parts.append("final frame same")
    return verdict, "%-18s %s; %s" % (name, "; ".join(parts), fails)


def sha1(path: Path):
    return hashlib.sha1(path.read_bytes()).hexdigest()[:12] if path.exists() else None


def capture(binary, name, frame: Path, timeout_s=120):
    """One capture: (counts or None, final frame sha1 or None)."""
    frame.unlink(missing_ok=True)
    try:
        p = subprocess.run([str(c) for c in capture_cmd(binary, FIXTURE_DIR / (name + ".html"), frame)],
                           capture_output=True, text=True, timeout=timeout_s, env=capture_env(os.environ), encoding="utf-8")
    except (subprocess.TimeoutExpired, OSError):
        # a hung capture, or a binary that isn't there (a bank without parity-capture): a failed capture
        return None, None
    return parse_run(p.stdout, p.stderr), sha1(frame)


def run_leg(A, B, out: Path, check=lambda: None, note=print):
    """Every fixture A, B, A, B; writes out/anim.txt and returns [(verdict, line)]."""
    out.mkdir(parents=True, exist_ok=True)
    rows = []
    for name in FIXTURES:
        runs = {"A": [], "B": []}
        frames = {"A": [], "B": []}
        for i, (arm, binary) in enumerate([("A", A), ("B", B), ("A", A), ("B", B)]):
            check()
            r, f = capture(binary, name, out / ("%s-%d.ppm" % (name, i)))
            runs[arm].append(r)
            frames[arm].append(f)
        verdict, line = judge(name, runs["A"], runs["B"], frames["A"], frames["B"])
        rows.append((verdict, line))
        note(line)
    (out / "anim.txt").write_text("".join(line + "\n" for _, line in rows), encoding="utf-8")
    return rows


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--a", required=True, type=Path, help="develop's parity-capture")
    ap.add_argument("--b", required=True, type=Path, help="the candidate's parity-capture")
    ap.add_argument("--out", required=True, type=Path)
    args = ap.parse_args(argv)
    rows = run_leg(args.a, args.b, args.out)
    return 1 if any(v == "red" for v, _ in rows) else 0


if __name__ == "__main__":
    sys.exit(main())
