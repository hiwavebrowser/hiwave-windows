#!/usr/bin/env python3
"""The full Speedometer table for a batch's stress arms: every workload's median ms, base and head, and the change.

    python3 scripts/gate/sptable.py <stress dir> <base label> <head label> [--arm LABEL]... [--raised-budget]

Reads tools/stress/run.py records with tools/stress/report.py's own loader and filter, so the table and report.py
agree on which runs count: schema 1, full (not partial) runs, the default live-turn watchdog unless
--raised-budget, a run is scored only when it started under report.py's load limit and its status is ok. Runs are
grouped by the record's `label` field, as report.py groups them (a label never picks up a longer one). An arm whose
records come from both sides of TOPLEVEL-CLOCK-REAL (report.py's `_pre_fix`: a headless record without
`timer_horizon_ms`) is refused; an arm all from before the fix is named "(pre-fix clock)" in the table.

Prints markdown: each arm's scored runs and median score (higher is better) with how many records it left out and
why, then one row per workload (median ms over the scored runs; change = arm / base - 1, negative is faster),
sorted faster first. A workload an arm has no value for reads "missing". Extra `--arm` labels (e.g. a
HIWAVE_GC_POLICY=upstream arm) get their own column. The owner's standing rule (2026-12-01): every batch result carries
this full table, not a watch list.
"""
from __future__ import annotations

import argparse
import statistics
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "stress"))
import report  # noqa: E402


def arm_runs(d: Path, label: str, raised: bool = False) -> tuple[list[dict], dict]:
    """(the scored runs of `label`, {reason: count} of its records left out), by report.py's rules."""
    recs = [r for r in report.load([str(d)], partial=False, raised=raised)
            if r.get("suite") == "speedometer" and r.get("label") == label]
    eras = {r["_pre_fix"] for r in recs}
    if len(eras) > 1:
        raise SystemExit("label %s in %s has runs from before and after TOPLEVEL-CLOCK-REAL (%d without "
                         "timer_horizon_ms): not one arm" % (label, d, sum(r["_pre_fix"] for r in recs)))
    left = {}
    scored = []
    for r in recs:
        if not r["_valid"]:
            left["load"] = left.get("load", 0) + 1
        elif r.get("status") != "ok" or not isinstance(r.get("score"), (int, float)):
            left[r.get("status") or "no score"] = left.get(r.get("status") or "no score", 0) + 1
        else:
            scored.append(r)
    return scored, left


BIMODAL_GAP = 0.15


def per_run(rs: list[dict]) -> dict:
    """{workload: [ms of each scored run]} (report.sub_medians' runs, before the median)."""
    out = {}
    for r in rs:
        for k, v in (r.get("sub_scores") or {}).items():
            if isinstance(v, (int, float)):
                out.setdefault(k, []).append(v)
    return out


def ranges_overlap(a: list[float], b: list[float]) -> bool:
    return max(a) >= min(b) and max(b) >= min(a)


def modes(v: list[float]):
    """(low count, high count) when the sorted runs split at a gap over BIMODAL_GAP (relative to the lower value),
    else None. Needs at least 3 runs."""
    if len(v) < 3:
        return None
    s = sorted(v)
    gaps = [(s[i + 1] / s[i] - 1, i) for i in range(len(s) - 1) if s[i] > 0]
    if not gaps:
        return None
    g, i = max(gaps)
    return (i + 1, len(s) - i - 1) if g > BIMODAL_GAP else None


def cell(v: list[float]) -> str:
    if not v:
        return "missing"
    return "%.0f [%.0f-%.0f]" % (statistics.median(v), min(v), max(v)) if len(v) > 1 else "%.0f" % v[0]


def pct(v, b) -> str:
    return "-" if v is None or b is None else "%+.1f%%" % ((v / b - 1) * 100)


def table(d: Path, base: str, head: str, arms: list[str] | tuple = (), raised: bool = False) -> str:
    labels = [base, head, *arms]
    runs, left = {}, {}
    for lab in labels:
        runs[lab], left[lab] = arm_runs(d, lab, raised)
        if not runs[lab]:
            raise SystemExit("no scored speedometer runs for label %s in %s (left out: %s)" % (lab, d, left[lab] or "none found"))
    sb = statistics.median(r["score"] for r in runs[base])
    out = []
    for lab in labels:
        s = statistics.median(r["score"] for r in runs[lab])
        why = ", ".join("%d %s" % (n, k) for k, n in sorted(left[lab].items()))
        out.append("- **%s**: %s, median %.4f%s%s" % (
            lab + (report.PRE_FIX if runs[lab][0]["_pre_fix"] else ""), " / ".join("%.4f" % r["score"] for r in runs[lab]), s,
            " (higher is better)" if lab == base else " (%+.2f%%, higher is better)" % ((s - sb) / sb * 100),
            "; left out: %s" % why if why else ""))
    vals = {lab: per_run(runs[lab]) for lab in labels}
    work = sorted(set().union(*(vals[lab].keys() for lab in labels)))
    med = lambda v: statistics.median(v) if v else None
    hdr = "| workload | %s (ms) | %s (ms) | change | signal |%s" % (base, head, "".join(" %s (ms) | vs base |" % a for a in arms))
    sep = "|---|---|---|---|---|" + "---|---|" * len(arms)
    rows = []
    for w in work:
        vb, vh = vals[base].get(w, []), vals[head].get(w, [])
        b, h = med(vb), med(vh)
        flags = []
        if vb and vh and ranges_overlap(vb, vh):
            flags.append("~ ranges overlap")
        for lab, v in ((base, vb), (head, vh)):
            m = modes(v)
            if m:
                flags.append("bimodal %s %d+%d" % (lab, m[0], m[1]))
        extra = "".join(" %s | %s |" % (cell(vals[a].get(w, [])), pct(med(vals[a].get(w, [])), b)) for a in arms)
        key = (h / b - 1) if (b and h is not None) else float("inf")
        rows.append((key, w, "| %s | %s | %s | %s | %s |%s" % (w, cell(vb), cell(vh), pct(h, b), "; ".join(flags) or "", extra)))
    out += ["", hdr, sep] + [r for _, _, r in sorted(rows)]
    out.append("\n(median ms [min-max] over each arm's scored runs; change = arm / base - 1, negative is faster. "
               "~ : the arms' per-run ranges overlap, so the change is no signal. bimodal: the runs split into two clusters "
               "(a gap over %d%% between sorted values), counts given low+high mode; the median then picks a mode, not a speed.)"
               % int(BIMODAL_GAP * 100))
    return "\n".join(out)


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("dir")
    ap.add_argument("base")
    ap.add_argument("head")
    ap.add_argument("--arm", action="append", default=[])
    ap.add_argument("--raised-budget", action="store_true", help="the raised live-turn watchdog runs, as report.py")
    a = ap.parse_args(argv)
    print(table(Path(a.dir), a.base, a.head, a.arm, a.raised_budget))
    return 0


if __name__ == "__main__":
    sys.exit(main())
