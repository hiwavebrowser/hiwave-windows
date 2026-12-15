"""Pure readers of gate outputs (cargo test logs, pytest logs, A/B and WPT tables). No side effects:
everything here is unit-tested in scripts/tests/test_gate_tool.py."""
from __future__ import annotations

import re

# cargo's libtest prints `N passed; M failed; K ignored; ...`; a custom harness (`harness = false`) may stop
# after `M failed` (GATE-PARSER-SHORT-SUMMARY): its ignored count is then 0.
RESULT = re.compile(r"^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed(?:; (\d+) ignored|$|[;,.\s])")


def passed(text: str) -> int:
    """Sum of `N passed` over the `test result: ok.` lines (a FAILED result counts nothing)."""
    return sum(int(m.group(2)) for m in map(RESULT.match, text.splitlines()) if m and m.group(1) == "ok")


def results(text: str) -> list[tuple[str, int, int, int]]:
    return [(m.group(1), int(m.group(2)), int(m.group(3)), int(m.group(4) or 0))
            for m in map(RESULT.match, text.splitlines()) if m]


def failed_tests(text: str) -> list[str]:
    return sorted({l[5:-len(" ... FAILED")] for l in text.splitlines() if l.startswith("test ") and l.endswith(" ... FAILED")})


def ignored_tests(text: str) -> list[str]:
    return sorted({l[5:-len(" ... ignored")] for l in text.splitlines() if l.startswith("test ") and l.endswith(" ... ignored")})


def named_ok(text: str, name: str) -> bool:
    """`name` passed: its `test <path>name ... ok` line, or (when another test's output landed between the
    name and its verdict) the name's `... ` line followed within 3 lines by a line that is exactly `ok`.
    Any `name ... FAILED` is never ok."""
    lines = text.splitlines()
    ok = False
    for i, l in enumerate(lines):
        if not l.startswith("test ") or " ..." not in l:
            continue
        path, _, verdict = l[5:].partition(" ...")
        if path != name and not path.endswith("::" + name):
            continue
        verdict = verdict.strip()
        if verdict == "FAILED":
            return False
        if verdict == "ok" or (verdict == "" and any(x.strip() == "ok" for x in lines[i + 1:i + 4])):
            ok = True
    return ok


def pytest_named_ok(text: str, name: str) -> bool:
    return any(("::" + name + " PASSED") in l for l in text.splitlines())


def pytest_summary(text: str) -> tuple[int, int]:
    """(passed, failed+errors) from pytest's last summary line: `===== 5 passed in 0.2s =====` (-v) or
    `670 passed, 13 skipped in 58.04s` (-q, no rule)."""
    p = f = 0
    for l in text.splitlines():
        body = l.strip("= ")
        if re.match(r"^\d+ (passed|failed|errors?|skipped|deselected|xfailed|xpassed|warnings?)\b.* in [\d.]+s", body) and \
                (" passed" in l or " failed" in l or " error" in l or body.startswith(("passed", "failed"))):
            p = int(m.group(1)) if (m := re.search(r"(\d+) passed", l)) else 0
            f = sum(int(x) for x in re.findall(r"(\d+) (?:failed|errors?)", l))
    return p, f


# ---- A/B table (one line per site, arms A,B,A,B)

AB_LINE = re.compile(r"(\S+)\s+within A (\S+)%\s+within B (\S+)%\s+across (\S+)% (\S+)% (\S+)% (\S+)%\s+failed: (\d+)")


AB_NOT_COMPARABLE = re.compile(r"(\S+)\s+NOT COMPARABLE \((.*?)\)(?:\s+CANDIDATE-ONLY CUT.*)?\s*$")


def ab_not_comparable(text: str) -> list[tuple[str, str]]:
    """[(site, reason)] for the A/B lines a cut-short settle made NOT COMPARABLE (BOARD-CUTSHORT): never rows,
    never movers."""
    return [m.groups() for m in map(AB_NOT_COMPARABLE.match, text.splitlines()) if m]


def _ab_sites_with(text: str, marker: str) -> list[str]:
    return [l.split()[0] for l in text.splitlines() if marker in l and l.split()]


def ab_retried(text: str) -> list[str]:
    """Sites whose A/B line comes from a pinned retry after a cut settle (BOARD-CUTSHORT)."""
    return [s for s in _ab_sites_with(text, "retried on the pinned clock")
            + _ab_sites_with(text, "first pass also cut") if s]


def ab_cand_only(text: str) -> list[str]:
    """Sites whose cut settles were the candidate's alone, in either pass: a possible slowdown (R2 on #1871)."""
    return _ab_sites_with(text, "CANDIDATE-ONLY CUT")


def ab_rows(text: str) -> list[dict]:
    rows = []
    for line in text.splitlines():
        m = AB_LINE.match(line)
        if not m:
            continue
        site, wa, wb, *ac, failed = m.groups()
        try:
            wa, wb, ac = float(wa), float(wb), [float(x) for x in ac]
        except ValueError:
            rows.append({"site": site, "scored": False, "failed": int(failed)})
            continue
        rows.append({"site": site, "scored": True, "within_a": wa, "within_b": wb, "across": ac, "failed": int(failed),
                     # a real mover: both arms stable and all four across-arm pairs apart (BATCH-METHOD)
                     "mover": wa <= 0.01 and wb <= 0.01 and min(ac) > 0.05})
    return rows


# ---- WPT last-run.json, base -> head

def wpt_gate(base: dict, head: dict, tol: float = 0.0005, accepted=()) -> dict:
    """WPT base vs head. `accepted` (config.AcceptedMove) lists moves away an owner accepted for this batch: an away
    whose case, from and to all match one (within `tol`) goes to "accepted" (with the link as a sixth field) and
    does not count as bad. A lost PASS is never accepted."""
    a = {c["id"]: c for c in base["cases"]}
    b = {c["id"]: c for c in head["cases"]}
    out = {"cases": len(b), "missing": sorted(set(a) - set(b)), "new": sorted(set(b) - set(a)), "toward": [], "away": [],
           "accepted": []}
    acc = {m.case: m for m in accepted}
    for k in sorted(set(a) & set(b)):
        sa, sb, da, db = a[k]["status"], b[k]["status"], a[k].get("diff_pct"), b[k].get("diff_pct")
        if sa == sb and (da == db or (da is not None and db is not None and abs(db - da) < tol)):
            continue
        worse = (sa == "PASS" and sb != "PASS") or (da is not None and db is not None and db - da >= tol) or (da is not None and db is None)
        m = acc.get(k)
        if worse and m and sa == sb and da is not None and db is not None \
                and abs(da - m.from_pct) < tol and abs(db - m.to_pct) < tol:
            out["accepted"].append((k, sa, sb, da, db, m.link))
            continue
        (out["away"] if worse else out["toward"]).append((k, sa, sb, da, db))
    out["bad"] = len(out["away"]) + (1 if out["missing"] or out["new"] else 0)
    return out
