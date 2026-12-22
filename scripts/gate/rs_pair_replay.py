#!/usr/bin/env python3
"""RS-PAIR on replay: the real-site pair judged on recorded bytes, so a live fluke cannot hold a batch.

A site replay cannot judge is judged on the live pair instead (`final`); rules in docs/GATES.md (RS-PAIR on replay).
"""
from __future__ import annotations

import argparse
import datetime as dt
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(REPO / "scripts"))
import replayset  # noqa: E402

WIDTH, HEIGHT = 1280, 800


def run_facts(d: Path, cut: str | None) -> dict:
    """What one replay capture dir shows: loads (bool), words (set or None), cut (reason or None)."""
    import realsite_board as rb
    d = Path(d)
    rec = {}
    if (d / "replay.json").exists():
        rec = json.loads((d / "replay.json").read_text(encoding="utf-8"))
    frame, dl = d / "rustkit.ppm", d / "rustkit-display-list.json"
    loads = rec.get("status") == "ok" and frame.exists()
    if loads:
        loads = not rb.frame_is_blank(rb.non_background_fraction(frame))
    words = rb.words(rb.rustkit_viewport_text(dl, WIDTH, HEIGHT)) if loads and dl.exists() else set()
    return {"loads": bool(loads), "words": words, "cut": cut}


def _hit(ref: set, got) -> float:
    return 1.0 if not ref else len(ref & (got or set())) / len(ref)


MIN_JUDGED = 0.80   # the share of the site list that must be judged (replay or live) for a GREEN


def judge(site: str, runs: list[dict], readable_min: float = 0.80) -> tuple[list[str], list[str]]:
    """(lost, notes) for one site's four runs in order A0, B1, A2, B3 (run_facts). A note starting with
    UNJUDGED means replay could not judge the site at all (it goes to the live pair)."""
    a, b = [runs[0], runs[2]], [runs[1], runs[3]]
    lost, notes = [], []
    if any(r["cut"] for r in a):
        notes.append("UNJUDGED %s: NOT COMPARABLE: a develop run was cut short (%s)" % (site, "; ".join(r["cut"] for r in a if r["cut"])))
        return lost, notes
    if all(r["cut"] for r in b):
        lost.append("%s:cut" % site)
        notes.append("%s: candidate cut short in both runs, develop in neither (%s)" % (site, b[0]["cut"]))
        return lost, notes
    if any(r["cut"] for r in b):
        notes.append("%s: candidate cut short in one run of two (not reproduced)" % site)
    if all(r["loads"] for r in a) and not any(r["loads"] for r in b):
        lost.append("%s:loads" % site)
        notes.append("%s: develop loads in both runs, the candidate in neither" % site)
        return lost, notes
    if not all(r["loads"] for r in a):
        notes.append("UNJUDGED %s: develop did not load in both runs" % site)
        return lost, notes
    w0, w2 = a[0]["words"] or set(), a[1]["words"] or set()
    ref = w0 & w2
    if not ref:
        notes.append("%s: develop shows no steady text in the first viewport: readable not judged" % site)
        return lost, notes
    if _hit(w0, w2) < readable_min or _hit(w2, w0) < readable_min:
        notes.append("%s: develop's text differs between its own runs (%.0f%% / %.0f%%): readable unstable" % (
            site, 100 * _hit(w0, w2), 100 * _hit(w2, w0)))
        return lost, notes
    hits = [_hit(ref, r["words"]) for r in b]
    if all(h < readable_min for h in hits):
        lost.append("%s:readable" % site)
        notes.append("%s: candidate keeps %s of develop's %d steady words (< %.0f%%)" % (
            site, " / ".join("%.0f%%" % (100 * h) for h in hits), len(ref), 100 * readable_min))
    elif any(h < readable_min for h in hits):
        notes.append("%s: candidate readable in one run of two (not reproduced)" % site)
    return lost, notes


