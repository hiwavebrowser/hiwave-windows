#!/usr/bin/env python3
"""Compare what each `gate.py replay` arm asked for, next to its frames.

`gate.py replay <N> <site>` leaves one directory per arm run under runs/batchN/replay/<site>/ (base1, base2, head1,
head2, pc-after<PR>1, ...), each with the requests.jsonl the replay server wrote. This tool reads them and checks that
every arm made the same requests and was served the same answers:

  * each request becomes (method, URL, status served, every header the server logs for comparison, the names of the
    other headers): the server's allow-list is tools/replay/server.py COMPARED_HEADERS + COMPARED_PREFIXES, built so
    a volatile or secret value never enters the log;
  * the status is resolved with the replay server's own HarArchive.take on the raw URL, with the same RSC pick the
    server makes (fresh per arm, in log order), so it is the entry the server answered with, or MISS for a request
    the recording does not hold; a /generate_204 probe is 204, as the server answers it;
  * a MISS is keyed by its URL after the server's own normalisation, with one change: a query parameter's value is
    dropped when the base runs sent different sets of values for that method, host, path and parameter, as clocks
    and random ids in beacons do, and also for that sub-request's other parameters such as op= (see Volatility;
    with one base run nothing is dropped). Every other value is
    kept exactly, so two unrecorded requests for different ids, files or redirect targets never merge, even when every
    base run calls the endpoint with several ids. The parameters dropped are printed.

Not compared: request bodies. The log holds a body_sha256 for POST/PUT/PATCH, but beacon bodies carry clocks and ids,
so a body change is invisible here; judge body-affecting changes with their own test.

Verdict (coordinator rule 12-18): a request diff is judged against base-vs-base variance, not against zero. BEYOND the
base variance: a request identity no base run made; one every base run made that the arm did not; a different status
on a repeat both made; or more repeats than the base runs allow (more than max(2 x the largest base count, that
count + 2): a redirect loop or a request storm). Fewer or a few more repeats of a request the base runs also made are
WITHIN it.

Usage:
  python scripts/gate/replay_requests.py --store <gate-store> --run-dir <runs/batchN> <site> [<site> ...]

Exit status: 0 when every arm is the same as or within base variance, 1 when any arm is beyond it, 2 on a usage or
input error.
"""
from __future__ import annotations

import argparse
import collections
import itertools
import gzip
import json
import re
import sys
from pathlib import Path
from urllib.parse import parse_qsl, urlsplit

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools" / "replay"))
import server as replay_server  # noqa: E402  (tools/replay/server.py: HarArchive, normalize_url)

Row = tuple  # (method, url key, status, compared headers as a sorted tuple, other header names)

def _split(raw: str) -> tuple[str, str, list[tuple[str, str]]]:
    """(method-free location: scheme://host/path after the server's normalisation, its query pairs)."""
    parts = urlsplit(replay_server.normalize_url(raw))
    return "%s://%s%s" % (parts.scheme, parts.netloc, parts.path), parts.query, parse_qsl(parts.query, keep_blank_values=True)


def _differing(per_run: list[dict], disjoint: bool = False) -> set:
    """Keys that two or more base runs have and whose value sets differ between those runs; with `disjoint`, only
    keys where every pair of those runs' sets is disjoint (no value shared by any two runs: with three runs, op sets
    {list, delete}, {list} and {delete} share pairwise and are not disjoint, R2 6421945448 probe P7).

    A clock or a random id gives disjoint sets from run to run. A multiplexer parameter gives overlapping ones: run 1
    calls op=list and op=delete, run 2 only op=list ({list, delete} against {list}); that is a different set of calls,
    not a volatile value (R2 6421231009, probe P2)."""
    out = set()
    for key in set().union(*per_run) if per_run else ():
        sets = [run[key] for run in per_run if key in run]
        if len(sets) < 2:
            continue
        if all(not (a & b) for a, b in itertools.combinations(sets, 2)) if disjoint else any(x != sets[0] for x in sets[1:]):
            out.add(key)
    return out


