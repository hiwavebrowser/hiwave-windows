"""REPLAY-FIRST v2: the A/B stage's fixed input, one recording set that both arms replay.

Two back-to-back live recordings of a board site differ on 4 of 5 sites before images are counted
(#1934, issuecomment-7762904543), so a live A/B mixes the page's churn into the comparison. Here both
arms load the same bytes, so live variance cannot move the A/B at all:

- **The set.** `record` loads every A/B site live once with one binary and keeps what it got, image
  bodies included (`REALSITE_HAR_KEEP_IMAGES=1` in parity-capture's own environment: it decides from
  that, not from the archiver). Secrets are scrubbed by `realsite_har.archive_inputs`. A set lives in
  the gate store (`<store>/replayset/<stamp>/`), never in git, with a manifest naming each site's HAR
  by sha256. Run nightly; `latest` takes the newest set no older than MAX_AGE_H.
- **Integrity.** A site whose HAR no longer matches its manifest hash is not replayed (`site_har`).
- **Per site, A, B, A, B on replay** (`verdict`): the same four captures and the same pixel rule as the
  live A/B (stages.ab_line, parse.ab_rows: within an arm <= 0.01 %, across > 0.05 %). Our engine has
  its own nondeterminism (timers, Math.random, Date, scheduling), so a difference is real only when it
  reproduces: each arm identical with itself and the arms apart is a MOVER; an arm that varies with
  itself on the same bytes is ENGINE NONDETERMINISM, a finding (a plan row), never a pass.
- **Requests.** What each build asks for is measured, not guessed from the diff: the replay server logs
  every request's method, URL and compared headers (tools/replay/server.py COMPARED_HEADERS). A request the
  candidate made in both of its runs and develop in neither, or one develop made in both runs and the
  candidate in neither (a changed header shows as both), is REQUESTS CHANGED, and the site is judged live.
  So is a candidate that missed more URLs than develop in both runs (a count backstop for a new URL that is
  different each run). Every site is judged live when the batch's diff touches REQUEST_PATHS (a cheap extra
  trigger: the HTTP stack, request building, identity, encodings, blocking, fetch/XHR, workers).
- **Missing, stale or not comparable.** A site with no fresh, intact recording, or whose replay was not
  comparable (a cut settle, a failed capture), is judged on the live A/B, and says so.

Tested by scripts/tests/test_gate_replayset.py (the script guards: CI's python3 loop and pytest, the gate's
scripts stage).
"""
from __future__ import annotations

import argparse
import datetime as dt
import gzip
import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
MAX_AGE_H = 36
# What we request, and how: a change under any of these is judged on today's live A/B as well (design point 4).
REQUEST_PATHS = (
    "crates/rustkit-http/",
    "crates/rustkit-net/",
    "crates/rustkit-common/src/identity.rs",
    "crates/rustkit-engine/src/engine_resources.rs",
    "crates/rustkit-engine/src/script_net.rs",
    "crates/rustkit-sw/",
    "crates/rustkit-worker/",
    "crates/hiwave-shield/",
    "crates/hiwave-shield-intercept/",
)
STAMP = "%Y-%m-%d-%H%M"


def requests_changed(paths: list[str]) -> list[str]:
    """The changed paths that alter what we request (REQUEST_PATHS)."""
    return sorted(p for p in paths if any(p == r or p.startswith(r) for r in REQUEST_PATHS))


def new_misses(misses: list[set]) -> set:
    """The URLs the candidate missed in both of its runs (B1, B3) and develop in neither (A0, A2): a request
    change that reproduces, not one run's random URL."""
    if len(misses) != 4:
        return set()
    return (misses[1] & misses[3]) - (misses[0] | misses[2])


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def root(store_root: Path) -> Path:
    return Path(store_root) / "replayset"


def latest(store_root: Path, now: dt.datetime, max_age_h: float = MAX_AGE_H):
    """(set dir, manifest) for the newest complete set no older than max_age_h, else (None, why)."""
    r = root(store_root)
    sets = sorted((d for d in r.iterdir() if (d / "manifest.json").exists()), reverse=True) if r.exists() else []
    if not sets:
        return None, "no replay set"
    d = sets[0]
    m = json.loads((d / "manifest.json").read_text(encoding="utf-8"))
    age_h = (now - dt.datetime.strptime(m["created"], STAMP)).total_seconds() / 3600
    if age_h > max_age_h:
        return None, "replay set %s is %.0f h old (> %d h)" % (d.name, age_h, max_age_h)
    return d, m


def site_har(set_dir: Path, manifest: dict, site: str):
    """(HAR path, None) when the site is in the set and its HAR matches the manifest, else (None, why)."""
    entry = (manifest.get("sites") or {}).get(site)
    if not entry or not entry.get("sha256"):
        return None, "not in replay set %s" % set_dir.name
    har = set_dir / site / "rustkit.har.gz"
    if not har.exists():
        return None, "HAR missing from replay set %s" % set_dir.name
    if sha256(har) != entry["sha256"]:
        return None, "HAR does not match replay set %s's manifest" % set_dir.name
    return har, None


