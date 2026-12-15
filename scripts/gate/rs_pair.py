"""RS-PAIR: compare two real-site board runs (scripts/realsite_board.py), one with the base binary and
one with the candidate, both on LIVE sites. A site that flips a check (loads, readable, looks_right)
from pass to fail is LOST and the stage is RED, except:

1. readable is UNSTABLE when the two arms' Chrome word counts differ by more than 15% of the larger,
   or either arm's Chrome reference is unstable (looks_right chrome-vs-chrome over its bar, or the
   Chrome capture failed / showed no text). An unstable readable loss is reported, not lost.
2. A readable loss where RustKit's words are within 5% across arms and Chrome's words moved by more
   than 5% (both of the larger arm) is CHROME-SIDE (e.g. wikipedia's donation banner, batches
   177/180/180b: Chrome 179 -> 218 words, RustKit 163 in both arms). Reported, not lost.
3. A loss on a known live-variant site (FLAKES) is reported as "settle on replay", not lost.
4. looks_right marked unstable (or Chrome capture failed) in either arm is reported, not lost.

Anything else that flips pass -> fail is lost. A site in base but missing from the candidate run is
lost (unless live-variant). Gains and new sites are reported only.

The app-budget arm (realsite_board.py --app-budget-arm, RS-PAIR-APP-BUDGET-ARM): a site whose capture
ran a script over the board's 5 s budget is captured again at the app's budget, under `app_budget`.
5. A 5 s loss of a check the candidate's app-budget arm passes is a SPEED note, not lost: the user,
   at the app's budget, sees it.
6. A loss in the app-budget arm (both runs have it, pass -> fail) is LOST as `<site>:app-budget:<check>`:
   that is what a user sees. Rules 1-4 apply to it as to the primary.
7. An arm in one run only is a note.
8. A site whose capture settle was cut short (or fell back to its pre-settle frame) in the base run,
   alone or in both, is NOT COMPARABLE (BOARD-CUTSHORT, scripts/capture_settle.py): how far the settle
   got depends on the machine's load, so its checks are listed with the reason and neither lost nor
   gained. Cut in the candidate run only, the base settled, it is LOST as `<site>:cut` (a candidate
   slow enough to be cut is what this stage catches; R2 on #1871). The board is scored against
   Chrome's real wait, so it is not retried on the pinned clock. A capture ended by parity-capture's
   memory cap (`cut: memory`, REPLAY-INTERRUPT-DEFAULT) is NOT COMPARABLE on either side, the
   candidate's alone included: the cap, not a slowdown, so never lost. The same holds for the
   app-budget arm: a memory cut on either run's arm leaves the arm's rows out, as a note.

CLI: python3 scripts/gate/rs_pair.py compare <out-dir> [--base base] [--cand cand] [--flakes a,b]
reads <out-dir>/<base>/*.json and <out-dir>/<cand>/*.json (realsite_board.py --out dirs; summary.json
is skipped), prints the report and ends with `RS-PAIR GREEN|RED: lost [...]`. Exit 0 GREEN, 1 RED,
2 usage error (missing run directory, an arm with no site JSON, malformed JSON).
Pure Python standard library.
"""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import capture_settle  # noqa: E402

# Live-variant sites: their live captures change between loads, so a flip there is settled on replay.
FLAKES = ("walmart", "netflix", "linkedin", "yahoo", "facebook", "youtube", "x", "microsoft")
CHECKS = ("loads", "readable", "looks_right")
CHROME_WORDS_UNSTABLE = 0.15  # rule 1: Chrome's words moved more than this share of the larger arm
RUSTKIT_WORDS_STEADY = 0.05   # rule 2: RustKit's words within this share of the larger arm
CHROME_WORDS_MOVED = 0.05     # rule 2: ...while Chrome's moved by more than this share of the larger arm


def _rel_diff(a, b):
    hi = max(a, b)
    return 0.0 if hi == 0 else abs(a - b) / hi


def _passed(rec, check):
    return bool((rec.get(check) or {}).get("pass"))


def _chrome_ref_unstable(rec):
    lk, rd = rec.get("looks_right") or {}, rec.get("readable") or {}
    return bool(lk.get("unstable") or lk.get("oracle_failed") or rd.get("oracle_failed") or rd.get("unscored"))


