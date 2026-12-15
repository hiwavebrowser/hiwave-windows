"""test262 for the gate: run the pinned suite through one runner binary, and compare base vs head.

    t262.py run <runner> <out.json> [jobs]
        every run's status through the repo's own driver (scripts/test262.py: list_tests, run_chunk,
        its per-process memory cap, chunk restart after a crash). No build, sync or expectations rewrite.
    t262.py cmp <base.json> <head.json> <base runner> <head runner>
        newly passing / newly failing runs; each new failure is rerun alone twice on each runner and
        stands only when the head fails both and the base passes both; then the head against the head
        tree's trench/test262/expectations.txt. Exit 1 when a new failure stands or the head is off its
        expectations (a failure not listed, or a listed run that passes).
"""
import concurrent.futures
import json
import os
import pathlib
import sys
import time

# The batch checkout (the gate runs this with cwd = the batch worktree): its vendored suite, its driver and the head
# tree's expectations. The tool's own checkout may have no third_party/test262 (batch 148 ran 0 files from it).
REPO = pathlib.Path.cwd() if (pathlib.Path.cwd() / "scripts" / "test262.py").is_file() else pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "scripts"))
import test262 as t  # noqa: E402


def run(binary, out, jobs=6):
    print("t262 repo %s (suite %s)" % (REPO, t.SUITE))
    jobs = t.jobs_within_budget(int(jobs), t.DEFAULT_MEM_MB, t.DEFAULT_TOTAL_MEM_MB)
    files = t.list_tests("test")
    if not files:
        print("t262: no test files under %s (is third_party/test262 checked out at trench/test262/PIN?)" % (t.SUITE / "test"))
        return 2
    chunks = [files[i:i + t.CHUNK] for i in range(0, len(files), t.CHUNK)]
    t0, results = time.time(), {}
    with concurrent.futures.ThreadPoolExecutor(max_workers=jobs) as pool:
        for part in pool.map(lambda c: t.run_chunk(pathlib.Path(binary), c, 10000, t.DEFAULT_MEM_MB), chunks):
            results.update(part)
    pathlib.Path(out).write_text(json.dumps({"%s\t%s" % k: v for k, v in sorted(results.items())}), encoding="utf-8")
    st = {}
    for s, _ in results.values():
        st[s] = st.get(s, 0) + 1
    print("t262 %s: files %d runs %d pass %d (%.2f%%) statuses %s jobs %d wall %ds" % (
        pathlib.Path(binary).name, len(files), len(results), st.get("PASS", 0), 100.0 * st.get("PASS", 0) / max(1, len(results)),
        json.dumps(st, sort_keys=True), jobs, time.time() - t0))
    return 0


def load(p):
    return {tuple(k.split("\t")): v for k, v in json.loads(pathlib.Path(p).read_text(encoding="utf-8")).items()}


def progressions(path: str) -> set:
    """{(test path, mode)} from a progressions file; mode "*" when a line names no mode."""
    out = set()
    if not path:
        return out
    for line in pathlib.Path(path).read_text(encoding="utf-8").splitlines():
        line = line.split("#", 1)[0].strip()
        if line:
            parts = line.split()
            out.add((parts[0], parts[1].strip("[]") if len(parts) > 1 else "*"))
    return out


def cmp(base_json, head_json, base_bin, head_bin):
    print("t262 repo %s (expectations %s)" % (REPO, REPO / "trench" / "test262" / "expectations.txt"))
    a, b = load(base_json), load(head_json)
    P = lambda d: sum(1 for v in d.values() if v[0] == "PASS")
    print("base: runs %d pass %d" % (len(a), P(a)))
    print("head: runs %d pass %d  delta %+d" % (len(b), P(b), P(b) - P(a)))
    gain = sorted(k for k in b if b[k][0] == "PASS" and a.get(k, ("ABSENT",))[0] != "PASS")
    lost = sorted(k for k in a if a[k][0] == "PASS" and b.get(k, ("ABSENT",))[0] != "PASS")
    print("newly passing: %d" % len(gain))
    for k in gain:
        print("  GAIN %s [%s]" % k)
    print("newly failing (first run): %d" % len(lost))
    stand = 0
    # A failure the head's expectations.txt lists is declared, not new: a member that deliberately follows
    # V8/Chrome over a test262 assertion adds the FAIL line in the same PR (e.g. #1681, RegExp compile on a
    # subclass instance). Read the head tree's list here; the stale/unlisted checks below use the same list.
    exp = t.read_list(REPO / "trench" / "test262" / "expectations.txt")
    for f in sorted({k[0] for k in lost}):
        hr = [t.run_chunk(pathlib.Path(head_bin), [f], 10000, t.DEFAULT_MEM_MB) for _ in range(2)]
        br = [t.run_chunk(pathlib.Path(base_bin), [f], 10000, t.DEFAULT_MEM_MB) for _ in range(2)]
        for k in [k for k in lost if k[0] == f]:
            h = [r.get(k, ("ABSENT", ""))[0] for r in hr]
            s = [r.get(k, ("ABSENT", ""))[0] for r in br]
            real = all(x != "PASS" for x in h) and all(x == "PASS" for x in s)
            declared = real and k in exp
            stand += real and not declared
            print("  %s %s [%s]: reruns head %s base %s" % (
                "DECLARED (listed in head expectations)" if declared else "NEW FAILURE" if real else "not reproduced",
                f, k[1], h, s))
    notp = {k for k, v in b.items() if v[0] != "PASS"}
    reg = sorted(k for k in notp if k not in exp)
    stale = sorted(k for k in exp if b.get(k, ("PASS",))[0] == "PASS")
    # A member's declared progression: listed runs it makes pass are not a red. GATE_T262_PROGRESSIONS names a
    # file of "<test path> [mode]" lines (no mode: both modes); the gate seat writes it into the run dir when a
    # coordinator approves the progression, and the expectations line is removed in a follow-up PR.
    allowed = progressions(os.environ.get("GATE_T262_PROGRESSIONS", ""))
    progressed = [k for k in stale if k in allowed or (k[0], "*") in allowed]
    stale = [k for k in stale if k not in progressed]
    print("head vs expectations.txt (%d listed): not passing and not listed %d; listed but passing %d" % (len(exp), len(reg), len(stale)))
    for k in reg[:40]:
        print("  UNLISTED FAIL %s [%s]" % k)
    for k in stale[:40]:
        print("  STALE LISTING %s [%s]" % k)
    for k in progressed:
        print("  PROGRESSION (allowed) %s [%s]: listed as failing, passes now" % k)
    print("T262 %s: new failures standing %d" % ("OK" if not stand and not reg and not stale else "RED", stand))
    return 1 if stand or reg or stale else 0


if __name__ == "__main__":
    cmd, *rest = sys.argv[1:]
    sys.exit(run(*rest) if cmd == "run" else cmp(*rest))