RAW = "raw "   # marks a request_profile entry of the method + raw URL set


def request_profile(path: Path) -> set | None:
    """One capture's requests from the replay server's --request-log: {(method, url, ((header, value), ...))}.
    None when there is no log (the capture never reached the server)."""
    path = Path(path)
    if not path.exists():
        return None
    out = set()
    for line in path.read_text(errors="replace", encoding="utf-8").splitlines():
        try:
            r = json.loads(line)
        except ValueError:
            continue
        h = dict(r.get("headers") or {})
        if r.get("other_headers"):
            h["~names"] = ",".join(r["other_headers"])   # other headers by name only: one added or dropped shows
        if "body_sha256" in r:
            h["~body"] = r["body_sha256"]
        # Two sets in one (R2 6370564036). The main key is the normalised URL, so a cache-busted request (_rsc)
        # is the same request every run and its headers and body hash are compared. A second entry, method + raw
        # URL, catches what normalising hides (%20 vs +, a repeated key's order); a per-run raw value is absorbed
        # by request_change's both-runs rule.
        method = r.get("method", "")
        out.add((method, r.get("url", ""), tuple(sorted(h.items()))))
        out.add((RAW + method, r.get("raw_url") or r.get("url", ""), ()))
    return out


def request_change(profiles: list | None) -> str:
    """What the candidate asks for differently, reproduced in both of its runs ("" when nothing): requests the
    candidate made in both runs and develop in neither, and the reverse. A request whose URL is in both lists
    differs in a compared header, named (values stay out of the note)."""
    if not profiles or len(profiles) != 4 or any(p is None for p in profiles):
        return ""
    new = (profiles[1] & profiles[3]) - (profiles[0] | profiles[2])
    gone = (profiles[0] & profiles[2]) - (profiles[1] | profiles[3])
    if not new and not gone:
        return ""
    raw_new = {e for e in new if e[0].startswith(RAW)}
    raw_gone = {e for e in gone if e[0].startswith(RAW)}
    new, gone = new - raw_new, gone - raw_gone
    by_url_new = {(m, u): dict(h) for m, u, h in new}
    by_url_gone = {(m, u): dict(h) for m, u, h in gone}
    changed = set(by_url_new) & set(by_url_gone)
    label = {"~names": "other header names", "~body": "body"}
    names = sorted({label.get(k, k) for key in changed for k in set(by_url_new[key]) | set(by_url_gone[key])
                    if by_url_new[key].get(k) != by_url_gone[key].get(k)})
    parts = []
    if changed:
        parts.append("%d request(s) with changed headers (%s)" % (len(changed), ", ".join(names)))
    if set(by_url_new) - changed:
        parts.append("%d new request(s)" % len(set(by_url_new) - changed))
    if set(by_url_gone) - changed:
        parts.append("%d request(s) no longer made" % len(set(by_url_gone) - changed))
    if not parts and (raw_new or raw_gone):
        # Only the raw URL moved (the normalised request is unchanged): an encoding or parameter-order change.
        parts.append("raw URL changed on %d request(s)" % max(len(raw_new), len(raw_gone)))
    return "; ".join(parts)


def verdict(site: str, row: dict | None, misses: list[set], cut: bool, requests: list | None = None,
            frames: list | None = None) -> tuple[str, str]:
    """(kind, note) for one site's replay A, B, A, B. `row` is parse.ab_rows' row for the site's table line
    (None when the line is NOT COMPARABLE), `misses` the four captures' missed-request sets and `requests`
    their request profiles (request_profile), both in order A0, B1, A2, B3.
    `frames` says which captures left a frame. kind: requests and not-comparable (both judged live),
    nondeterminism, mover, same."""
    if requests and frames and any(f and p is None for f, p in zip(frames, requests)):
        return "not-comparable", "NOT COMPARABLE on replay: a capture with a frame has no request log (requests not measured): judged live"
    change = request_change(requests)
    if change:
        return "requests", "REQUESTS CHANGED: in both candidate runs, %s: judged live" % change
    new = new_misses(misses)
    if new:
        return "requests", "REQUESTS CHANGED: the candidate asked, in both of its runs, for %d URL(s) the set does not hold and develop never asked for: judged live" % len(new)
    if len(misses) == 4 and min(len(misses[1]), len(misses[3])) > max(len(misses[0]), len(misses[2])):
        return "requests", "REQUESTS CHANGED: the candidate missed more URLs than develop in both runs (%d/%d vs %d/%d): judged live" % (
            len(misses[1]), len(misses[3]), len(misses[0]), len(misses[2]))
    if cut or row is None or not row.get("scored"):
        return "not-comparable", "NOT COMPARABLE on replay: judged live"
    if row["failed"]:
        return "not-comparable", "%d replay capture(s) failed: judged live" % row["failed"]
    if row["within_a"] > 0.01 or row["within_b"] > 0.01:
        arms = [a for a, w in (("develop", row["within_a"]), ("candidate", row["within_b"])) if w > 0.01]
        return "nondeterminism", "ENGINE NONDETERMINISM: %s differs from itself on the same bytes (within A %.2f%%, within B %.2f%%); a finding for a plan row, not a pass" % (
            " and ".join(arms), row["within_a"], row["within_b"])
    if row["mover"]:
        return "mover", "MOVER on replay: each arm identical with itself, the arms apart (across %s)" % (
            " ".join("%.2f%%" % x for x in row["across"]))
    return "same", "same on replay"