def _words(rec, key):
    v = (rec.get("readable") or {}).get(key)
    return v if isinstance(v, (int, float)) else None


def judge_readable(b, c):
    """Why a readable pass -> fail is not lost ('chrome-side ...' / 'unstable ...'), or None if it is."""
    bc, cc = _words(b, "chrome_words"), _words(c, "chrome_words")
    br, cr = _words(b, "rustkit_words"), _words(c, "rustkit_words")
    words = "chrome words %s -> %s, rustkit words %s -> %s" % (bc, cc, br, cr)
    if None not in (bc, cc, br, cr) and _rel_diff(bc, cc) > CHROME_WORDS_MOVED \
            and _rel_diff(br, cr) <= RUSTKIT_WORDS_STEADY:
        return "chrome-side (%s): Chrome's reference moved, RustKit's did not" % words
    if None not in (bc, cc) and _rel_diff(bc, cc) > CHROME_WORDS_UNSTABLE:
        return "unstable (%s): Chrome's words moved %.0f%% > %.0f%%" % (
            words, 100 * _rel_diff(bc, cc), 100 * CHROME_WORDS_UNSTABLE)
    if _chrome_ref_unstable(b) or _chrome_ref_unstable(c):
        return "unstable (%s): Chrome reference unstable in %s" % (
            words, " and ".join(a for a, r in (("base", b), ("cand", c)) if _chrome_ref_unstable(r)))
    return None


def judge_looks(b, c):
    arms = [a for a, r in (("base", b), ("cand", c))
            if (r.get("looks_right") or {}).get("unstable") or (r.get("looks_right") or {}).get("oracle_failed")]
    if arms:
        return "unstable: Chrome reference unstable in %s (%s)" % (
            " and ".join(arms), ((c.get("looks_right") or {}).get("why") or (b.get("looks_right") or {}).get("why") or ""))
    return None


def _losses(sid, b, c, flakes, notes, label=""):
    """The checks `b` -> `c` lost (rules 1-4), the excused ones noted; and the flip column."""
    lost, flips = [], []
    for check in CHECKS:
        bp, cp = _passed(b, check), _passed(c, check)
        flips.append("%s %s->%s" % (check, "P" if bp else "f", "P" if cp else "f"))
        if not bp and cp:
            notes.append("%s: %s%s gained" % (sid, label, check))
        if not (bp and not cp):
            continue
        if sid in flakes:
            notes.append("%s: %s%s lost (live-variant site: settle on replay)" % (sid, label, check))
            continue
        why = judge_readable(b, c) if check == "readable" else judge_looks(b, c) if check == "looks_right" else None
        if why:
            notes.append("%s: %s%s loss is %s, not counted" % (sid, label, check, why))
        else:
            lost.append(check)
    return lost, flips


