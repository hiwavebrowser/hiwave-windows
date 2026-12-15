"""The gate's alarm: block until times.txt gains a line that needs a person, print what matters, exit.

Run it as a background job (no expiry) next to the gate; when it exits, its output is the report:

    python3 scripts/gate/gate.py alarm <run dir>            # from the saved offset, or the current end

It reads from the byte offset saved in <run dir>/alarm.off (created at the current end when absent),
and saves the new end before it exits, so re-arming continues after what was reported.
Alarm lines: RED, STOP, HELD, INVALID, NOTE-JUDGE (a mover for a by-hand judgement), G0 RED,
STARTING ANYWAY (a load gate gave up), GATE DONE.
"""
from __future__ import annotations

import re
import time
from pathlib import Path

# A line from a lane carries the lane's name after the time: "[12:00:00] (captures) RED campaign: ...".
ALARM = re.compile(r"^\[[0-9:]+\] (?:\([a-z0-9]+\) )?(RED |STOP|HELD|.*INVALID|NOTE-JUDGE|G0 RED|.*STARTING ANYWAY|GATE DONE)")


def scan(new: str) -> list[str]:
    """The lines worth printing for a chunk that holds an alarm line: the alarm lines and the indented
    detail lines around them (last 30)."""
    lines = new.splitlines()
    if not any(ALARM.match(l) for l in lines):
        return []
    keep = [l for l in lines if ALARM.match(l) or l.startswith("  ") or " rc=" in l and "rc=0" not in l]
    return [l[:300] for l in keep[-30:]]


def watch(run_dir: Path, poll_s: float = 15.0, once: bool = False) -> list[str]:
    run_dir = Path(run_dir)
    times, off_path = run_dir / "times.txt", run_dir / "alarm.off"
    times.touch()
    if not off_path.exists():
        off_path.write_text(str(times.stat().st_size), encoding="utf-8")
    while True:
        off, size = int(off_path.read_text(encoding="utf-8") or 0), times.stat().st_size
        if size > off:
            with open(times, "rb") as f:
                f.seek(off)
                new = f.read(size - off).decode(errors="replace")
            off_path.write_text(str(size), encoding="utf-8")
            hit = scan(new)
            if hit:
                return hit
        if once:
            return []
        time.sleep(poll_s)