def run(out: Path, base_bin: Path, cand_bin: Path, store: Path, sites: list[str], record_with: list[dict] | None = None) -> int:
    import realsite_board as rb
    import realsite_har
    from store import Store
    st = Store(store)
    set_dir, man = replayset.latest(st.root, dt.datetime.now())
    if set_dir is None and record_with:
        # No fresh set (the nightly recorder may not run): record one with develop's binary; both arms replay it.
        print("NOTE no fresh replay set (%s): recording one with the base binary" % man, flush=True)
        replayset.record(st.root, base_bin, record_with, REPO / "scripts", dt.datetime.now())
        replayset.prune(st.root)
        set_dir, man = replayset.latest(st.root, dt.datetime.now())
    lost, judged, unjudged = [], [], {}

    def done(rc):
        (out / "verdict.json").write_text(json.dumps({"sites": sites, "judged": judged, "unjudged": unjudged, "lost": lost}, indent=1), encoding="utf-8")
        print("RS-PAIR REPLAY: judged %d of %d, lost %s, to the live pair: %s" % (len(judged), len(sites), lost, sorted(unjudged)))
        return rc
    if set_dir is None:
        unjudged.update({s: "no replay set (%s)" % man for s in sites})
        return done(2)
    print("RS-PAIR replay set %s (manifest sha256 %s)" % (set_dir.name, replayset.sha256(set_dir / "manifest.json")[:16]))
    for site in sites:
        har, why = replayset.site_har(set_dir, man, site)
        if har is None:
            unjudged[site] = why
            print("NOTE %s: to the live pair (%s)" % (site, why))
            continue
        runs, profiles = [], []
        for i, binary in enumerate([base_bin, cand_bin, base_bin, cand_bin]):
            d = (out / site / str(i)).resolve()
            res = realsite_har.replay_site(har, None, binary, d, Path(st.replay_server).resolve())
            runs.append(run_facts(d, res.get("not_comparable")))
            profiles.append(replayset.request_profile(d / "requests.jsonl"))
        change = replayset.request_change(profiles)
        if change:
            unjudged[site] = "requests changed: %s" % change
            print("NOTE %s: to the live pair: the candidate asks for different requests (%s)" % (site, change))
            continue
        site_lost, notes = judge(site, runs, rb.READABLE_MIN)
        if any(n.startswith("UNJUDGED") for n in notes):
            unjudged[site] = notes[0]
        else:
            judged.append(site)
        lost += site_lost
        for n in notes:
            print(("LOST " if site_lost else "NOTE ") + n)
        if not notes:
            print("OK %s: loads in all four runs, readable kept (%d steady words)" % (site, len((runs[0]["words"] or set()) & (runs[2]["words"] or set()))))
    return done(1 if lost else 0)


def final(replay: dict, live: dict | None, min_judged: float = MIN_JUDGED) -> tuple[int, str]:
    """(rc, last line) for the batch: replay's losses, plus the live pair's for the sites replay did not judge; RED
    (rc 2) when fewer than min_judged of the site list were judged either way. `live` None: the live pair did not run."""
    sites, unjudged = replay["sites"], replay["unjudged"]
    live_compared = set((live or {}).get("compared", []))
    by_live = sorted(s for s in unjudged if s in live_compared)
    lost = list(replay["lost"]) + [l for l in (live or {}).get("lost", []) if l.split(":", 1)[0] in unjudged]
    n = len(replay["judged"]) + len(by_live)
    frac = n / len(sites) if sites else 0.0
    tail = "judged %d of %d (%d on replay, %d on the live pair)" % (n, len(sites), len(replay["judged"]), len(by_live))
    if frac < min_judged:
        return 2, "RS-PAIR RED: lost %s; only %s, under %d%% (instrument)" % (lost, tail, 100 * min_judged)
    return (1 if lost else 0), "RS-PAIR %s: lost %s; %s" % ("RED" if lost else "GREEN", lost, tail)


def final_main(argv) -> int:
    ap = argparse.ArgumentParser(prog="rs_pair_replay.py final")
    ap.add_argument("--replay", required=True, help="the replay run's verdict.json")
    ap.add_argument("--live", help="rs_pair.py compare --json output (absent: the live pair did not run)")
    ap.add_argument("--min-judged", type=float, default=MIN_JUDGED)
    a = ap.parse_args(argv)
    live = json.loads(Path(a.live).read_text(encoding="utf-8")) if a.live and Path(a.live).exists() else None
    rc, line = final(json.loads(Path(a.replay).read_text(encoding="utf-8")), live, a.min_judged)
    print(line)
    return rc


def main(argv=None) -> int:
    argv = sys.argv[1:] if argv is None else argv
    if argv[:1] == ["final"]:
        return final_main(argv[1:])
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[1])
    ap.add_argument("out_dir")
    ap.add_argument("--base-bin", required=True)
    ap.add_argument("--cand-bin", required=True)
    ap.add_argument("--store", help="the gate store (default HIWAVE_GATE_STORE or the store.py default)")
    ap.add_argument("--sites-file", default=str(REPO / "websuite/realsite-top20.json"))
    ap.add_argument("--site", action="append", help="only these site ids")
    ap.add_argument("--record-if-missing", action="store_true",
                    help="with no fresh replay set, record one first (live loads of the site list, base binary)")
    a = ap.parse_args(argv)
    listed = json.loads(Path(a.sites_file).read_text(encoding="utf-8"))["sites"]
    if a.site:
        listed = [s for s in listed if s["id"] in a.site]
    out = Path(a.out_dir)
    out.mkdir(parents=True, exist_ok=True)
    return run(out, Path(a.base_bin), Path(a.cand_bin), Path(a.store) if a.store else None, [s["id"] for s in listed],
               listed if a.record_if_missing else None)


if __name__ == "__main__":
    sys.exit(main())