def compare(base, cand, flakes=FLAKES):
    """base/cand: {site_id: realsite_board record}. Returns {green, lost, notes, rows, not_comparable}."""
    lost, notes, rows, not_comparable = [], [], [], []
    for sid in sorted(set(base) | set(cand)):
        b, c = base.get(sid), cand.get(sid)
        if b is None:
            notes.append("%s: only in candidate run" % sid)
            continue
        if c is None:
            if sid in flakes:
                notes.append("%s: missing from candidate run (live-variant site: settle on replay)" % sid)
            else:
                lost.append("%s:missing" % sid)
                rows.append("%-12s LOST missing from candidate run" % sid)
            continue
        verdict, why = capture_settle.pair_verdict(capture_settle.cut_reason(b), capture_settle.cut_reason(c))
        if verdict == "not_comparable":
            # Rule 8: a base cut is load noise; nothing about this site is judged.
            not_comparable.append(sid)
            rows.append("%-12s NOT COMPARABLE: %s" % (sid, why))
            continue
        if verdict == "cand_cut":
            # Rule 8: the candidate alone was cut while the base settled: a possible slowdown, lost.
            lost.append("%s:cut" % sid)
            rows.append("%-12s LOST %s" % (sid, why))
            continue
        checks, flips = _losses(sid, b, c, flakes, notes)
        arm_c = c.get("app_budget")
        for check in checks:
            if arm_c and _passed(arm_c, check):
                notes.append("%s: %s lost at the 5 s budget but passes at the app budget (%s ms): speed, "
                             "not counted" % (sid, check, arm_c.get("budget_ms")))
            else:
                lost.append("%s:%s" % (sid, check))
        rows.append("%-12s %s  words chrome %s/%s rustkit %s/%s" % (
            sid, "  ".join(flips), _words(b, "chrome_words"), _words(c, "chrome_words"),
            _words(b, "rustkit_words"), _words(c, "rustkit_words")))
        arm_b = b.get("app_budget")
        arm_cuts = [(n, capture_settle.cut_reason(a)) for n, a in (("base", arm_b), ("candidate", arm_c)) if a]
        arm_mem = [(n, why) for n, why in arm_cuts if capture_settle.is_memory_cut(why)]
        if arm_mem:
            # Rule 8 for the app-budget arm: its memory cut is the cap, not the page; not comparable.
            notes.append("%s: app budget arm %s, not comparable, not counted" % (
                sid, "; ".join("%s in the %s run" % (why, n) for n, why in arm_mem)))
        elif arm_b and arm_c:
            arm_lost, arm_flips = _losses(sid, arm_b, arm_c, flakes, notes, label="app-budget ")
            lost += ["%s:app-budget:%s" % (sid, check) for check in arm_lost]
            rows.append("%-12s %s  (app budget %s ms)" % (sid, "  ".join(arm_flips), arm_c.get("budget_ms")))
        elif arm_b or arm_c:
            notes.append("%s: app budget arm in the %s run only (scripts over budget there)" % (
                sid, "base" if arm_b else "candidate"))
    return {"green": not lost, "lost": lost, "notes": notes, "rows": rows, "not_comparable": not_comparable}


class RunError(Exception):
    """A run directory the compare cannot read: usage error (exit 2), never a GREEN or RED verdict."""


def load_run(d):
    out = {}
    for p in sorted(Path(d).glob("*.json")):
        if p.name == "summary.json":
            continue
        try:
            rec = json.loads(p.read_text(encoding="utf-8", errors="replace"))
        except json.JSONDecodeError as e:
            raise RunError("malformed JSON in %s: %s" % (p, e))
        if isinstance(rec, dict) and "loads" in rec:
            out[rec.get("id") or p.stem] = rec
    if not out:
        raise RunError("no site JSON in %s" % d)
    return out


def report(res):
    lines = ["RS-PAIR (base -> cand; P pass, f fail)"] + res["rows"]
    lines += ["NOTE %s" % n for n in res["notes"]]
    if res.get("not_comparable"):
        lines.append("RS-PAIR NOT COMPARABLE (settle cut short or memory cut, rule 8): %s" % res["not_comparable"])
    lines.append("RS-PAIR %s: lost %s" % ("GREEN" if res["green"] else "RED", res["lost"]))
    return "\n".join(lines)


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    cp = sub.add_parser("compare", help="compare <out-dir>/<base> with <out-dir>/<cand>")
    cp.add_argument("out_dir")
    cp.add_argument("--base", default="base", help="base arm's subdirectory (default base)")
    cp.add_argument("--cand", default="cand", help="candidate arm's subdirectory (default cand)")
    cp.add_argument("--flakes", help="comma-separated live-variant site ids (default %s)" % ",".join(FLAKES))
    a = ap.parse_args(argv)
    bd, cd = Path(a.out_dir) / a.base, Path(a.out_dir) / a.cand
    for d in (bd, cd):
        if not d.is_dir():
            print("rs_pair: no run directory %s" % d, file=sys.stderr)
            return 2
    flakes = tuple(s for s in a.flakes.split(",") if s) if a.flakes is not None else FLAKES
    try:
        base, cand = load_run(bd), load_run(cd)
    except RunError as e:
        print("rs_pair: %s" % e, file=sys.stderr)
        return 2
    res = compare(base, cand, flakes)
    print(report(res))
    return 0 if res["green"] else 1


if __name__ == "__main__":
    sys.exit(main())
