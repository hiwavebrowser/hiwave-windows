"""Known failures of a run, per OS, as one JSON file seats on other machines diff against.

    {"os": "macos", "batch": 145, "candidate": "<sha>", "tree": "<sha>",
     "cargo": {"failed": [...], "ignored": [...]},            test paths from every cargo test log of the run
     "test262": {"runs": N, "pass": N, "not_passing": [...]}, "<file>\t<mode>" ids of the head runner
     "wpt": {"not_pass": {"<case id>": "<status>"}},
     "realwindow": {"failed": [...]}}

Written to <run>/known-failures.json and to the store's known-failures/<os>/batch<N>.json + latest.json.
`diff(a, b)` lists what is only in a and only in b for each section.
"""
from __future__ import annotations

import json
from pathlib import Path

import parse


def collect(run_dir: Path, osn: str, batch: int, candidate: str, tree: str) -> dict:
    run_dir = Path(run_dir)
    failed, ignored = set(), set()
    for log in sorted((run_dir / "logs").glob("*.log")):
        text = log.read_text(errors="replace", encoding="utf-8")
        if "test result:" not in text:
            continue
        failed.update(parse.failed_tests(text))
        ignored.update(parse.ignored_tests(text))
    out = {"os": osn, "batch": batch, "candidate": candidate, "tree": tree,
           "cargo": {"failed": sorted(failed), "ignored": sorted(ignored)}}
    t = run_dir / "t262-head.json"
    if t.exists():
        d = json.loads(t.read_text(encoding="utf-8"))
        out["test262"] = {"runs": len(d), "pass": sum(1 for v in d.values() if v[0] == "PASS"),
                          "not_passing": sorted(k for k, v in d.items() if v[0] != "PASS")}
    w = run_dir / "wpt.json"
    if w.exists():
        out["wpt"] = {"not_pass": {c["id"]: c["status"] for c in json.loads(w.read_text(encoding="utf-8"))["cases"] if c["status"] != "PASS"}}
    rw = sorted(run_dir.glob("rw*/result.json"))
    if rw:
        fails = set()
        for p in rw:
            try:
                d = json.loads(p.read_text(encoding="utf-8"))
            except ValueError:
                continue
            for c in d.get("assertions") or []:
                if c.get("status") == "FAIL":  # check id + assertion name (no detail: it can carry URLs)
                    fails.add("%s: %s%s" % (c.get("check"), c.get("name"), " (blocked by %s)" % c["blocked_by"] if c.get("blocked_by") else ""))
        out["realwindow"] = {"failed": sorted(fails)}
    return out


def publish(data: dict, run_dir: Path, store) -> list[Path]:
    text = json.dumps(data, indent=1, sort_keys=True) + "\n"
    paths = [Path(run_dir) / "known-failures.json", store.known_failures(data["batch"], data["os"]), store.known_failures(None, data["os"])]
    for p in paths:
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text, encoding="utf-8")
    return paths


def _items(d: dict) -> dict[str, set]:
    out = {}
    for sec, v in d.items():
        if not isinstance(v, dict):
            continue
        for k, x in v.items():
            if isinstance(x, list):
                out["%s.%s" % (sec, k)] = set(map(str, x))
            elif isinstance(x, dict):
                out["%s.%s" % (sec, k)] = {"%s=%s" % kv for kv in x.items()}
    return out


def diff(a: dict, b: dict) -> list[str]:
    ia, ib = _items(a), _items(b)
    lines = []
    for key in sorted(set(ia) | set(ib)):
        only_a, only_b = sorted(ia.get(key, set()) - ib.get(key, set())), sorted(ib.get(key, set()) - ia.get(key, set()))
        if only_a or only_b:
            lines.append("%s: only in %s %d, only in %s %d" % (key, a.get("os", "a"), len(only_a), b.get("os", "b"), len(only_b)))
            lines += ["  - %s" % x for x in only_a[:200]] + ["  + %s" % x for x in only_b[:200]]
    return lines
