"""BOARD-CUTSHORT: a capture whose settle was cut short is not comparable.

parity-capture's stepped settle stops at a real-time budget (`settle_stats.cut_short`) and then
falls back to the frame it took before the settle (`fell_back`). How far a cut settle got depends
on the machine's load and on how slow each turn is, so two such captures differ for timing alone
(DO-POLY-DROP, 12-11: develop's digitalocean capture was cut after 8 turns and fell back to a frame
from before the cookie banner; the candidate's settled fully and drew it, and a whole-band pixel
diff was read as a renderer bug). Every comparison of two captures (board diff, gate A/B, RS-PAIR,
gate replay) asks `cut_reason` of both sides and reports a cut one as NOT COMPARABLE, with the
reason, never as a pixel diff or a mover.

The sides are not equal (R2 on #1871): a cut on the base side only, or on both, is load noise and
NOT COMPARABLE; a cut on the candidate side only, while the base settled, may be the change making
turns slower, so it is never quiet: RS-PAIR counts it lost (`<site>:cut`), and the A/B and the
replay board diff name it "candidate-only cut (possible slowdown)", even when a pinned retry then
settles (`pair_verdict`).

A tool that compares our binary with our binary retries a cut capture once on parity-capture's
pinned page clock (`PINNED`): its settle budget is the capture's whole timeout, so a slow turn
no longer cuts it. A board scored against Chrome does not retry: the pinned clock would no longer
match Chrome's real wait.

Pure Python standard library.
"""
from __future__ import annotations

import json
from pathlib import Path

PINNED = "--deterministic-clock"


MEMORY_CUT = "cut: memory"


def is_memory_cut(why) -> bool:
    """True when a cut reason is parity-capture's memory cap (`--max-rss-mb`, REPLAY-INTERRUPT-DEFAULT):
    the tool's limit, not the page's timing or the candidate's speed, so never a possible slowdown."""
    return bool(why) and MEMORY_CUT in str(why)


def cut_reason(capture) -> str | None:
    """Why `capture` (parity-capture's JSON, or a record holding it under `capture` or `rustkit`)
    is not comparable, or None. Older captures without `settle_stats` are comparable. A capture
    ended by the memory cap (`"cut": "memory"`) reads `cut: memory ...` (`is_memory_cut`)."""
    if not isinstance(capture, dict):
        return None
    stats = capture.get("settle_stats")
    if capture.get("cut") == "memory" or (isinstance(stats, dict) and stats.get("cut") == "memory"):
        err = capture.get("error")
        if not (isinstance(err, str) and err.startswith(MEMORY_CUT)):
            inner = [capture[k] for k in ("rustkit", "capture") if isinstance(capture.get(k), dict)]
            return cut_reason(inner[0]) if inner and is_memory_cut(cut_reason(inner[0])) else MEMORY_CUT
        return err
    for key in ("capture", "rustkit"):
        if isinstance(capture.get(key), dict) and "settle_stats" not in capture:
            return cut_reason(capture[key])
    stats = capture.get("settle_stats")
    if not isinstance(stats, dict) or not (stats.get("cut_short") or stats.get("fell_back")):
        return None
    why = "settle cut short at %s virtual ms (slowest turn %s ms)" % (
        stats.get("virtual_ms", "?"), stats.get("max_turn_ms", "?"))
    if stats.get("fell_back"):
        why += ", fell back to the pre-settle frame"
    return why


def dir_record(capture_dir) -> dict | None:
    """A capture directory's replay.json (realsite_har.py replay) when its root is an object, else None."""
    p = Path(capture_dir) / "replay.json"
    try:
        res = json.loads(p.read_text(encoding="utf-8", errors="replace"))
    except (OSError, ValueError):
        return None
    return res if isinstance(res, dict) else None


def dir_cut_reason(capture_dir) -> str | None:
    """`cut_reason` of a capture directory's replay.json; None without one. A first pass that was cut
    and whose pinned retry then failed (crash, timeout) is still cut: the retry left no frame to
    compare (R1 HOLD 2 on #1871)."""
    res = dir_record(capture_dir)
    if res is None:
        return None
    why = res.get("not_comparable") or cut_reason(res)
    if why:
        return why
    retry = res.get("settle_retry")
    if isinstance(retry, dict) and res.get("status") != "ok":
        return "%s; the pinned retry ended %s" % (retry.get("first") or "first pass cut", res.get("status") or "without a status")
    return None


def dir_first_cut(capture_dir) -> str | None:
    """Why the directory's FIRST capture (on the real clock) was cut, even when its pinned retry then
    settled (`settle_retry.first`), else `dir_cut_reason`. A cut on the candidate's real clock alone is
    the possible slowdown the replay board diff must name (R1 HOLD 1 on #1871)."""
    res = dir_record(capture_dir)
    retry = res.get("settle_retry") if res else None
    if isinstance(retry, dict) and retry.get("first"):
        return str(retry["first"])
    return dir_cut_reason(capture_dir)


def last_json(stdout: str):
    """parity-capture's JSON: the last stdout line that starts with '{', or None."""
    for line in reversed((stdout or "").splitlines()):
        if line.strip().startswith("{"):
            try:
                return json.loads(line)
            except ValueError:
                return None
    return None


CAND_ONLY = "candidate-only cut (possible slowdown)"


def pair_verdict(base_cut, cand_cut):
    """('ok' | 'not_comparable' | 'cand_cut', reason) from each side's cut reason (or None): a cut on
    the base side (alone or with the candidate's) is load noise, NOT COMPARABLE; a cut on the
    candidate side alone, the base settled, is a possible slowdown and is never quiet. A memory cut
    (`is_memory_cut`) on either side is NOT COMPARABLE: the cap, not a slowdown."""
    if base_cut or is_memory_cut(cand_cut):
        return "not_comparable", "; ".join("%s %s" % (n, r) for n, r in (("base", base_cut), ("cand", cand_cut)) if r)
    if cand_cut:
        return "cand_cut", "%s: cand %s" % (CAND_ONLY, cand_cut)
    return "ok", ""


def pair_reason(a, b, names=("base", "cand")) -> str | None:
    """'NOT COMPARABLE' reason for a pair of captures (either side cut), naming the side(s)."""
    parts = ["%s %s" % (n, r) for n, r in zip(names, (cut_reason(a), cut_reason(b))) if r]
    return "; ".join(parts) or None