def _by_name(pairs: list[tuple[str, str]]) -> dict[str, tuple[str, ...]]:
    by_name: dict[str, list[str]] = collections.defaultdict(list)
    for name, value in pairs:
        by_name[name].append(value)
    return {k: tuple(v) for k, v in by_name.items()}


class Volatility:
    """Which parameter values the base runs disagree on, per sub-request.

    First pass, per (method, location, parameter): each base run gives the set of values it sent, one entry per
    request (the tuple of that request's values for the name, so `?id=1&id=2` is the one entry ("1", "2")).
      - candidates: parameters whose sets differ between two or more base runs;
      - unstable: parameters whose sets share no value across those runs (a clock, a random id). A multiplexer such as
        op= that one run calls with {list, delete} and another with {list} is a candidate but not unstable.
    Second pass, for the candidates only: the key also carries the request's values for its other parameters that are
    kept for that request, neither unstable nor dropped (its context, e.g. op=delete), built round by round until the
    dropped keys stop changing. The value is dropped only when, for that context, the sets share no
    value across base runs. So on an endpoint multiplexed on op=, an id that varies for op=list does not hide the id of
    an op=delete (R2 6420158257), base runs that call different ops keep op and so the context (R2 6421231009), and a
    beacon clock stays dropped, because its other parameters are alike in every run.
    With one base run there is no evidence of variance and nothing is dropped, which errs toward BEYOND, never toward
    hiding; a parameter or context only one base run sent is kept exactly for the same reason.
    """

    ROUNDS = 8   # the context fixpoint settles in two or three rounds on real logs; this caps a pathological one

    def __init__(self, base_logs: list[list[dict]]):
        reqs = [[(r["method"].upper(),) + _split(r.get("raw_url") or r["url"])[::2] for r in log] for log in base_logs]
        first = []
        for log in reqs:
            values = collections.defaultdict(set)
            for method, loc, pairs in log:
                for name, vals in _by_name(pairs).items():
                    values[(method, loc, name)].add(vals)
            first.append(values)
        self.first = _differing(first)
        self.unstable = _differing(first, disjoint=True)
        # Second pass, repeated: a request's context is its parameters kept in the previous round (not unstable and not
        # dropped for that request), until the dropped keys stop changing (R2 6421945448 should-fix 1, probe P4-within).
        self.rounds: list[set] = []
        dropped = [[set() for _ in log] for log in reqs]
        for _ in range(self.ROUNDS):
            second = []
            for i, log in enumerate(reqs):
                values = collections.defaultdict(set)
                for j, (method, loc, pairs) in enumerate(log):
                    for name, vals in _by_name(pairs).items():
                        if (method, loc, name) in self.first:
                            values[(method, loc, name, self._context(method, loc, pairs, name, dropped[i][j]))].add(vals)
                second.append(values)
            keys = _differing(second, disjoint=True)
            self.rounds.append(keys)
            if len(self.rounds) > 1 and keys == self.rounds[-2]:
                break
            dropped = [[self._dropped_in(len(self.rounds) - 1, m, loc, pairs, dropped[i][j])
                        for j, (m, loc, pairs) in enumerate(log)] for i, log in enumerate(reqs)]
        self.second = self.rounds[-1]

    def _context(self, method: str, loc: str, pairs, name: str, dropped: set) -> tuple:
        """The request's values for its parameters other than `name` that are neither unstable nor dropped, sorted."""
        return tuple(sorted((n, v) for n, v in _by_name(pairs).items()
                            if n != name and n not in dropped and (method, loc, n) not in self.unstable))

    def _dropped_in(self, k: int, method: str, loc: str, pairs, prev: set) -> set:
        keys = self.rounds[k]
        return {n for n in _by_name(pairs) if (method, loc, n) in self.first
                and (method, loc, n, self._context(method, loc, pairs, n, prev)) in keys}

    def dropped(self, method: str, loc: str, pairs: list[tuple[str, str]]) -> set:
        """The parameter names whose values are dropped for this request: its context is built the same way, round by
        round, as for the base requests."""
        d: set = set()
        for k in range(len(self.rounds)):
            d = self._dropped_in(k, method, loc, pairs, d)
        return d

    def drops(self, method: str, loc: str, name: str, pairs: list[tuple[str, str]]) -> bool:
        return name in self.dropped(method, loc, pairs)

    def __contains__(self, key) -> bool:
        """(method, location, parameter) in volatility means "dropped in at least one context", not "dropped for
        this request"; ask drops() with the request's pairs for that."""
        return any(k[:3] == tuple(key) for k in self.second)

    def __len__(self) -> int:
        return len(self.second)

    def labels(self) -> list[str]:
        return sorted("%s %s %s%s" % (m, loc, name, "[%s]" % "&".join("%s=%s" % (n, "|".join(v)) for n, v in ctx) if ctx else "")
                      for m, loc, name, ctx in self.second)


