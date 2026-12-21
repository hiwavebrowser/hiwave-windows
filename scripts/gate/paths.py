#!/usr/bin/env python3
"""paths.toml: which checks a change can affect, from the paths it changes (docs/GATES.md, Path-to-stage map).

    paths.py plan <base> <head> [--repo DIR] [--metadata FILE]   the plan as JSON
    paths.py plan --files a b c [--metadata FILE]                the same for a list of paths

--metadata: `cargo metadata --format-version 1 --no-deps` output; without it the suites name crates only.
"""
from __future__ import annotations

import argparse
import ast
import fnmatch
import json
import subprocess
import sys
import tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parent
MAP = HERE / "paths.toml"
ALL = ("suites", "startup", "realwindow", "board", "campaign", "wpt", "test262", "js_suites", "rs_pair_replay")
KNOWN = ("ci",) + ALL
SMOKE = ("suites", "startup", "realwindow")   # what the pre-merge smoke runs; the rest is the tip gate's
UNMAPPED = "(no rule: every stage, whole workspace)"


class MapError(ValueError):
    pass


def stages_constants(path: Path = HERE / "stages.py") -> dict:
    """RW_FULL_PATHS / RW_FULL_NAMES as stages.py defines them, read without importing it."""
    out = {}
    for node in ast.parse(path.read_text(encoding="utf-8")).body:
        if isinstance(node, ast.Assign) and len(node.targets) == 1 and isinstance(node.targets[0], ast.Name):
            if node.targets[0].id in ("RW_FULL_PATHS", "RW_FULL_NAMES"):
                out[node.targets[0].id] = tuple(ast.literal_eval(node.value))
    return out


def load(path: Path = MAP) -> dict:
    d = tomllib.loads(Path(path).read_text(encoding="utf-8"))
    consts = None
    for i, r in enumerate(d.get("rule", [])):
        if r.get("match_from"):
            consts = consts or stages_constants()
            missing = [n for n in r["match_from"] if n not in consts]
            if missing:
                raise MapError("rule[%d] %s: stages.py has no %s" % (i, r.get("name", ""), missing))
            r["_prefixes"] = consts.get("RW_FULL_PATHS", ())
            r["_names"] = consts.get("RW_FULL_NAMES", ())
        if not (r.get("match") or r.get("match_from")) or not r.get("stages"):
            raise MapError("rule[%d] %s: needs match (or match_from) and stages" % (i, r.get("name", "")))
        bad = [s for s in r["stages"] if s not in KNOWN]
        if bad:
            raise MapError("rule[%d] %s: unknown stage(s) %s" % (i, r.get("name", ""), bad))
    return d


def matches(pattern: str, path: str) -> bool:
    return path.startswith(pattern) if pattern.endswith("/") else fnmatch.fnmatchcase(path, pattern)


def rule_hits(r: dict, path: str) -> bool:
    if "_prefixes" in r:   # stages.rw_full_paths' own test: a prefix, or a file name anywhere
        if any(path == p or path.startswith(p) for p in r["_prefixes"]) or path.rsplit("/", 1)[-1] in r["_names"]:
            return True
    return any(matches(p, path) for p in r.get("match", []))


def stages_of(path: str, m: dict) -> tuple[set, list[str], bool]:
    """(stages, rule names, whole workspace) for one path. Exclusive rules win, then named ones, then a fallback;
    no rule at all is every stage and the whole workspace (fail closed)."""
    hit = [r for r in m.get("rule", []) if rule_hits(r, path)]
    always = [r for r in hit if r.get("always")]   # e.g. RW_FULL_PATHS: no other rule may drop it
    hit = [r for r in hit if not r.get("always")]
    for keep in (lambda r: r.get("exclusive"), lambda r: not r.get("fallback")):
        if any(keep(r) for r in hit):
            hit = [r for r in hit if keep(r)]
            break
    if always and all(r.get("fallback") for r in hit):
        hit = []
    hit += always
    if not hit:
        return set(ALL), [UNMAPPED], True
    return {s for r in hit for s in r["stages"]}, [r.get("name", "?") for r in hit], any(r.get("workspace") for r in hit)


def crate_of(path: str, repo: Path) -> str | None:
    """The package a path belongs to: the nearest Cargo.toml with a [package] above it, or None."""
    d = (repo / path).parent
    while d != repo and repo in d.parents:
        try:
            return tomllib.loads((d / "Cargo.toml").read_text(encoding="utf-8"))["package"]["name"]
        except (OSError, KeyError, tomllib.TOMLDecodeError):
            d = d.parent
    return None