# ------------------------------------------------------------------ recording a set

def record_site(binary: Path, url: str, out: Path, scripts: Path) -> dict:
    """One live load with image bodies kept, archived (secrets scrubbed) as out/rustkit.har.gz."""
    out.mkdir(parents=True, exist_ok=True)
    raw = out / "raw.har"
    env = {**os.environ, "REALSITE_HAR_KEEP_IMAGES": "1"}
    try:
        subprocess.run([str(binary), "--url", url, "--width", "1280", "--height", "800", "--timeout-ms", "30000",
                        "--dump-har", str(raw)], capture_output=True, text=True, timeout=180, env=env, encoding="utf-8")
    except subprocess.TimeoutExpired:
        pass
    if not raw.exists():
        return {"error": "no HAR"}
    sys.path.insert(0, str(scripts))
    import realsite_har
    st = realsite_har.archive_inputs(out, "rustkit", raw, 50 * 1024 * 1024, keep_images=True)
    raw.unlink(missing_ok=True)
    har = out / "rustkit.har.gz"
    if not har.exists():
        return {"error": st.get("error") or "not archived"}
    with gzip.open(har, "rt", encoding="utf-8", errors="replace") as f:
        entries = json.load(f)["log"]["entries"]
    images = sum(1 for e in entries if ((e.get("response") or {}).get("content") or {}).get("mimeType", "").startswith("image/")
                 and ((e.get("response") or {}).get("content") or {}).get("text") is not None)
    return {"sha256": sha256(har), "entries": len(entries), "image_bodies": images, "bytes": har.stat().st_size}


def record(store_root: Path, binary: Path, sites: list[dict], scripts: Path, now: dt.datetime) -> Path:
    """Record a new set; the manifest is written last, so a set without one is incomplete and never used."""
    d = root(store_root) / now.strftime(STAMP)
    d.mkdir(parents=True, exist_ok=True)
    man = {"created": now.strftime(STAMP), "binary_sha256": sha256(binary), "sites": {}}
    for s in sites:
        man["sites"][s["id"]] = {"url": s["url"], **record_site(binary, s["url"], d / s["id"], scripts)}
        print("%-12s %s" % (s["id"], {k: v for k, v in man["sites"][s["id"]].items() if k not in ("url", "sha256")}), flush=True)
    (d / "manifest.json").write_text(json.dumps(man, indent=1), encoding="utf-8")
    return d


def prune(store_root: Path, keep: int = 3) -> list[str]:
    """Keep the newest `keep` sets (each is ~1 GB with images)."""
    import shutil
    r = root(store_root)
    gone = []
    for d in sorted((d for d in r.iterdir() if d.is_dir()), reverse=True)[keep:] if r.exists() else []:
        shutil.rmtree(d, ignore_errors=True)
        gone.append(d.name)
    return gone


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description="REPLAY-FIRST v2: record the A/B stage's replay set (nightly)")
    ap.add_argument("cmd", choices=["record"])
    ap.add_argument("--binary", required=True, help="parity-capture to record with (develop's bank)")
    ap.add_argument("--store-root", help="default: the gate store's root")
    ap.add_argument("--sites", default=str(HERE.parents[1] / "websuite/realsite-top20.json"))
    ap.add_argument("--keep", type=int, default=3)
    a = ap.parse_args(argv)
    sys.path.insert(0, str(HERE))
    from store import Store
    store_root = Path(a.store_root) if a.store_root else Store().root
    sites = json.loads(Path(a.sites).read_text(encoding="utf-8"))["sites"]
    d = record(store_root, Path(a.binary), sites, HERE.parent, dt.datetime.now())
    man = json.loads((d / "manifest.json").read_text(encoding="utf-8"))
    bad = [s for s, e in man["sites"].items() if e.get("error")]
    print("replay set %s: %d sites, %d without a recording%s; pruned %s" % (
        d.name, len(man["sites"]), len(bad), " (%s)" % ", ".join(bad) if bad else "", prune(store_root, a.keep) or "none"))
    return 0


if __name__ == "__main__":
    sys.exit(main())