def volatile_params(base_logs: list[list[dict]]) -> Volatility:
    """The base runs' volatility (see Volatility)."""
    return Volatility(base_logs)


def miss_key(method: str, raw: str, volatile: Volatility | None) -> str:
    """The normalised URL with the values the base runs disagree on dropped; every other value kept exactly."""
    loc, query, pairs = _split(raw)
    if not query:
        return "MISS-KEY " + loc
    m = method.upper()
    gone = volatile.dropped(m, loc, pairs) if volatile is not None else set()
    q = [name if name in gone else "%s=%s" % (name, value) for name, value in pairs]
    return "MISS-KEY %s?%s" % (loc, "&".join(q))


def compared_headers(headers: dict) -> tuple:
    keep = []
    for name, value in (headers or {}).items():
        name = name.lower()
        if name in replay_server.COMPARED_HEADERS or name.startswith(replay_server.COMPARED_PREFIXES):
            keep.append((name, value))
    return tuple(sorted(keep))


def rows_for_arm(requests: list[dict], har: dict | None, volatile: Volatility | None = None) -> list[Row]:
    """One row per logged request, in log order, with the status the replay server served it."""
    archive = replay_server.HarArchive(har) if har is not None else None
    rows = []
    for r in requests:
        raw = r.get("raw_url") or r["url"]
        h = {k.lower(): v for k, v in (r.get("headers") or {}).items()}
        status = "?"
        if urlsplit(raw).path.endswith("/generate_204"):
            status = 204
        elif archive is not None:
            rsc = None
            if "rsc" in h and "next-router-segment-prefetch" not in h:
                rsc = "next-router-prefetch" in h
            entry, _ = archive.take(r["method"], raw, rsc)
            status = (entry.get("response") or {}).get("status", "MISS") if entry else "MISS"
        url = miss_key(r["method"], raw, volatile) if status == "MISS" else replay_server.normalize_url(raw)
        rows.append((r["method"].upper(), url, status, compared_headers(h), tuple(sorted(r.get("other_headers") or ()))))
    return rows


def judge(arms: dict[str, list[Row]]) -> tuple[bool, list[str]]:
    """(within base variance, report lines). Arms named base* are the reference; every other arm is judged."""
    bases = {k: collections.Counter(v) for k, v in arms.items() if k.startswith("base")}
    if not bases:
        return False, ["no base arm"]
    # A request's identity leaves out the status: a beacon repeated more often than in the base runs is served the
    # recording's next entry for that key (200 then 204, say). Statuses are compared in order per identity instead.
    ident = lambda row: row[:2] + row[3:]
    seen_by_any_base = {ident(r) for c in bases.values() for r in c}
    in_every_base = set.intersection(*({ident(r) for r in c} for c in bases.values()))
    def statuses(rows):
        out = collections.defaultdict(list)
        for r in rows:
            out[ident(r)].append(r[2])
        return out
    base_statuses = [statuses(arms[k]) for k in sorted(bases)]
    ref_name = sorted(bases)[0]
    ref = bases[ref_name]
    lines, ok = [], True
    for name in sorted(arms):
        c = collections.Counter(arms[name])
        if c == ref:
            lines.append("  %s: same requests as %s%s" % (name, ref_name, "" if arms[name] == arms[ref_name] else " (order differs)"))
            continue
        mine = {ident(r) for r in c}
        new = sorted(k for k in mine if k not in seen_by_any_base)
        gone = sorted(k for k in in_every_base if k not in mine)
        # the statuses this arm got for a request must match a base run's for as many repeats as both made
        st = statuses(arms[name])
        moved = sorted(k for k, v in st.items() if k in seen_by_any_base and not any(
            v[:min(len(v), len(b.get(k, [])))] == b.get(k, [])[:min(len(v), len(b.get(k, [])))] and b.get(k) for b in base_statuses))
        new += ["%s (status %s; base %s)" % (k, st[k], [b.get(k) for b in base_statuses]) for k in moved]
        # repeats beyond what the base runs allow: a redirect loop or a request storm
        for k, v in sorted(st.items()):
            most = max(len(b.get(k, [])) for b in base_statuses)
            if most and len(v) > max(2 * most, most + 2):
                new.append("%s (repeated %d times; base at most %d)" % (k, len(v), most))
        verdict = "BEYOND base variance" if (new or gone) and not name.startswith("base") else "within base variance"
        if verdict.startswith("BEYOND"):
            ok = False
        lines.append("  %s vs %s: %d only in %s, %d only in %s -> %s" % (
            name, ref_name, sum((ref - c).values()), ref_name, sum((c - ref).values()), name, verdict))
        for k in new[:8]:
            lines.append("    + %s" % (k,))
        for k in gone[:8]:
            lines.append("    - %s" % (k,))
    return ok, lines


