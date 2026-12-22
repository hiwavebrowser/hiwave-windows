#!/usr/bin/env python3
"""Transferred vs decoded bytes per site, from real-site board runs (ACCEPT-ENCODING 4a). Report-only.

    har_bytes.py RUN                 one run: per site, transferred and decoded bytes of RustKit's recording
    har_bytes.py BEFORE AFTER        two runs (e.g. develop's binary, then the branch's): both, and the change

RUN is a `scripts/realsite_board.py --out` directory; each site's `<site>/rustkit.har.gz` is read. Transferred
is the sum of `response.bodySize` (the bytes that came over the wire, before Content-Encoding was undone),
decoded the sum of `response.content.size`. An entry with no transferred size (-1: a build before 4a, a cache
or data: answer) is counted in `unknown`, and its bytes are left out of both sums so the ratio stays honest.
Shapes only: site ids and byte counts, never URLs or bodies.
"""
from __future__ import annotations

import gzip
import json
import sys
from pathlib import Path


def site_bytes(har_path: Path) -> dict:
    """{transferred, decoded, entries, unknown} for one recording."""
    with gzip.open(har_path, "rt", encoding="utf-8", errors="replace") as f:
        har = json.load(f)
    out = {"transferred": 0, "decoded": 0, "entries": 0, "unknown": 0}
    for e in (har.get("log") or {}).get("entries") or []:
        resp = e.get("response") or {}
        sent, size = resp.get("bodySize", -1), (resp.get("content") or {}).get("size", 0) or 0
        out["entries"] += 1
        if not isinstance(sent, int) or sent < 0:
            out["unknown"] += 1
            continue
        out["transferred"] += sent
        out["decoded"] += size
    return out


def run_bytes(run: Path) -> dict:
    return {p.parent.name: site_bytes(p) for p in sorted(Path(run).glob("*/rustkit.har.gz"))}


def _kb(n):
    return "%.0f" % (n / 1024)


def table(before: dict, after: dict | None = None) -> str:
    if after is None:
        lines = ["%-14s %10s %10s %6s %8s" % ("site", "xfer KiB", "dec KiB", "ratio", "unknown")]
        for sid, b in sorted(before.items()):
            ratio = "%.2f" % (b["transferred"] / b["decoded"]) if b["decoded"] else "-"
            lines.append("%-14s %10s %10s %6s %8d" % (sid, _kb(b["transferred"]), _kb(b["decoded"]), ratio, b["unknown"]))
        return "\n".join(lines)
    lines = ["%-14s %12s %12s %8s %12s %12s" % ("site", "xfer before", "xfer after", "change", "dec before", "dec after")]
    tb = ta = 0
    for sid in sorted(set(before) | set(after)):
        b, a = before.get(sid), after.get(sid)
        if not b or not a:
            lines.append("%-14s %s" % (sid, "only in %s" % ("after" if a else "before")))
            continue
        change = "%+.0f%%" % (100.0 * (a["transferred"] - b["transferred"]) / b["transferred"]) if b["transferred"] else "-"
        lines.append("%-14s %12s %12s %8s %12s %12s" % (sid, _kb(b["transferred"]), _kb(a["transferred"]), change,
                                                       _kb(b["decoded"]), _kb(a["decoded"])))
        tb, ta = tb + b["transferred"], ta + a["transferred"]
    if tb:
        lines.append("%-14s %12s %12s %+7.0f%%  (KiB, sites in both runs)" % ("total", _kb(tb), _kb(ta), 100.0 * (ta - tb) / tb))
    return "\n".join(lines)


def main(argv=None) -> int:
    argv = sys.argv[1:] if argv is None else argv
    if len(argv) not in (1, 2):
        print(__doc__.split("\n\n")[1])
        return 2
    runs = [run_bytes(Path(a)) for a in argv]
    if not all(runs):
        print("har_bytes: no <site>/rustkit.har.gz under %s" % [a for a, r in zip(argv, runs) if not r], file=sys.stderr)
        return 2
    print(table(*runs))
    return 0


if __name__ == "__main__":
    sys.exit(main())