def reverse_deps(crates: set, metadata: dict | None) -> set:
    """crates plus every workspace member that depends on one of them, transitively (path dependencies)."""
    if not metadata:
        return set(crates)
    members = set(metadata.get("workspace_members", []))
    pkgs = [p for p in metadata.get("packages", []) if p.get("id") in members] or metadata.get("packages", [])
    users = {}
    for p in pkgs:
        for dep in p.get("dependencies", []):
            if dep.get("path"):
                users.setdefault(dep["name"], set()).add(p["name"])
    out, todo = set(crates), list(crates)
    while todo:
        for u in users.get(todo.pop(), ()):
            if u not in out:
                out.add(u)
                todo.append(u)
    return out


def suite_cmds(crates: set, m: dict, metadata: dict | None) -> list[dict]:
    """[{crate, args, window_args}]: every test target of each crate (lib, bins, integration tests); targets that
    open a window (`window_tests` in paths.toml) go in window_args for the serial phase."""
    targets = {p["name"]: p.get("targets", []) for p in (metadata or {}).get("packages", [])}
    out = []
    for crate in sorted(crates):
        conf = (m.get("crate") or {}).get(crate, {})
        feats = " --features " + ",".join(conf["features"]) if conf.get("features") else ""
        base = "test -p %s%s" % (crate, feats)
        ts = targets.get(crate)
        if ts is None:
            out.append({"crate": crate, "args": base, "window_args": None})
            continue
        kinds = {k for t in ts for k in t.get("kind", [])}
        win = conf.get("window_tests")
        tests = sorted(t["name"] for t in ts if "test" in t.get("kind", []))
        lane_t = [t for t in tests if not (win and fnmatch.fnmatchcase(t, win))]
        win_t = [t for t in tests if t not in lane_t]
        lane = (["--lib"] if kinds & {"lib", "rlib", "cdylib", "staticlib", "proc-macro"} else []) + \
               (["--bins"] if "bin" in kinds else []) + ["--test %s" % t for t in lane_t]
        out.append({"crate": crate, "args": base + " " + " ".join(lane) if lane else None, "shards": conf.get("shards", 1),
                    "window_args": base + " " + " ".join("--test %s" % t for t in win_t) if win_t else None})
    return [s for s in out if s["args"] or s["window_args"]]


def plan(files: list[str], repo: Path, m: dict | None = None, metadata: dict | None = None) -> dict:
    m = m or load()
    stages, why, touched, workspace = set(), {}, set(), False
    for f in files:
        st, names, ws = stages_of(f, m)
        if any(r.get("crate_suites") for r in m.get("rule", []) if r.get("name") in names) and crate_of(f, repo):
            st = st | {"suites"}
        stages |= st
        why[f] = names
        workspace |= ws
        own = {c for r in m.get("rule", []) if r.get("name") in names for c in r.get("crates", [])}
        if own:   # a rule's own `crates`: code tested through the crates that use it (vendored, fixtures)
            touched |= own
        elif "suites" in st and crate_of(f, repo):
            touched.add(crate_of(f, repo))
    if workspace and metadata:
        members = set(metadata.get("workspace_members", []))
        touched = {p["name"] for p in metadata.get("packages", []) if p.get("id") in members or not members}
    crates = reverse_deps(touched, metadata) if "suites" in stages else set()
    return {"files": len(files), "stages": sorted(stages), "smoke": [s for s in SMOKE if s in stages],
            "tip_gate": sorted(s for s in stages if s not in SMOKE and s != "ci"), "workspace": workspace,
            "touched": sorted(touched), "suites": suite_cmds(crates, m, metadata), "why": why}


def changed(repo: Path, base: str, head: str) -> list[str]:
    r = subprocess.run(["git", "-C", str(repo), "diff", "--name-only", "%s...%s" % (base, head)],
                       capture_output=True, text=True, check=True, encoding="utf-8")
    return [l for l in r.stdout.splitlines() if l.strip()]


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("plan")
    p.add_argument("base", nargs="?")
    p.add_argument("head", nargs="?")
    p.add_argument("--repo", default=str(HERE.parents[1]))
    p.add_argument("--files", nargs="+")
    p.add_argument("--metadata")
    a = ap.parse_args(argv)
    repo = Path(a.repo)
    files = a.files if a.files else changed(repo, a.base, a.head)
    md = json.loads(Path(a.metadata).read_text(encoding="utf-8")) if a.metadata else None
    print(json.dumps(plan(files, repo, metadata=md), indent=1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