def same_binaries(bins: Path) -> list[str]:
    """Groups of byte-identical capture binaries in runs/batchN/bins (head = parity-capture, pc-after<PR> = a member's),
    so a reader can tell a member arm that ran the very same build as the head."""
    import hashlib
    groups: dict[str, list[str]] = collections.defaultdict(list)
    for f in sorted(bins.glob("*")) if bins.is_dir() else []:
        if f.is_file() and (f.name == "parity-capture" or f.name.startswith("pc-after")) and not f.name.startswith("pc-afterbase"):
            groups[hashlib.sha1(f.read_bytes()).hexdigest()[:8]].append("head" if f.name == "parity-capture" else f.name)
    return ["%s = %s" % (" = ".join(v), k) for k, v in groups.items() if len(v) > 1]


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--store", type=Path, required=True, help="the gate store (holds har/<site>/batchN/rustkit.har.gz)")
    ap.add_argument("--run-dir", type=Path, required=True, help="runs/batchN in the gate store")
    ap.add_argument("sites", nargs="+")
    a = ap.parse_args(argv)
    all_ok = True
    for site in a.sites:
        d = a.run_dir / "replay" / site
        if not d.is_dir():
            print("%s: no replay directory %s" % (site, d))
            return 2
        har_path = a.store / "har" / site / a.run_dir.name / "rustkit.har.gz"
        har = json.load(gzip.open(har_path, "rt", encoding="utf-8", errors="replace")) if har_path.exists() else None
        logs = {}
        for arm in sorted(p for p in d.iterdir() if p.is_dir()):
            log = arm / "requests.jsonl"
            if not log.exists():
                print("%s: %s has no requests.jsonl" % (site, arm.name))
                return 2
            logs[arm.name] = [json.loads(line) for line in log.open(encoding="utf-8")]
        volatile = volatile_params([v for k, v in logs.items() if k.startswith("base")])
        arms = {k: rows_for_arm(v, har, volatile) for k, v in logs.items()}
        print("%s: %s%s" % (site, ", ".join("%s %d req (%d miss)" % (k, len(v), sum(1 for r in v if r[2] == "MISS"))
                                            for k, v in arms.items()), "" if har else " (no HAR: statuses unknown)"))
        if volatile:
            labels = volatile.labels()
            print("  values dropped (they differ between base runs): %s" % "; ".join(labels[:12])
                  + (" ... %d in all" % len(labels) if len(labels) > 12 else ""))
        ok, lines = judge(arms)
        print("\n".join(lines))
        all_ok = all_ok and ok
    same = same_binaries(a.run_dir / "bins")
    if same:
        print("NOTE byte-identical binaries (their arms are one build; a diff between them is run-to-run variance): " + "; ".join(same))
    print("REQUESTS WITHIN BASE VARIANCE ON EVERY ARM" if all_ok else "REQUESTS BEYOND BASE VARIANCE")
    return 0 if all_ok else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
