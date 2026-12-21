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
9. Given both binaries (`--base-bin`, `--cand-bin`), a site cut in the candidate run only is captured
   again before it is judged: RECHECK_RUNS runs per arm, alternating base and candidate, with
   realsite_board.py --app-budget-arm --site (the batch leads' rs215x-rs217x recipe). It is lost as
   `<site>:cut` only if the candidate's cut rate is higher than the base's; otherwise it is live
   variance (the site drew its slow live variant in either arm), reported, not lost. A recheck run that
   leaves no site JSON counts as cut. The tally is printed as
   `RS-PAIR RECHECK <site>: base cut b/n, cand cut c/n: lost | variance, not lost`.

WHEN IT RUNS (TEST-CADENCE, 2026-12-17): `rs_pair.py need <run dir> --config <batch.toml> --worktree <checkout>`
decides whether a batch's job runs the pair at all. It runs when the batch's A/B flagged a mover or a
candidate-only cut (or left no A/B table to read), when a member changes REQUEST_PATHS
(scripts/gate/replayset.py), when a member is marked `default_flip = true` (CLAUDE.md rule 3), or when the
config says `rs_pair = "always"`. Otherwise the batch skips it, and the nightly runs the pair develop vs the
previous nightly's develop (scripts/gate/rs_pair_nightly.sh), so a readable-only loss with an unchanged frame is
found within a day, with the batches in between to bisect from their banked binaries.
Exit 0 NEEDED (prints `RS-PAIR NEEDED: <reasons>`), 3 SKIPPED (prints `RS-PAIR SKIPPED: <why>`). It fails closed:
an A/B table with no rows, a site with no scored row in any table, an unscored row, an unreadable site set, config
or run directory, or any other error, is NEEDED.

GATING (2026-12-21): replay gates (rs_pair_replay.py); the live pair gates only the sites replay could not judge.

CLI: python3 scripts/gate/rs_pair.py compare <out-dir> [--base base] [--cand cand] [--flakes a,b] [--report-only]
[--base-bin B --cand-bin C [--recheck-runs N]] reads <out-dir>/<base>/*.json and <out-dir>/<cand>/*.json (realsite_board.py --out dirs; summary.json
is skipped), prints the report and ends with `RS-PAIR GREEN|RED: lost [...]`. Exit 0 GREEN, 1 RED,
2 usage error (missing run directory, an arm with no site JSON, malformed JSON).
Pure Python standard library.
"""
from __future__ import annotations

import argparse
import json
import os
import subprocess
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
RECHECK_RUNS = 3              # rule 9: recheck captures per arm of a candidate-only cut
REPO = Path(__file__).resolve().parents[2]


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


def recheck_line(sid, tally):
    """(lost, the RS-PAIR RECHECK line) for rule 9's tally {"base": [cut...], "cand": [cut...]}: lost only
    when the candidate's cut rate is higher than the base's."""
    b, c = tally["base"], tally["cand"]
    rate = lambda cuts: sum(1 for x in cuts if x) / len(cuts) if cuts else 0.0
    lost = bool(c) and rate(c) > rate(b)
    return lost, "RS-PAIR RECHECK %s: base cut %d/%d, cand cut %d/%d: %s" % (
        sid, sum(1 for x in b if x), len(b), sum(1 for x in c if x), len(c),
        "lost" if lost else "variance, not lost")


def make_recheck(out_dir, base_bin, cand_bin, runs=RECHECK_RUNS, board=None, env=None):
    """Rule 9's recheck: a function site_id -> {"base": [cut...], "cand": [cut...]} that captures the site
    `runs` times per arm, alternating base and candidate, into <out_dir>/recheck-<site>/<arm><i>."""
    board = Path(board) if board else REPO / "scripts" / "realsite_board.py"

    def recheck(sid):
        tally = {"base": [], "cand": []}
        for i in range(1, runs + 1):
            for arm, binary in (("base", base_bin), ("cand", cand_bin)):
                d = Path(out_dir) / ("recheck-%s" % sid) / ("%s%d" % (arm, i))
                d.mkdir(parents=True, exist_ok=True)
                with open(d.parent / ("%s%d.log" % (arm, i)), "w", encoding="utf-8") as log:
                    subprocess.run([sys.executable, str(board), "--app-budget-arm", "--site", sid,
                                    "--capture-bin", str(binary), "--out", str(d)],
                                   stdout=log, stderr=subprocess.STDOUT, cwd=str(REPO),
                                   env={**os.environ, **(env or {})})
                try:
                    rec = json.loads((d / ("%s.json" % sid)).read_text(encoding="utf-8", errors="replace"))
                    cut = capture_settle.cut_reason(rec) is not None
                except (OSError, json.JSONDecodeError):
                    cut = True  # no capture to read: as bad as a cut
                tally[arm].append(cut)
        return tally
    return recheck


def compare(base, cand, flakes=FLAKES, recheck=None):
    """base/cand: {site_id: realsite_board record}. `recheck`: rule 9's site_id -> tally function (None:
    a candidate-only cut is lost). Returns {green, lost, notes, rows, not_comparable, rechecks}."""
    lost, notes, rows, not_comparable, rechecks = [], [], [], [], []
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
            # Rule 8: the candidate alone was cut while the base settled: a possible slowdown, lost,
            # unless rule 9's recheck finds the base cut as often.
            if recheck is not None:
                cut_lost, line = recheck_line(sid, recheck(sid))
                rechecks.append(line)
                if not cut_lost:
                    rows.append("%-12s NOT LOST (recheck: variance) %s" % (sid, why))
                    continue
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
    # The sites this pair could judge (both runs, comparable, not live-variant): rs_pair_replay.py final reads it.
    compared = sorted((set(base) & set(cand)) - set(not_comparable) - set(flakes))
    return {"green": not lost, "lost": lost, "notes": notes, "rows": rows, "not_comparable": not_comparable,
            "rechecks": rechecks, "compared": compared}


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
    lines += res.get("rechecks") or []
    lines.append("RS-PAIR %s: lost %s" % ("GREEN" if res["green"] else "RED", res["lost"]))
    return "\n".join(lines)


# gate-log markers of an A/B mover (live or replay) or a candidate-only cut (stages.stage_ab, replay_judge_lines)
AB_MOVER_LOG = ("A/B mover", "cut on the candidate only", "bisect with bins/pc-after")


def site_set(worktree, batch):
    """The A/B's site ids (websuite/realsite-top20.json less ab_skip), or None when unreadable."""
    try:
        sites = json.loads((Path(worktree) / "websuite/realsite-top20.json").read_text(encoding="utf-8"))["sites"]
        return [s["id"] for s in sites if s["id"] not in getattr(batch, "ab_skip", [])]
    except (OSError, ValueError, KeyError, TypeError):
        return None


def need_reasons(run_dir: Path, batch, changed: list[str], sites) -> list[str]:
    """Why this batch must run the live pair ([] = it may skip it); see WHEN IT RUNS above. Fails closed: a table with
    no rows, a site of `sites` with no comparable row in any table, an unscored row, or an unreadable site set is a
    reason."""
    import parse
    import replayset
    why = []
    if getattr(batch, "rs_pair", "auto") == "always":
        why.append("config rs_pair = always")
    if sites is None:
        why.append("the A/B site set could not be read")
    tables = sorted(run_dir.glob("ab*.txt"))
    if not tables:
        why.append("no A/B table in the run (cannot rule out a site change)")
    compared = set()
    for t in tables:
        text = t.read_text(errors="replace", encoding="utf-8")
        rows = parse.ab_rows(text)
        if not rows:
            why.append("A/B table %s has no rows" % t.name)
        unscored = [r["site"] for r in rows if not r.get("scored")]
        if unscored:
            why.append("unscored A/B rows in %s: %s" % (t.name, ", ".join(unscored)))
        compared |= {r["site"] for r in rows if r.get("scored")}
        movers = [r["site"] for r in rows if r.get("mover")]
        if movers:
            why.append("A/B movers in %s: %s" % (t.name, ", ".join(movers)))
        cand = parse.ab_cand_only(text)
        if cand:
            why.append("A/B candidate-only cuts in %s: %s" % (t.name, ", ".join(cand)))
    if tables and sites is not None:
        missing = [x for x in sites if x not in compared]
        if missing:
            why.append("sites not compared in any A/B table (%d of %d): %s" % (len(missing), len(sites), ", ".join(missing)))
    log = run_dir / "times.txt"
    if log.exists():
        hits = sorted({l.split("] ", 1)[-1][:120] for l in log.read_text(errors="replace", encoding="utf-8").splitlines()
                       if any(m in l for m in AB_MOVER_LOG)})
        if hits:
            why.append("gate log: " + "; ".join(hits[:4]))
    req = replayset.requests_changed(changed)
    if req:
        why.append("request paths changed: " + ", ".join(req[:6]))
    flips = [m.pr for m in batch.members if getattr(m, "default_flip", False)]
    if flips:
        why.append("default flip: " + ", ".join("#%d" % n for n in flips))
    return why


def need_main(a) -> int:
    """Fails closed: any error past argument parsing prints NEEDED and exits 0."""
    try:
        return _need_main(a)
    except Exception as e:  # noqa: BLE001
        print("RS-PAIR NEEDED: rs_pair need failed (%s: %s); running the pair" % (type(e).__name__, e))
        return 0


def _need_main(a) -> int:
    import subprocess
    import config
    batch = config.load(a.config)   # an unreadable config fails closed (need_main)
    run_dir = Path(a.run_dir)
    if not run_dir.is_dir():
        raise FileNotFoundError("no run directory %s" % run_dir)
    if batch.rs_pair == "never":
        print("RS-PAIR SKIPPED: config rs_pair = never")
        return 3
    r = subprocess.run(["git", "-C", a.worktree, "diff", "--name-only", batch.base, "HEAD"], capture_output=True, text=True, encoding="utf-8")
    if r.returncode:
        print("RS-PAIR NEEDED: the batch diff could not be read (%s)" % r.stderr.strip()[:200])
        return 0
    why = need_reasons(run_dir, batch, r.stdout.split(), site_set(a.worktree, batch))
    if why:
        print("RS-PAIR NEEDED: " + " | ".join(why))
        return 0
    print("RS-PAIR SKIPPED: no A/B mover or candidate-only cut, no request-path change, no default flip "
          "(the nightly pair covers develop)")
    return 3


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    np_ = sub.add_parser("need", help="whether this batch runs the live pair (exit 0 needed, 3 skipped)")
    np_.add_argument("run_dir")
    np_.add_argument("--config", required=True)
    np_.add_argument("--worktree", required=True)
    cp = sub.add_parser("compare", help="compare <out-dir>/<base> with <out-dir>/<cand>")
    cp.add_argument("out_dir")
    cp.add_argument("--base", default="base", help="base arm's subdirectory (default base)")
    cp.add_argument("--cand", default="cand", help="candidate arm's subdirectory (default cand)")
    cp.add_argument("--flakes", help="comma-separated live-variant site ids (default %s)" % ",".join(FLAKES))
    cp.add_argument("--base-bin", help="base parity-capture: with --cand-bin, a candidate-only cut is rechecked (rule 9)")
    cp.add_argument("--cand-bin", help="candidate parity-capture (rule 9)")
    cp.add_argument("--recheck-runs", type=int, default=RECHECK_RUNS, help="recheck runs per arm (default %d)" % RECHECK_RUNS)
    cp.add_argument("--json", help="also write the result (lost, compared) as JSON here")
    cp.add_argument("--report-only", action="store_true",
                    help="the live pair as a report: exit 0 whatever was lost (rs_pair_replay.py gates); 2 still on a usage error")
    a = ap.parse_args(argv)
    if a.cmd == "need":
        return need_main(a)
    if bool(a.base_bin) != bool(a.cand_bin):
        print("rs_pair: --base-bin and --cand-bin go together", file=sys.stderr)
        return 2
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
    recheck = make_recheck(Path(a.out_dir), a.base_bin, a.cand_bin, a.recheck_runs) if a.base_bin else None
    res = compare(base, cand, flakes, recheck)
    if a.json:
        Path(a.json).write_text(json.dumps({k: res[k] for k in ("lost", "compared", "not_comparable")}, indent=1), encoding="utf-8")
    text = report(res)
    if a.report_only:   # live flukes no longer hold a batch; the replay pair gates
        text = text.rsplit("\n", 1)
        text[-1] = "RS-PAIR LIVE REPORT (report-only): lost %s" % res["lost"]
        text = "\n".join(text)
    print(text)
    return 0 if res["green"] or a.report_only else 1


if __name__ == "__main__":
    sys.exit(main())
