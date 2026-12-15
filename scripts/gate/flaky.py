"""Known-flake reruns: a cargo suite that fails only on tests from scripts/gate/known-flaky.txt reruns
each of them ONCE by exact name. All pass: the suite is green and a NOTE names the flake and its row.
Any fails again, or any failure is not on the list: RED, as before.

Every entry names a row (`^[A-Z][A-Z0-9.-]+$`, e.g. FLK-FST); an entry without one is refused, so a bare
test name cannot buy a rerun. Each recovery is appended to the gate store (flaky-recoveries.jsonl: batch,
test, row). A listed test recovered in RECUR_K of the last RECUR_N batches is RED ("flaky has become
failing: fix the row"), whatever its rerun says: a test that fails every time in the suite but passes
alone must not hide behind isolated reruns.

A recovered suite leaves <log>.flaky.json beside its log ({"recovered": [...]}) so the counts stage adds
the rerun passes to the FAILED line's passes (count_passed); the original log is kept as it was. The
sidecar is cleared before the suite runs, so a resumed run never counts an earlier attempt's recovery.
"""
from __future__ import annotations

import json
import re
import time
from pathlib import Path

import parse

LIST = Path(__file__).resolve().parent / "known-flaky.txt"
ANY_RESULT = re.compile(r"^test result: (?:ok|FAILED)\. (\d+) passed;")
ROW = re.compile(r"^[A-Z][A-Z0-9.-]+$")
RECUR_K, RECUR_N = 3, 5
# cargo flags that take a value: the word after one is not a test-name filter
VALUE_FLAGS = {"-p", "--package", "--features", "-F", "--bin", "--test", "--example", "--bench", "-j", "--jobs",
               "--target", "--target-dir", "--profile", "--manifest-path", "--color", "--message-format"}


class FlakyListError(ValueError):
    pass


def load(path: Path = LIST) -> dict:
    """{test path: row} from the list (blank lines and # comments skipped). An entry without a row id is
    refused (FlakyListError), so the list cannot grow by a bare test name."""
    out = {}
    try:
        lines = Path(path).read_text(encoding="utf-8").splitlines()
    except OSError:
        return out
    for i, line in enumerate(lines, 1):
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        name, *rest = line.split()
        if len(rest) != 1 or not ROW.match(rest[0]):
            raise FlakyListError("%s:%d: `%s` needs exactly one row id (like FLK-FST) after the test" % (path, i, line))
        out[name] = rest[0]
    return out


def flags_only(args: str) -> str:
    """The cargo args before `--`, without positional test-name filters (r1's `computed_read_tests::r1_cases`)."""
    words, keep, take = args.split(" -- ")[0].split(), [], False
    for w in words:
        if take or w.startswith("-") or w == "test" or not keep:
            keep.append(w)
            take = w in VALUE_FLAGS
        else:
            take = False  # a positional filter: dropped
    return " ".join(w for w in keep if w != "--")


def _sidecar(ctx, name: str) -> Path | None:
    d = getattr(ctx, "dir", None)
    return Path(d) / "logs" / (name + ".flaky.json") if d is not None else None


def clear(ctx, name: str):
    """Before the suite runs: drop an earlier attempt's recovery record (a resumed run reuses its run dir)."""
    side = _sidecar(ctx, name)
    if side is not None:
        side.unlink(missing_ok=True)


def _recoveries_path(ctx) -> Path | None:
    store = getattr(ctx, "store", None)
    root = getattr(store, "root", None)
    return Path(root) / "flaky-recoveries.jsonl" if root is not None else None


def record_and_check(ctx, test: str, row: str) -> tuple[int, list]:
    """Append this batch's recovery of `test`; return (how many of the last RECUR_N batches recovered it, those batches)."""
    p = _recoveries_path(ctx)
    batch = getattr(getattr(ctx, "batch", None), "number", None)
    if p is None or batch is None:
        return 1, [batch]
    p.parent.mkdir(parents=True, exist_ok=True)
    with open(p, "a", encoding="utf-8") as f:
        f.write(json.dumps({"batch": batch, "test": test, "row": row, "ts": time.strftime("%Y-%m-%dT%H:%M:%S")}) + "\n")
    seen = set()
    for line in p.read_text(encoding="utf-8").splitlines():
        try:
            r = json.loads(line)
        except ValueError:
            continue
        if r.get("test") == test and isinstance(r.get("batch"), int) and batch - RECUR_N < r["batch"] <= batch:
            seen.add(r["batch"])
    return len(seen), sorted(seen)


def rerun(ctx, name: str, args: str, known: dict | None = None, timeout_s: int = 1800) -> bool:
    """After `ctx.cargo(name, args)` failed: rerun its failures once if every one is a known flake."""
    known = load() if known is None else known
    clear(ctx, name)
    failed = parse.failed_tests(ctx.logtext(name))
    if not failed:
        return False  # a build error or a crash: nothing to rerun
    unknown = [t for t in failed if t not in known]
    if unknown:
        ctx.note("%s: failures not on the known-flaky list: %s" % (name, unknown[:10]))
        return False
    base = flags_only(args)
    for i, t in enumerate(failed):
        log = "%s-rerun%d" % (name, i)
        rc = ctx.cargo(log, "%s -- --exact %s" % (base, t), timeout_s=timeout_s)
        if rc or not parse.named_ok(ctx.logtext(log), t):
            ctx.log("RED %s: known flake %s (%s) failed again on its one rerun" % (name, t, known[t]))
            return False
        n, batches = record_and_check(ctx, t, known[t])
        if n >= RECUR_K:
            ctx.log("RED %s: known flake %s (%s) needed its rerun in %d of the last %d batches %s: flaky has become failing, fix the row"
                    % (name, t, known[t], n, RECUR_N, batches))
            return False
        ctx.log("NOTE %s: known flake %s (%s) failed once and passed on its one rerun (%d of the last %d batches)"
                % (name, t, known[t], n, RECUR_N))
    _sidecar(ctx, name).write_text(json.dumps({"recovered": failed}) + "\n", encoding="utf-8")
    return True


def count_passed(ctx, name: str) -> int:
    """`test result: ok.` passes, or for a suite recovered by rerun: every result line's passes + the reruns."""
    text = ctx.logtext(name)
    side = _sidecar(ctx, name)
    if side is None or not side.exists():
        return parse.passed(text)
    recovered = json.loads(side.read_text(encoding="utf-8")).get("recovered", [])
    return sum(int(m.group(1)) for m in map(ANY_RESULT.match, text.splitlines()) if m) + len(recovered)
