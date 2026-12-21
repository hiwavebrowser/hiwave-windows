"""Rulings: board, campaign and anim movers judged and accepted on GitHub, kept outside the batch file.

Keyed to the batch config's digest so a recut never inherits them; format and rules in docs/GATES.md (Rulings).
"""
from __future__ import annotations

import re
import tomllib
from dataclasses import dataclass
from pathlib import Path

# What a ruling may clear, per stage: pixel / layout moves and anim judge lines only, never a correctness loss.
KINDS = {"board": ("frame", "layout"), "campaign": ("diff",), "anim": ("judge",)}
KEYS = {"stage", "key", "kind", "reason", "by"}
BY = re.compile(r"^https://github\.com/[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+/(pull|issues)/[0-9]+"
                r"(#(issuecomment-[0-9]+|pullrequestreview-[0-9]+|discussion_r[0-9]+))?$")


class RulingsError(ValueError):
    pass


@dataclass(frozen=True)
class Ruling:
    stage: str
    key: str
    kind: str
    reason: str
    by: str


def path_for(store_root: Path, run_dir: Path, number: int) -> Path:
    """The run dir's own rulings file when it exists, else the batch's."""
    d = Path(store_root) / "rulings"
    own = d / ("%s.toml" % Path(run_dir).name)
    return own if own.exists() else d / ("batch%d.toml" % number)


def parse(text: str, digest: str, where: str = "rulings") -> list[Ruling]:
    try:
        d = tomllib.loads(text)
    except tomllib.TOMLDecodeError as e:
        raise RulingsError("%s: not TOML: %s" % (where, e)) from None
    extra = sorted(set(d) - {"ruling", "fingerprint"})
    if extra:
        raise RulingsError("%s: unknown top-level key(s) %s (only fingerprint and [[ruling]])" % (where, ", ".join(extra)))
    if d.get("fingerprint") != digest:
        raise RulingsError("%s: fingerprint %r is not this run's batch config %s (a recut does not inherit rulings)"
                           % (where, d.get("fingerprint"), digest))
    items = d.get("ruling", [])
    if not isinstance(items, list):
        raise RulingsError("%s: `ruling` must be an array of tables ([[ruling]])" % where)
    out, seen = [], set()
    for i, r in enumerate(items):
        w = "%s ruling[%d]" % (where, i)
        if not isinstance(r, dict):
            raise RulingsError("%s: must be a table {stage, key, kind, reason, by}" % w)
        bad = sorted(set(r) - KEYS)
        if bad:
            raise RulingsError("%s: unknown key(s) %s (only %s)" % (w, ", ".join(bad), ", ".join(sorted(KEYS))))
        vals = {}
        for k in ("stage", "key", "kind", "reason", "by"):
            v = r.get(k)
            if not isinstance(v, str) or not v.strip():
                raise RulingsError("%s: `%s` must be a non-empty string" % (w, k))
            vals[k] = v.strip()
        if vals["stage"] not in KINDS:
            raise RulingsError("%s: stage must be one of %s" % (w, ", ".join(KINDS)))
        if vals["kind"] not in KINDS[vals["stage"]]:
            raise RulingsError("%s: a %s ruling's kind must be one of %s" % (w, vals["stage"], ", ".join(KINDS[vals["stage"]])))
        if not BY.match(vals["by"]):
            raise RulingsError("%s: `by` must be the judgement's GitHub PR, review or comment URL" % w)
        if (vals["stage"], vals["key"]) in seen:
            raise RulingsError("%s: %s %s is ruled twice" % (w, vals["stage"], vals["key"]))
        seen.add((vals["stage"], vals["key"]))
        out.append(Ruling(**vals))
    return out


def load(path: Path, digest: str) -> list[Ruling]:
    """The file's rulings; [] when there is no file. Malformed or another config's: RulingsError (the stage goes red)."""
    p = Path(path)
    return parse(p.read_text(encoding="utf-8"), digest, str(p)) if p.exists() else []


def find(rulings: list[Ruling], stage: str, key: str) -> Ruling | None:
    return next((r for r in rulings if r.stage == stage and r.key == key), None)


def unused(rulings: list[Ruling], stage: str, used: set[str]) -> list[Ruling]:
    return [r for r in rulings if r.stage == stage and r.key not in used]
