"""The gate's stages, in order. Each is `fn(ctx) -> bool` (False = red, the run stops).

light tier: merge (gate 0 + test builds + a capture bin after each member), the members' named tests,
            every crate's suite, the app once (x3 in the nightly), script and tool tests, the release / test-hooks /
            parity-capture builds, the count floors, the parity campaign (base once, head x3).
full tier:  light, then the chrome board, the 19-site A/B, the animation leg, WPT Tier-1, test262 and the
            real window: SMOKE, or the full set when the batch touches app or event-loop code (rw_set "auto").

What may move: a capture that changes between base and head is attributed to a member with the
per-merge capture bins (bins/pc-after<pr>). A change at a member whose config says `movers = "none"`
is RED; one at a `toward-chrome` member is logged as `NOTE-JUDGE` (the alarm stops on it) for a by-hand
judgement against Chrome for Testing 148, and the run goes on.
"""
from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path

import flaky
import numeq
import parse
import rulings

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import capture_settle  # noqa: E402
import replayset  # noqa: E402
from runner import disk_free_gb, hid_idle_s, load1, prune_target

GATE0 = Path("scripts/gate0/warnings.py")
SUITES = [  # name, cargo args, timeout s
    ("headless", "test -p rustkit-engine --features headless --lib -- --skip computed_read_tests::r1_cases", 5400),
    ("r1", "test -p rustkit-engine --features headless --lib computed_read_tests::r1_cases", 1800),
    ("enginelib", "test -p rustkit-engine --lib", 5400),
    ("bindings", "test -p rustkit-bindings", 1800),
    ("js", "test -p rustkit-js", 1800),
    ("layout", "test -p rustkit-layout", 1800),
    ("net", "test -p rustkit-net", 1800),
    ("css", "test -p rustkit-css", 1800),
    ("cssparser", "test -p rustkit-cssparser", 1800),
    ("text", "test -p rustkit-text", 1800),
    ("svg", "test -p rustkit-svg --lib", 1800),
    ("canvas", "test -p rustkit-canvas", 1800),
    ("renderer", "test -p rustkit-renderer", 1800),
    ("compositor", "test -p rustkit-compositor", 1800),
    ("shell", "test -p hiwave-shell", 1800),
    ("pcpar", "test -p parity-capture", 1800),
    ("http", "test -p rustkit-http --lib", 1800),           # TEST-CADENCE: ran only in Develop Compile, now compile-only
    ("image", "test -p rustkit-image --lib", 1800),         # TEST-CADENCE: was only in the batch-PR CI render-suites
    ("viewhost", "test -p rustkit-viewhost --lib", 1800),   # TEST-CADENCE: likewise
    # TEST-CADENCE (2026-12-17): the app crate once per batch; the x3 flake hunt runs in the nightly
    # (docs/diagnostics/2026-12-17/TEST-HARNESS-REVIEW.md).
    ("app1", "test -p hiwave-app --features rustkit", 1800),
]
FLOOR_LOGS = {"engine": ("headless", "r1"), "bindings": ("bindings",), "layout": ("layout",), "js": ("js",), "net": ("net",)}


def git(ctx, *args, check=True) -> str:
    r = subprocess.run(["git", "-C", str(ctx.wt), *args], capture_output=True, text=True, encoding="utf-8")
    if check and r.returncode:
        raise RuntimeError("git %s: %s" % (" ".join(args), r.stderr.strip()[:300]))
    return r.stdout.strip()


def sha1(p: Path) -> str:
    return hashlib.sha1(Path(p).read_bytes()).hexdigest()


# ------------------------------------------------------------------ merge + gate 0

def warn_check(ctx, tag: str, logs: list[str], baseline: str, want: int) -> bool:
    paths = [str(ctx.dir / "logs" / (l + ".log")) for l in logs]
    r = subprocess.run([sys.executable, str(GATE0), "check", baseline, *paths], cwd=str(ctx.wt), capture_output=True, text=True, encoding="utf-8")
    lst = subprocess.run([sys.executable, str(GATE0), "list", *paths], cwd=str(ctx.wt), capture_output=True, text=True, encoding="utf-8").stdout
    n = len([l for l in lst.splitlines() if l.strip()])
    ctx.note("gate 0 %s: %d warning keys (want %d); warnings.py check rc=%d: %s" % (tag, n, want, r.returncode,
                                                                                (r.stdout.splitlines() or [""])[0][:160]))
    if r.returncode:
        for l in r.stdout.splitlines()[1:20]:
            ctx.note("  " + l[:200])
    return warn_count_ok(r.returncode, n, want)


def warn_count_ok(rc: int, n: int, want: int) -> bool:
    """Gate 0 passes when warnings.py check finds no new key (rc 0) and the key count is at most `want`.
    The count may fall (a member fixes a warning; batch 179's #1678 removed an unused import, 42 -> 41)
    but never rise: a new key already fails the check, so `<=` cannot let one through. One batch-level
    `gate0_warnings` covers the base and every member, so `==` failed a batch whose member removed a warning."""
    return rc == 0 and n <= want


def gate0(ctx, tag: str) -> bool:
    e = ctx.cargo("g0e-" + tag, "check -p rustkit-engine --features headless")
    a = ctx.cargo("g0a-" + tag, "check -p hiwave-app --features rustkit")
    if e or a:
        ctx.log("G0 RED at %s: engine rc %d, app rc %d" % (tag, e, a))
        return False
    return warn_check(ctx, tag, ["g0e-" + tag, "g0a-" + tag], "scripts/gate0/baseline-engine-app.txt", ctx.batch.gate0_warnings)


def test_builds(ctx, tag: str, extra: list[str]) -> bool:
    ok = True
    for name, args in (("eng", "test --no-run -p rustkit-engine --lib"), ("engh", "test --no-run -p rustkit-engine --lib --features headless"),
                       ("bind", "test --no-run -p rustkit-bindings"), ("js", "test --no-run -p rustkit-js"),
                       *(("x-" + c, "test --no-run -p " + c) for c in extra)):
        rc = ctx.cargo("g0t-%s-%s" % (name, tag), args)
        nwarn = len(re.findall(r"^warning: (?!.*generated \d+ warning)", ctx.logtext("g0t-%s-%s" % (name, tag)), re.M))
        ctx.note("test build %s after %s: rc %d, warning lines %d" % (args, tag, rc, nwarn))
        ok = ok and rc == 0
    pin = ctx.batch.test_build_warnings
    if ok and pin is not None:
        n = len(re.findall(r"^warning: (?!.*generated \d+ warning)", ctx.logtext("g0t-engh-" + tag), re.M))
        if n != pin:
            ctx.note("engine headless test build warnings %d != pinned %d" % (n, pin))
            return False
    return ok


def pcbank(ctx, tag: str) -> bool:
    rc = ctx.cargo("pcbank-" + tag, "build --release -p parity-capture", timeout_s=3600)
    if rc:
        return False
    dst = ctx.dir / "bins" / ("pc-" + tag)
    shutil.copy2(ctx.wt / "target/release/parity-capture", dst)
    ctx.note("bin pc-%s at %s: sha1 %s" % (tag, git(ctx, "rev-parse", "--short", "HEAD"), sha1(dst)[:8]))
    return True


def gh_pr(n: int) -> dict:
    out = subprocess.run(["gh", "pr", "view", str(n), "-R", "hiwavebrowser/hiwave-macos", "--json", "headRefOid,labels,baseRefName"],
                         capture_output=True, text=True, encoding="utf-8")
    if out.returncode:
        raise RuntimeError("gh pr view %d: %s" % (n, out.stderr.strip()[:200]))
    d = json.loads(out.stdout)
    return {"head": d["headRefOid"], "labels": [l["name"] for l in d["labels"]], "base": d["baseRefName"]}


def conflicted_paths(merge_tree_out: str) -> list[str]:
    """The conflicted paths from `git merge-tree --write-tree` output (its `<mode> <oid> <stage>\t<path>` lines)."""
    paths = []
    for l in merge_tree_out.split("\n\n", 1)[0].splitlines()[1:]:
        if "\t" in l and (p := l.split("\t", 1)[1]) not in paths:
            paths.append(p)
    return paths


def resolved_tree(wt: Path, tree: str, resolve: dict) -> str:
    """`tree` (merge-tree's, with conflict markers) with each resolved path's blob replaced by its file's content."""
    import tempfile
    with tempfile.TemporaryDirectory() as d:
        env = {**os.environ, "GIT_INDEX_FILE": str(Path(d) / "index")}
        g = lambda *a: subprocess.run(["git", "-C", str(wt), *a], capture_output=True, text=True, env=env, check=True, encoding="utf-8").stdout.strip()
        g("read-tree", tree)
        for path, src in resolve.items():
            mode = (g("ls-files", "-s", "--", path).split() or ["100644"])[0]
            g("update-index", "--cacheinfo", "%s,%s,%s" % (mode, g("hash-object", "-w", str(src)), path))
        return g("write-tree")


def plan_trees(wt: Path, base: str, members) -> list[tuple[int, str | None, str]]:
    """The merge-tree dry run: [(pr, tree or None on conflict, detail)] in member order. A member whose
    config `resolve`s exactly the conflicted paths gets the tree with those files' resolved content."""
    out, cur = [], base
    for m in members:
        r = subprocess.run(["git", "-C", str(wt), "merge-tree", "--write-tree", cur, m.head], capture_output=True, text=True, encoding="utf-8")
        tree = r.stdout.split("\n", 1)[0].strip()
        resolve = getattr(m, "resolve", {}) or {}
        if r.returncode and resolve and sorted(conflicted_paths(r.stdout)) == sorted(resolve) and all(Path(v).is_file() for v in resolve.values()):
            tree = resolved_tree(wt, tree, resolve)
            out.append((m.pr, tree, "resolved %s" % sorted(resolve)))
        elif r.returncode:
            out.append((m.pr, None, r.stdout.strip()[:400]))
            break
        elif resolve:
            out.append((m.pr, None, "config resolves %s but the merge is clean" % sorted(resolve)))
            break
        else:
            out.append((m.pr, tree, "clean"))
        cur = subprocess.run(["git", "-C", str(wt), "commit-tree", tree, "-p", cur, "-p", m.head, "-m", "dry"],
                             capture_output=True, text=True, encoding="utf-8").stdout.strip()
    return out


def stage_merge(ctx) -> bool:
    b = ctx.batch
    if git(ctx, "status", "--porcelain"):
        ctx.log("STOP: dirty worktree")
        return False
    if git(ctx, "rev-parse", "HEAD") != b.base or git(ctx, "rev-parse", "HEAD^{tree}") != b.base_tree:
        ctx.log("STOP: HEAD is not the base %s / tree %s" % (b.base[:8], b.base_tree[:8]))
        return False
    plan = json.loads((ctx.dir / "plan.json").read_text(encoding="utf-8"))
    if not gate0(ctx, "base"):
        return False
    rr = ctx.cargo("g0r-base", "check -p rustkit-renderer")
    if rr or not warn_check(ctx, "renderer base", ["g0r-base"], "scripts/gate0/baseline-renderer.txt", b.renderer_warnings):
        return False
    if not pcbank(ctx, "afterbase"):
        return False
    base_arm = ctx.store.bank(b.previous) / "parity-capture"
    same = sha1(base_arm) == sha1(ctx.dir / "bins/pc-afterbase")
    ctx.note("pc-afterbase vs bank batch%d parity-capture: %s" % (b.previous, "byte-identical" if same else "DIFFERENT (report-only: the base arm stays the banked one)"))
    prev = None
    for m in b.members:
        # fetch first: a later head (gated_head) must be in the checkout before the ancestor check (#1786 R1)
        subprocess.run(["git", "-C", str(ctx.wt), "fetch", "-q", "origin", "pull/%d/head" % m.pr], check=True)
        fetched = git(ctx, "rev-parse", "FETCH_HEAD")
        if not ctx.offline:
            live = gh_pr(m.pr)
            if not head_accepted(m, live["head"], pr_ancestor(ctx.wt, m.pr)):
                ctx.log("STOP: #%d head moved: reviewed %s, live %s" % (m.pr, m.short, live["head"][:8]))
                return False
            if "no-check" in live["labels"]:
                ctx.log("STOP: #%d carries no-check" % m.pr)
                return False
            # GATE-R2-FROM-REVIEWS: R2 from the latest R2 review on the head; the r2-pass/r2-fail labels are display only.
            import review
            anc = lambda s, h: is_ancestor(ctx.wt, s, h)
            try:
                doc = review.gh_review_doc(m.pr)
            except RuntimeError as e:
                ctx.log("STOP: #%d review check: %s" % (m.pr, e))
                return False
            probs = review.r2_problems(m, doc, anc, develop_merge=lambda c: review.is_develop_merge(ctx.wt, c),
                                       after=lambda s, h: review.commits_after(ctx.wt, s, h))
            if probs:
                ctx.log("STOP: %s" % probs[0])
                return False
        if not head_accepted(m, fetched, lambda x, y: is_ancestor(ctx.wt, x, y)):
            ctx.log("STOP: fetched head of #%d is not %s" % (m.pr, m.short))
            return False
        if fetched != m.head:
            ctx.note("#%d gated_head: merging the file's head %s; pull/%d/head %s is ahead of it (later commits stay on the PR)"
                     % (m.pr, m.short, m.pr, fetched[:8]))
        r = subprocess.run(["git", "-C", str(ctx.wt), "merge", "--no-ff", "--no-edit", "-m",
                            "batch%d: merge #%d (%s)" % (b.number, m.pr, m.short), m.head], capture_output=True, text=True, encoding="utf-8")
        if r.returncode and m.resolve:
            unmerged = git(ctx, "diff", "--name-only", "--diff-filter=U").splitlines()
            if sorted(unmerged) == sorted(m.resolve):
                for path, src in m.resolve.items():
                    shutil.copyfile(src, ctx.wt / path)
                    git(ctx, "add", "--", path)  # only the resolved paths, never add -A
                git(ctx, "commit", "--no-edit", "-q")
                ctx.note("#%d conflicts in %s resolved from the config's files" % (m.pr, sorted(m.resolve)))
                r = subprocess.CompletedProcess(r.args, 0, r.stdout, r.stderr)
        if r.returncode:
            subprocess.run(["git", "-C", str(ctx.wt), "merge", "--abort"])
            ctx.log("STOP: #%d conflicts not covered by its `resolve` (a resolution goes in the config): %s" % (m.pr, r.stdout[-300:]))
            return False
        tree, want = git(ctx, "rev-parse", "HEAD^{tree}"), plan["trees"][str(m.pr)]
        ctx.log("merge #%d -> %s tree %s (dry run %s)" % (m.pr, git(ctx, "rev-parse", "--short", "HEAD"), tree[:8], want[:8]))
        if tree != want:
            ctx.log("STOP: #%d tree is not the dry run's" % m.pr)
            return False
        if not gate0(ctx, str(m.pr)) or not test_builds(ctx, str(m.pr), m.build) or not pcbank(ctx, "after%d" % m.pr):
            ctx.log("STOP: #%d gate 0 / test build / capture build red; HEAD left at its merge" % m.pr)
            return False
        if m.same_bin:
            before = ctx.dir / "bins" / ("pc-after%d" % prev if prev else "pc-afterbase")
            if sha1(before) != sha1(ctx.dir / "bins" / ("pc-after%d" % m.pr)):
                ctx.log("STOP: #%d is same_bin but its capture bin differs from %s" % (m.pr, before.name))
                return False
            ctx.note("#%d capture bin byte-identical to %s (same_bin)" % (m.pr, before.name))
        prev = m.pr
    shutil.copy2(ctx.dir / "bins" / ("pc-after%d" % b.members[-1].pr), ctx.dir / "bins/parity-capture")
    sha, tree = git(ctx, "rev-parse", "HEAD"), git(ctx, "rev-parse", "HEAD^{tree}")
    ctx.log("MERGES DONE: candidate %s tree %s" % (sha, tree))
    if not ctx.dry:
        import announce
        announce.announce(ctx, sha, tree)  # linux_announce: push batch/<N> and ask the Linux seat (never a red)
    return True


# ------------------------------------------------------------------ members, suites, scripts, builds, counts

def stage_members(ctx) -> bool:
    for m in ctx.batch.members:
        for i, t in enumerate(m.tests):
            name = "m%d-%d" % (m.pr, i)
            rc = ctx.cargo(name, "test " + t.cargo, timeout_s=1800)
            text = ctx.logtext(name)
            bad = [n for n in t.names if not parse.named_ok(text, n)]
            res = parse.results(text)
            ctx.note("#%d %s: rc %d results %s; by name missing/failed: %s" % (m.pr, t.cargo, rc, res, bad or "none"))
            if rc or bad or (t.passed is not None and sum(r[1] for r in res) != t.passed):
                if t.passed is not None:
                    ctx.note("#%d wanted exactly %d passed" % (m.pr, t.passed))
                return False
        for i, t in enumerate(m.pytests):
            name = "m%d-py%d" % (m.pr, i)
            rc = ctx.sh(name, [sys.executable, "-m", "pytest", "-v", "-p", "no:cacheprovider", t.file], timeout_s=900)
            text = ctx.logtext(name)
            bad = [n for n in t.names if not parse.pytest_named_ok(text, n)]
            ctx.note("#%d pytest %s: rc %d %s; by name missing: %s" % (m.pr, t.file, rc, parse.pytest_summary(text), bad or "none"))
            if rc or bad:
                return False
    return True


def suite(name, args, secs):
    def run(ctx) -> bool:
        flaky.clear(ctx, name)
        rc = ctx.cargo(name, args, timeout_s=secs)
        text = ctx.logtext(name)
        ctx.note("%s: rc %d passed %d failed %s" % (name, rc, parse.passed(text), parse.failed_tests(text)[:10] or "none"))
        return rc == 0 or flaky.rerun(ctx, name, args)
    return run


def stage_scripts(ctx) -> bool:
    ok = True
    for name, argv in (("pscripts", [sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider", "scripts/tests"]),
                       ("stresspy", [sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider", "tools/stress/tests"]),
                       ("sitepy", [sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider", "tools/site_ab/tests"])):
        rc = ctx.sh(name, argv, timeout_s=1800)
        ctx.note("%s: rc %d %s" % (name, rc, parse.pytest_summary(ctx.logtext(name))))
        ok = ok and rc == 0
    return ok


BUILDS = (("release", "build --release -p hiwave-app --features rustkit", "hiwave", "hiwave"),
          ("releaseth", "build --release -p hiwave-app --features rustkit,test-hooks", "hiwave", "hiwave-th"),
          ("pc", "build --release -p parity-capture", "parity-capture", "parity-capture"))


def build_bins(ctx, names) -> bool:
    """The release builds named, each copied into the run's bins/."""
    for name, args, src, dst in BUILDS:
        if name not in names:
            continue
        if ctx.cargo(name, args):
            return False
        shutil.copy2(ctx.target / "release" / src, ctx.dir / "bins" / dst)
        ctx.note("%s: bins/%s sha1 %s" % (name, dst, sha1(ctx.dir / "bins" / dst)[:8]))
    if "pc" in names:
        last = ctx.dir / "bins" / ("pc-after%d" % ctx.batch.members[-1].pr)
        if last.exists() and sha1(last) != sha1(ctx.dir / "bins/parity-capture"):
            ctx.note("parity-capture build differs from pc-after%d (same tree; report-only)" % ctx.batch.members[-1].pr)
    return True


def stage_builds(ctx) -> bool:
    # With lanes the capture binary is built before they start (prebuild_pc): the campaign in another lane puts
    # its arms at target/release/parity-capture and reads bins/parity-capture, so neither may change under it.
    return build_bins(ctx, [n for n, *_ in BUILDS if n not in ctx.prebuilt])


def prebuild_pc(ctx) -> bool:
    return build_bins(ctx, ["pc"])


def offload_count(ctx, key: str):
    """LINUX-HEADLESS-OFFLOAD floors: `engine_linux` from the Linux verdict, `engine_mac` from the Mac-only
    run. After a FALLBACK (no verdict used) both are checked against the full Mac suites' total instead."""
    p = ctx.dir / "linux-verdict.json"
    used = p.exists() and ctx.logtext("headless-mac")
    if key == "engine_linux":
        if used:
            return int(((json.loads(p.read_text(encoding="utf-8")).get("suites") or {}).get("engine") or {}).get("passed") or 0)
        return None
    if used:
        return flaky.count_passed(ctx, "headless-mac")
    return None


def stage_counts(ctx) -> bool:
    ok = True
    floors = dict(ctx.batch.floors)
    offload = "engine_linux" in floors or "engine_mac" in floors
    if offload and offload_count(ctx, "engine_linux") is None:
        # FALLBACK ran the full Mac suites. The Linux and Mac lists do not partition the Mac's tests (the Linux
        # port names some modules differently), so the full Mac count is held to the `engine` floor when one is
        # set, and only otherwise to the two offload floors together.
        n = sum(flaky.count_passed(ctx, l) for l in ("headless", "r1"))
        el, em = floors.pop("engine_linux", 0), floors.pop("engine_mac", 0)
        want, what = (floors.pop("engine"), "engine") if "engine" in floors else (el + em, "engine_linux + engine_mac")
        ctx.note("count engine (fallback, full Mac suites): %d (floor %s = %d)%s"
                 % (n, what, want, "" if n >= want else "  <-- BELOW THE FLOOR"))
        ok = ok and n >= want
    elif offload and "engine" in floors:
        ctx.note("count engine: the Linux verdict was used; the full-Mac `engine` floor %d is not checked" % floors.pop("engine"))
    for key, floor in floors.items():
        if key == "scripts":  # pytest scripts/tests, not a cargo suite
            n = parse.pytest_summary(ctx.logtext("pscripts"))[0]
        elif key in ("engine_linux", "engine_mac"):
            n = offload_count(ctx, key)
        else:
            n = sum(flaky.count_passed(ctx, l) for l in FLOOR_LOGS.get(key, (key,)))
        ctx.note("count %s: %d (floor %d)%s" % (key, n, floor, "" if n >= floor else "  <-- BELOW THE FLOOR"))
        ok = ok and n >= floor
    return ok


# ------------------------------------------------------------------ campaign (base once, head x3)

def campaign_arm(ctx, arm: str, binary: Path) -> tuple[dict, dict]:
    wt, stub = ctx.wt, ctx.dir / "stubbin"
    stub.mkdir(exist_ok=True)
    (stub / "cargo").write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    (stub / "cargo").chmod(0o755)
    shutil.copy2(binary, wt / "target/release/parity-capture")
    caps = wt / "parity-baseline" / "captures"
    if caps.exists():
        for d in caps.iterdir():
            if d.is_dir():
                shutil.rmtree(d)
    out = ctx.dir / ("camp-%s.json" % arm)
    rc = ctx.sh("camp-" + arm, [sys.executable, "scripts/parity_test.py", "--output", out],
                env={"PATH": str(stub) + ":" + os.environ["PATH"]}, timeout_s=3600)
    keep = ctx.dir / "camp" / arm
    shutil.rmtree(keep, ignore_errors=True)
    if caps.exists():
        shutil.copytree(caps, keep)
    hashes = {str(p.relative_to(keep)): sha1(p)[:12] for p in sorted(keep.rglob("*")) if p.is_file()} if keep.exists() else {}
    res = {x["case_id"]: x for x in json.loads(out.read_text(encoding="utf-8"))["results"]} if out.exists() else {}
    ctx.note("campaign %s (%s): rc %d cases %d passed %d files %d" % (arm, binary.name, rc, len(res), sum(bool(x.get("passed")) for x in res.values()), len(hashes)))
    return hashes, res


def camp_movers(H0, R0, H1, R1) -> list[dict]:
    out = []
    for c in sorted(R0):
        a, b = R0[c], R1.get(c, {})
        files = sorted(f.split("/", 1)[1] for f in H0 if f.startswith(c + "/") and H0[f] != H1.get(f))
        da, db = a.get("diff_pct"), b.get("diff_pct")
        if not files and da == db and a.get("passed") == b.get("passed"):
            continue
        d = (db - da) if da is not None and db is not None else None
        away = (d is not None and d >= 0.0005) or (a.get("passed") and not b.get("passed"))
        out.append({"case": c, "files": files, "before": da, "after": db, "away": bool(away),
                    "pass_changed": bool(a.get("passed")) != bool(b.get("passed"))})
    return out


def stage_campaign(ctx) -> bool:
    base = ctx.store.bank(ctx.batch.previous) / "parity-capture"
    head = ctx.dir / "bins/parity-capture"
    H0, R0 = campaign_arm(ctx, "base", base)
    heads = [campaign_arm(ctx, "h%d" % k, head) for k in (1, 2, 3)]
    shutil.copy2(head, ctx.wt / "target/release/parity-capture")
    unstable = sorted(f for f in set().union(*(h for h, _ in heads)) if len({h.get(f) for h, _ in heads}) != 1)
    unstable += sorted(c + " diff_pct" for c in heads[0][1] if len({r.get(c, {}).get("diff_pct") for _, r in heads}) != 1)
    if unstable:
        ctx.log("RED campaign: head not reproducible across 3 runs: %s" % unstable[:10])
        return False
    mv = camp_movers(H0, R0, *heads[0])
    ctx.note("campaign: reproducible; movers base -> head %d of %d" % (len(mv), len(R0)))
    if not mv:
        log_unused_rulings(ctx, ctx.rulings(), "campaign", set())
        return True
    return attribute(ctx, "campaign", mv, lambda arm, binary: campaign_arm(ctx, arm, binary), lambda x, y: camp_movers(x[0], x[1], y[0], y[1]))


def attribute(ctx, what: str, movers: list[dict], capture, diff) -> bool:
    """Capture `what` with every per-merge bin, find the member at which each mover changes, and apply the
    members' `movers` rule. `capture(arm, binary)` returns an opaque result; `diff(a, b)` returns movers.
    A ruling (rulings.py) clears only a pixel / layout mover of its kind at a single member; never a correctness loss."""
    ruled, used = ctx.rulings(), set()   # first: a malformed file stops the stage before the captures
    bins = [("base", ctx.store.bank(ctx.batch.previous) / "parity-capture")]
    bins += [(str(m.pr), ctx.dir / "bins" / ("pc-after%d" % m.pr)) for m in ctx.batch.members]
    caps = [capture("attr-" + t, p) for t, p in bins]
    allowed, ok = ctx.batch.movers_allowed(), True
    for mv in movers:
        key = mv.get("case") or mv.get("row")
        at = [bins[i][0] for i in range(1, len(bins)) if any((x.get("case") or x.get("row")) == key for x in diff(caps[i - 1], caps[i]))]
        bad = [p for p in at if int(p) not in allowed]
        line = "%s mover %s changes at %s; %s" % (what, key, at or "no single member (unstable?)", json.dumps({k: v for k, v in mv.items() if k not in ("case", "row")})[:200])
        r = rulings.find(ruled, what, key)
        kind = mover_kind(what, mv) if at else None   # "no single member" is instability: never ruled
        if r and r.kind == kind:
            used.add(key)
            ctx.log("RULED %s (ruling %s: %s; %s)" % (line, kind, r.reason, r.by))
            continue
        if r:
            used.add(key)
            ctx.log("RULING IGNORED (correctness: %s, ruled %s) %s" % (kind or "no single member", r.kind, line))
        if bad or not at:
            ctx.log("RED " + line)
            ok = False
        elif mv.get("away"):
            ctx.log("RED %s (AWAY from Chrome)" % line)
            ok = False
        else:
            ctx.log("NOTE-JUDGE " + line + " (allowed member: judge by hand vs Chrome for Testing 148)")
    log_unused_rulings(ctx, ruled, what, used)
    return ok


def mover_kind(what: str, mv: dict) -> str | None:
    """The ruling kind a mover may be cleared under, or None for a correctness loss (a missing row or layout,
    a case that changed pass / fail)."""
    if what == "board":
        return {"frame": "frame", "layout beyond 8 ulps": "layout"}.get(mv.get("why"))
    if what == "campaign":
        return None if mv.get("pass_changed", True) else "diff"
    return None


def log_unused_rulings(ctx, ruled, what: str, used: set) -> None:
    for r in rulings.unused(ruled, what, used):
        ctx.log("RULING UNUSED: %s %s did not move (%s)" % (what, r.key, r.reason))


# ------------------------------------------------------------------ chrome board

def board_rows(work: Path) -> dict:
    out = {}
    for ppm in Path(work).glob("*/*/*/rustkit.ppm"):
        d = ppm.parent
        lay = d / "rustkit-layout.json"
        out["/".join(d.parts[-3:])] = (sha1(ppm)[:12], lay if lay.exists() else None)
    return out


def board_diff(a: dict, b: dict) -> list[dict]:
    out = []
    for k in sorted(set(a) | set(b)):
        x, y = a.get(k), b.get(k)
        if x is None or y is None or x[0] != y[0]:
            out.append({"row": k, "why": "frame" if x and y else "missing"})
            continue
        if (x[1] is None) != (y[1] is None):
            out.append({"row": k, "why": "layout missing"})
        elif x[1] is not None and sha1(x[1]) != sha1(y[1]) and not numeq.close(x[1], y[1])[0]:
            out.append({"row": k, "why": "layout beyond 8 ulps"})
    return out


def board_run(ctx, arm: str, binary: Path, only: str | None = None) -> dict:
    work = ctx.dir / ("board-work" if arm == "head" else "board-%s-work" % arm)
    argv = [sys.executable, "scripts/chrome_board.py", "--parity-capture", binary, "--out", ctx.dir / ("board-" + arm), "--work", work]
    if only:
        argv += ["--only", only]
    rc = ctx.sh("board-" + arm, argv, env={"PARITY_CHROME_PATH": str(ctx.store.chrome)}, timeout_s=3600)
    ctx.note("board %s rc %d: %s" % (arm, rc, [l for l in ctx.logtext("board-" + arm).splitlines() if l.startswith("board:")][:1]))
    return board_rows(work)


def stage_board(ctx) -> bool:
    head = board_run(ctx, "head", ctx.dir / "bins/parity-capture")
    base = board_rows(ctx.store.bank(ctx.batch.previous) / "board-work")
    mv = board_diff(base, head)
    ctx.note("board: rows %d base, %d head; RustKit bytes differ on %d rows" % (len(base), len(head), len(mv)))
    bj = ctx.dir / "board-head" / "board.json"
    if bj.exists():
        rows = json.loads(bj.read_text(encoding="utf-8")).get("rows", [])
        red = [r for r in rows if not r.get("green", True)]
        ctx.note("board green %d/%d" % (len(rows) - len(red), len(rows)))
    if not mv:
        log_unused_rulings(ctx, ctx.rulings(), "board", set())
        return True
    return attribute(ctx, "board", mv, lambda arm, binary: board_run(ctx, arm, binary), board_diff)


# ------------------------------------------------------------------ 19-site A/B (A,B,A,B per site)

class RawPixels:
    """A PPM's RGB bytes, for `pdiff` without numpy (the hosted CI runner has none)."""

    def __init__(self, w, h, rgb):
        self.shape, self.rgb = (h, w, 3), rgb


def ppm_pixels(path: Path):
    data = path.read_bytes()
    _, w, h, rest = data.split(maxsplit=3)
    w, h = int(w), int(h)
    px = rest[len(rest.split(maxsplit=1)[0]) + 1:][:w * h * 3]
    try:
        import numpy as np
    except ImportError:
        return RawPixels(w, h, px)
    return np.frombuffer(px, dtype=np.uint8).astype(np.int16).reshape(h, w, 3)


def pdiff(a, b):
    """Percent of pixels whose largest channel difference is over 8."""
    if a is None or b is None:
        return None
    if a.shape != b.shape:
        return 100.0
    if isinstance(a, RawPixels):  # both are: one process reads every frame the same way
        ra, rb = a.rgb, b.rgb
        n = min(len(ra), len(rb)) // 3
        if n == 0:
            return 0.0
        moved = sum(1 for i in range(0, n * 3, 3)
                    if max(abs(ra[i] - rb[i]), abs(ra[i + 1] - rb[i + 1]), abs(ra[i + 2] - rb[i + 2])) > 8)
        return float(moved / n * 100)
    return float((abs(a - b).max(axis=2) > 8).mean() * 100)


def ab_capture_cmd(binary, url, frame, pinned):
    """One A/B capture's command line; `pinned` puts it on parity-capture's pinned page clock."""
    return ([str(binary), "--url", url, "--width", "1280", "--height", "800", "--timeout-ms", "30000",
             "--dump-frame", str(frame)] + (["--deterministic-clock"] if pinned else []))


def ab_passes(batch):
    """[(name, pinned)]: the A/B passes `batch.ab_clock` asks for. The first one's table (<name>.txt) is
    judged; with "both", the pinned pass is reported beside it (DETERMINISTIC-AB's side by side)."""
    return {"real": [("ab", False)], "pinned": [("ab", True)], "both": [("ab", False), ("ab-pinned", True)]}[batch.ab_clock]


def ab_runs(A, B, X, site, pinned, check=lambda: None):
    """Capture `site` A, B, A, B into X: [(pixels or None, parity-capture's JSON or None)]."""
    runs = []
    for i, binary in enumerate([A, B, A, B]):
        check()
        frame = X / ("%s-%d.ppm" % (site["id"], i))
        frame.unlink(missing_ok=True)
        p = subprocess.run(ab_capture_cmd(binary, site["url"], frame, pinned), capture_output=True, text=True, timeout=180, encoding="utf-8")
        runs.append((ppm_pixels(frame) if frame.exists() else None, capture_settle.last_json(p.stdout)))
    return runs


def ab_site(A, B, X, site, pinned, check=lambda: None):
    """One A/B table line for `site` (BOARD-CUTSHORT): a capture whose settle was cut short is timing, not
    the change, so on the real clock the site is captured again, all four runs, on the pinned clock; a
    capture still cut makes the line NOT COMPARABLE, which is never a mover. A cut on the candidate's
    runs alone (B1, B3), in either pass, is named CANDIDATE-ONLY CUT (possible slowdown), even when the
    retry then settles (R2 on #1871)."""
    runs = ab_runs(A, B, X, site, pinned, check)
    first = [capture_settle.cut_reason(j) for _, j in runs]
    retried = ""
    if not pinned and any(first):
        retried = _cut_note(first)
        runs = ab_runs(A, B, X, site, True, check)
    cuts = [capture_settle.cut_reason(j) for _, j in runs]
    cand_only = any(_cand_only(c) for c in (first, cuts))
    return ab_line(site["id"], [shot for shot, _ in runs], cuts, retried, cand_only)


def _cut_note(cuts):
    return "; ".join("%s%d %s" % ("ABAB"[i], i, r) for i, r in enumerate(cuts) if r)


def _cand_only(cuts):
    """True when only the candidate's runs (B1, B3) were cut, and not all by the memory cap (not a slowdown)."""
    real = [c for c in cuts if c]
    return bool(real) and not any(cuts[0::2]) and not all(capture_settle.is_memory_cut(c) for c in real)


AB_CAND_ONLY = "CANDIDATE-ONLY CUT (possible slowdown)"


def ab_line(sid, shots, cuts, retried="", cand_only=False):
    """The table line: NOT COMPARABLE (with each cut run's reason) when any run's settle was cut,
    else the within/across percentages, and the first pass's cuts when the line comes from a retry;
    AB_CAND_ONLY at the end when the cuts were the candidate's alone."""
    tail = ("  " + AB_CAND_ONLY) if cand_only else ""
    if any(cuts):
        return "%-12s NOT COMPARABLE (%s%s)%s" % (sid, _cut_note(cuts),
                                                  "; first pass also cut: " + retried if retried else "", tail)
    fmt = lambda v: "n/a" if v is None else "%.2f" % v  # noqa: E731
    line = "%-12s within A %s%%  within B %s%%  across %s  failed: %d" % (
        sid, fmt(pdiff(shots[0], shots[2])), fmt(pdiff(shots[1], shots[3])),
        " ".join(fmt(pdiff(shots[a], shots[b])) + "%" for a, b in [(0, 1), (0, 3), (2, 1), (2, 3)]),
        sum(1 for x in shots if x is None))
    return line + ("  retried on the pinned clock (%s)" % retried if retried else "") + tail


def ab_pass(ctx, sites, A, B, name, pinned):
    """Capture every site A, B, A, B into <run>/<name>/ and write <run>/<name>.txt; returns the table path."""
    X = ctx.dir / name
    X.mkdir(exist_ok=True)
    table = ctx.dir / (name + ".txt")
    table.write_text("", encoding="utf-8")
    began = time.time()
    for s in sites:
        line = ab_site(A, B, X, s, pinned, ctx.check_cancel)
        with open(table, "a", encoding="utf-8") as f:
            f.write(line + "\n")
        ctx.note(line)
    if pinned:
        # A pinned table says so itself (as ab.py's footer does); parse.ab_rows skips the line.
        with open(table, "a", encoding="utf-8") as f:
            f.write("clock: pinned\n")
    ctx.note(ab_summary(name, pinned, table.read_text(encoding="utf-8"), time.time() - began))
    return table


def ab_summary(name, pinned, text, secs):
    """One counted line per A/B pass: its clock, movers (named), failed captures and wall time."""
    rows = parse.ab_rows(text)
    movers = [r["site"] for r in rows if r.get("mover")]
    extra = ""
    for label, sites in (("not comparable", [site for site, _ in parse.ab_not_comparable(text)]),
                         ("retried pinned", parse.ab_retried(text)),
                         ("candidate-only cut", parse.ab_cand_only(text))):
        if sites:
            extra += ", %s %d (%s)" % (label, len(sites), ", ".join(sites))
    return "%s: clock %s, movers %d%s, failed %d%s, %.0f s" % (
        name, "pinned" if pinned else "real", len(movers), " (%s)" % ", ".join(movers) if movers else "",
        sum(r["failed"] for r in rows), extra, secs)


def ab_cut_notes(text, n_sites):
    """The gate log lines for an A/B table's cut settles (BOARD-CUTSHORT): a NOTE per NOT COMPARABLE and per
    pinned retry, a NOTE-JUDGE per candidate-only cut (a possible slowdown, even when the retry settled),
    and a NOTE-JUDGE when most sites were not comparable (a loaded lane, not evidence)."""
    out = ["NOTE A/B %s NOT COMPARABLE (settle cut short, BOARD-CUTSHORT): %s" % x for x in parse.ab_not_comparable(text)]
    out += ["NOTE A/B %s retried on the pinned clock (settle cut short on the real clock)" % s for s in parse.ab_retried(text)]
    out += ["NOTE-JUDGE A/B %s cut on the candidate only (possible slowdown): compare its settle turns with develop's" % s
            for s in parse.ab_cand_only(text)]
    nc = len(parse.ab_not_comparable(text))
    if n_sites and nc * 2 > n_sites:
        out.append("NOTE-JUDGE A/B %d of %d sites NOT COMPARABLE: a loaded machine, not evidence; rerun the A/B idle" % (nc, n_sites))
    return out


def stage_ab(ctx) -> bool:
    """The 19-site A/B. `batch.ab_input` (REPLAY-FIRST v2, scripts/gate/replayset.py): "live" (today's A/B, judged),
    "both" (the live A/B judged, the replay A/B beside it report-only: the side-by-side batch before the switch),
    "replay" (the replay A/B judged; live only for the sites it cannot settle, or every site when the batch touches
    what we request)."""
    sites = [s for s in json.loads((ctx.wt / "websuite/realsite-top20.json").read_text(encoding="utf-8"))["sites"] if s["id"] not in ctx.batch.ab_skip]
    A, B = ctx.store.bank(ctx.batch.previous) / "parity-capture", ctx.dir / "bins/parity-capture"
    ctx.wait_lock("ab")
    ctx.wait_load("ab")
    mode = ctx.batch.ab_input
    if mode == "live":
        return ab_live(ctx, sites, A, B)
    import datetime
    changed = replayset.requests_changed(git(ctx, "diff", "--name-only", ctx.batch.base, "HEAD").split())
    set_dir, man = replayset.latest(ctx.store.root, datetime.datetime.now())
    if set_dir is None:
        verdicts, live_why = {}, {s["id"]: man for s in sites}
    else:
        ctx.note("A/B replay set %s (manifest sha256 %s, recorded by parity-capture %s)" % (
            set_dir.name, replayset.sha256(set_dir / "manifest.json")[:16], man.get("binary_sha256", "")[:12]))
        verdicts, live_why = ab_replay_pass(ctx, sites, A, B, set_dir, man)
    judged = mode == "replay" and not changed
    lines = replay_judge_lines(verdicts, live_why, changed, judged, bool(ctx.batch.movers_allowed()))
    for line in lines:
        ctx.log(line)
    if mode == "both":
        return ab_live(ctx, sites, A, B)   # the replay lines above are report-only
    ok = not any(l.startswith("RED") for l in lines)
    live = live_sites(sites, verdicts, live_why, changed)
    return (ab_live(ctx, live, A, B) if live else True) and ok


def live_sites(sites, verdicts, live_why, changed):
    """The sites the replay A/B leaves to the live one: every site when the batch changes what we request, else
    those with no fresh, intact recording, those whose candidate asked for something the set does not hold, and
    those not comparable on replay (#1959 R2: never left at a plain NOTE)."""
    if changed:
        return list(sites)
    return [s for s in sites if s["id"] in live_why or verdicts.get(s["id"], ("",))[0] in ("requests", "not-comparable")]


def replay_judge_lines(verdicts, live_why, changed, judged, movers_allowed):
    """The gate log lines for the replay A/B. `judged`: the replay decides (ab_input "replay", no request change);
    else every line is report-only. A replay mover reproduced in both arms; ENGINE NONDETERMINISM is always a
    NOTE-JUDGE (a finding for a plan row, never a pass)."""
    tag = "" if judged else " (report-only)"
    out = []
    if changed:
        out.append("NOTE A/B the batch changes what we request (%s): every site is judged on today's live A/B" % ", ".join(changed))
    for site, (kind, note) in sorted(verdicts.items()):
        if kind == "mover":
            if judged and not movers_allowed:
                out.append("RED A/B replay %s: %s (no member may move captures)" % (site, note))
            else:
                out.append("NOTE-JUDGE A/B replay %s: %s%s -> bisect with bins/pc-after<pr> and judge vs Chrome 148" % (site, note, tag))
        elif kind == "nondeterminism":
            out.append("NOTE-JUDGE A/B replay %s: %s" % (site, note))
        elif kind in ("requests", "not-comparable"):
            out.append("NOTE A/B replay %s: %s%s" % (site, note, tag))
    for site, why in sorted(live_why.items()):
        out.append("NOTE A/B %s: no replay (%s): judged live" % (site, why))
    same = sum(1 for k, _ in verdicts.values() if k == "same")
    out.append("NOTE A/B replay: %d of %d replayed sites the same%s" % (same, len(verdicts), tag))
    return out


def ab_replay_pass(ctx, sites, A, B, set_dir, man):
    """A, B, A, B per site on the replay set into <run>/ab-replay/ and <run>/ab-replay.txt (ab_line's table).
    Returns ({site: (kind, note)}, {site: why it was not replayed})."""
    sys.path.insert(0, str(ctx.wt / "scripts"))
    import realsite_har
    X = ctx.dir / "ab-replay"
    X.mkdir(exist_ok=True)
    table = ctx.dir / "ab-replay.txt"
    table.write_text("", encoding="utf-8")
    verdicts, live_why = {}, {}
    for s in sites:
        har, why = replayset.site_har(set_dir, man, s["id"])
        if har is None:
            live_why[s["id"]] = why
            continue
        shots, misses, cuts, errors, requests = [], [], [], [], []
        for i, binary in enumerate([A, B, A, B]):
            ctx.check_cancel()
            out = X / s["id"] / str(i)
            res = realsite_har.replay_site(har, None, binary, Path(out).resolve(), Path(ctx.store.replay_server).resolve())
            frame = out / "rustkit.ppm"
            shots.append(ppm_pixels(frame) if frame.exists() else None)
            mf = Path(out) / "misses.txt"
            misses.append({l.strip() for l in mf.read_text(errors="replace", encoding="utf-8").splitlines() if l.strip()} if mf.exists() else set())
            requests.append(replayset.request_profile(Path(out) / "requests.jsonl"))
            cuts.append(res.get("not_comparable"))
            if not frame.exists():
                errors.append("%s%d %s" % ("ABAB"[i], i, str(res.get("error") or res.get("status") or "no frame")[:80]))
        line = ab_line(s["id"], shots, cuts)
        rows = parse.ab_rows(line)
        verdicts[s["id"]] = replayset.verdict(s["id"], rows[0] if rows else None, misses, any(cuts), requests,
                                              [x is not None for x in shots])
        if errors:   # say why a capture has no frame, so a failed replay is never a bare NOT COMPARABLE
            verdicts[s["id"]] = (verdicts[s["id"]][0], verdicts[s["id"]][1] + " (" + "; ".join(errors) + ")")
        with open(table, "a", encoding="utf-8") as f:
            f.write("%s  misses %s\n" % (line, "/".join(str(len(m)) for m in misses)))
        ctx.note("%s  -> %s" % (line, verdicts[s["id"]][1]))
    (ctx.dir / "ab-replay.json").write_text(json.dumps({k: list(v) for k, v in verdicts.items()}, indent=1), encoding="utf-8")
    return verdicts, live_why


def ab_live(ctx, sites, A, B) -> bool:
    """The live A/B (A, B, A, B per site on live loads), judged as before REPLAY-FIRST v2."""
    tables = [ab_pass(ctx, sites, A, B, name, pinned) for name, pinned in ab_passes(ctx.batch)]
    table = tables[0]
    ok = True
    for line in ab_cut_notes(table.read_text(encoding="utf-8"), len(sites)):
        ctx.log(line)
    for r in parse.ab_rows(table.read_text(encoding="utf-8")):
        if not r["scored"] or not r["mover"]:
            continue
        if r["site"] in ctx.batch.ab_flakes:
            ctx.log("NOTE-JUDGE A/B mover %s is a known live-variant site: settle it on offline replay (gate.py replay %s)" % (r["site"], r["site"]))
        elif ctx.batch.movers_allowed():
            ctx.log("NOTE-JUDGE A/B mover %s: replay it offline, then bisect with bins/pc-after<pr> and judge vs Chrome 148" % r["site"])
        else:
            ctx.log("RED A/B mover %s (no member may move captures)" % r["site"])
            ok = False
    return ok


# ------------------------------------------------------------------ animation leg (ANIM-BLIND-GATES)

def stage_anim(ctx) -> bool:
    """fixtures/anim_gate/ with --animations in both arms (anim.py): the only stage where a CSS animation runs.
    RED only for a candidate capture that fails where develop's ran; more animation relayouts or a different
    final frame is a NOTE-JUDGE; milliseconds are reported, never judged."""
    import anim
    A, B = ctx.store.bank(ctx.batch.previous) / "parity-capture", ctx.dir / "bins/parity-capture"
    ruled = ctx.rulings()   # read before the leg: a malformed file stops the stage before its captures
    ctx.wait_load("anim")
    ok, used = True, set()
    for verdict, line in anim.run_leg(A, B, ctx.dir / "anim", check=ctx.check_cancel, note=ctx.note):
        r = rulings.find(ruled, "anim", line.split()[0]) if line.split() else None
        if r and verdict == "judge":   # a failed candidate capture ("red") is a correctness loss: never ruled
            used.add(r.key)
            ctx.log("RULED anim %s (ruling judge: %s; %s)" % (line, r.reason, r.by))
            continue
        if r and verdict == "red":
            used.add(r.key)
            ctx.log("RULING IGNORED (correctness: capture failed) anim " + line)
        if verdict == "red":
            ctx.log("RED anim " + line)
            ok = False
        elif verdict == "judge":
            ctx.log("NOTE-JUDGE anim " + line + ": bisect with bins/pc-after<pr>; an animation change needs its PR to say so")
    log_unused_rulings(ctx, ruled, "anim", used)
    return ok


# ------------------------------------------------------------------ WPT Tier-1

def stage_wpt(ctx) -> bool:
    tgt = ctx.dir / "wpt-target"
    (tgt / "parity").mkdir(parents=True, exist_ok=True)
    shutil.copy2(ctx.dir / "bins/parity-capture", tgt / "parity/parity-capture")
    rc = ctx.sh("wpt", [sys.executable, "scripts/wpt_coverage.py", "--no-build", "--allow-stale"], env={"CARGO_TARGET_DIR": str(tgt)}, timeout_s=3600)
    lr = ctx.wt / "trench/wpt/last-run.json"
    if lr.exists():
        shutil.copy2(lr, ctx.dir / "wpt.json")
    for _ in range(5):  # another lane's git command may hold the index lock for a moment
        if subprocess.run(["git", "-C", str(ctx.wt), "checkout", "-q", "--", "trench/wpt/last-run.json"], capture_output=True).returncode == 0:
            break
        time.sleep(2)
    if rc or not (ctx.dir / "wpt.json").exists():
        ctx.log("RED wpt: runner rc %d" % rc)
        return False
    g = parse.wpt_gate(json.loads((ctx.store.bank(ctx.batch.previous) / "wpt.json").read_text(encoding="utf-8")), json.loads((ctx.dir / "wpt.json").read_text(encoding="utf-8")),
                       accepted=ctx.batch.accepted_moves)
    ctx.note("wpt: cases %d; toward %d; away / PASS lost %d; missing %d new %d%s" % (g["cases"], len(g["toward"]), len(g["away"]), len(g["missing"]), len(g["new"]),
             "; accepted %d" % len(g["accepted"]) if ctx.batch.accepted_moves else ""))
    return wpt_judge(ctx, g)


ACCEPTED_FILE = "wpt-accepted.json"


def wpt_judge(ctx, g) -> bool:
    """The WPT stage's verdict on a parse.wpt_gate result: every move printed, accepted moves (accepted_moves)
    named with their links, an entry that did not occur as a loud ACCEPTED-MOVE UNUSED line (a warning, not
    red: the expected move simply did not happen), and the accepted / unused lists kept for the GATE DONE line."""
    for k, sa, sb, da, db in g["away"]:
        ctx.note("AWAY %s %s -> %s diff %s -> %s" % (k, sa, sb, da, db))
    for k, sa, sb, da, db in g["toward"]:
        ctx.note("TOWARD %s %s -> %s diff %s -> %s" % (k, sa, sb, da, db))
    for k, sa, sb, da, db, link in g["accepted"]:
        ctx.note("ACCEPTED %s %s -> %s diff %s -> %s (accepted_moves, this batch only: %s)" % (k, sa, sb, da, db, link))
    used = {x[0] for x in g["accepted"]}
    unused = [m for m in ctx.batch.accepted_moves if m.case not in used]
    for m in unused:
        ctx.log("ACCEPTED-MOVE UNUSED: %s %s -> %s (%s)" % (m.case, m.from_pct, m.to_pct, m.link))
    if ctx.batch.accepted_moves:
        (ctx.dir / ACCEPTED_FILE).write_text(json.dumps({
            "accepted": [{"case": x[0], "link": x[5]} for x in g["accepted"]],
            "unused": [{"case": m.case, "link": m.link} for m in unused]}, indent=1), encoding="utf-8")
    if g["bad"]:
        ctx.log("RED wpt: a case moved away / lost PASS / the case set changed")
        return False
    if g["toward"]:
        if not ctx.batch.movers_allowed():
            ctx.log("RED wpt: %d cases moved and no member may move captures" % len(g["toward"]))
            return False
        ctx.log("NOTE-JUDGE wpt: %d cases moved toward the reference; attribute with bins/pc-after<pr>" % len(g["toward"]))
    return True


def accepted_summary(batch, run_dir) -> str:
    """The GATE DONE line's accepted_moves part: each entry used, and each one unused (also when the WPT stage
    did not run, e.g. a light batch). Empty when the batch lists none."""
    if not batch.accepted_moves:
        return ""
    p = Path(run_dir) / ACCEPTED_FILE
    if not p.exists():
        return "".join(" · ACCEPTED-MOVE UNUSED: %s (%s)" % (m.case, m.link) for m in batch.accepted_moves) + " (WPT did not run)"
    d = json.loads(p.read_text(encoding="utf-8"))
    return ("".join(" · accepted: %s (%s)" % (x["case"], x["link"]) for x in d["accepted"])
            + "".join(" · ACCEPTED-MOVE UNUSED: %s (%s)" % (x["case"], x["link"]) for x in d["unused"]))


# ------------------------------------------------------------------ test262 (head and base runner over the pinned suite)

def prebuild_t262(ctx) -> bool:
    """The head test262 runner, built and copied into bins/. With lanes this runs before they start, so the
    test262 lane itself runs no cargo (one cargo target dir, one lane that builds in it)."""
    if ctx.cargo("t262-build", "build --release -p rustkit-js --example test262"):
        return False
    shutil.copy2(ctx.target / "release/examples/test262", ctx.dir / "bins/test262-runner")
    return True


def stage_test262(ctx) -> bool:
    if "t262-build" not in ctx.prebuilt and not prebuild_t262(ctx):
        return False
    head = ctx.dir / "bins/test262-runner"
    base = ctx.store.bank(ctx.batch.previous) / "test262-runner"
    here = Path(__file__).resolve().parent
    for arm, binary in (("head", head), ("base", base)):
        if ctx.sh("t262-" + arm, [sys.executable, here / "t262.py", "run", binary, ctx.dir / ("t262-%s.json" % arm)], timeout_s=5400):
            return False
        ctx.note((ctx.logtext("t262-" + arm).strip().splitlines() or ["?"])[-1])
    rc = ctx.sh("t262-cmp", [sys.executable, here / "t262.py", "cmp", ctx.dir / "t262-base.json", ctx.dir / "t262-head.json", base, head], timeout_s=3600)
    for l in ctx.logtext("t262-cmp").splitlines():
        if not l.startswith("  GAIN "):
            ctx.note(l[:220])
    if rc:
        ctx.log("RED test262: a new failure stands after reruns (or the head is off its expectations)")
    return rc == 0


# ------------------------------------------------------------------ real window (two passes)

def rw_driver() -> str:
    """The real-window driver: the batch checkout's own, or GATE_RW_DRIVER (an absolute path to a driver.py in
    another checkout) when the test equipment needs a fix the candidate does not carry. The batch checkout stays
    untouched (its preflight requires it clean) and the run's times.txt names the driver it used."""
    d = os.environ.get("GATE_RW_DRIVER", "")
    return d if d else "tools/real_window/driver.py"


def rw_pass(ctx, k: int) -> str:
    """One real-window pass. Returns "ok", "red: ..." or "held: ...". Never wakes the display, never
    clicks, never dismisses a dialog; holds instead."""
    b, lock = ctx.batch, ctx.store.lock
    while True:
        ctx.wait_lock("rw%d" % k)
        ctx.wait_load("rw%d" % k)
        ctx.wait_hid("rw%d" % k)
        if load1() < ctx.load_max and not lock.exists():
            break
    pf = subprocess.run([str(ctx.store.hwdrive_pre), "preflight"], capture_output=True, text=True, encoding="utf-8").stdout
    try:
        pfj = json.loads(pf)
    except ValueError:
        return "held: hwdrive-pre preflight gave no JSON"
    if pfj.get("display_asleep") is not False or pfj.get("screen_locked") is not False:
        return "held: display asleep or screen locked (%s); not started, not woken" % pf.strip()
    try:
        lock.mkdir()
    except FileExistsError:
        return rw_pass(ctx, k)
    out = ctx.dir / ("rw%d" % k)
    try:
        driver = rw_driver()
        ctx.log("START rw%d idle=%ds load %.2f preflight awake/unlocked driver %s" % (k, hid_idle_s(), load1(), driver))
        with open(ctx.dir / "logs" / ("rw%d.log" % k), "w", encoding="utf-8") as f:
            p = subprocess.Popen([sys.executable, driver, "--app", str(ctx.dir / "bins/hiwave-th"), "--out", str(out)],
                                 cwd=str(ctx.wt), env={**os.environ, "HIWAVE_TEST_HOOKS": "1"}, stdout=f, stderr=subprocess.STDOUT,
                                 start_new_session=True)
            try:
                rc = p.wait(timeout=7200)
            finally:
                try:  # only our own process group: the driver and what it started
                    os.killpg(p.pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
    finally:
        lock.rmdir()
    log = ctx.logtext("rw%d" % k)
    if "STOP (HID safety)" in log:
        return "held: " + hid_stop_reason(log)
    try:
        d = json.loads((out / "result.json").read_text(encoding="utf-8"))
    except (OSError, ValueError) as e:
        return "red: result.json unreadable (%s)" % e
    seat, tally = d.get("seat") or {}, d.get("tally") or {}
    total = sum(v for t, v in tally.items() if t in ("PASS", "FAIL", "NOT RUN"))
    ctx.note("rw%d rc %d tally %s" % (k, rc, tally))
    bad = rw_invalid(b, d)
    if bad:
        return "red: INVALID pass (seat %s; %s)" % (seat, bad)
    for line in rw_fail_notes(k, d):  # only a valid pass's FAILs are worth a judgement
        ctx.log(line)
    return "ok"


def rw_fail_notes(k: int, result: dict) -> list[str]:
    """A valid pass can still fail a check that no known blocker explains: one NOTE-JUDGE line each."""
    return ["NOTE-JUDGE rw%d: %s FAIL (%s): %s" % (k, a.get("check"), a.get("name"), str(a.get("detail"))[:160])
            for a in result.get("assertions") or [] if a.get("status") == "FAIL" and not a.get("blocked_by")]


def replay_verdict(site: str, frames: dict, cuts: dict | None = None) -> tuple[bool, str]:
    """(identical, the times.txt line) for `gate.py replay`: frames maps (arm, k) to a frame hash or MISSING;
    `cuts` maps (arm, k) to why that capture's settle was cut short (BOARD-CUTSHORT): any makes the replay
    NOT COMPARABLE, neither identical nor a mover."""
    cut = {k: v for k, v in (cuts or {}).items() if v}
    if cut and all(k[0] != "base" for k in cut) and not all(capture_settle.is_memory_cut(v) for v in cut.values()):
        return False, "NOTE-JUDGE replay %s: %s (base settled; %s) -> bisect with --member and judge" % (
            site, capture_settle.CAND_ONLY, "; ".join("%s%d %s" % (k[0], k[1], v) for k, v in sorted(cut.items())))
    if cut:
        return False, "NOTE replay %s: NOT COMPARABLE (settle cut short: %s) -> rerun the replay on an idle machine" % (
            site, "; ".join("%s%d %s" % (k[0], k[1], v) for k, v in sorted(cut.items())))
    same = len(set(frames.values())) == 1 and "MISSING" not in frames.values()
    if same:
        return True, "NOTE replay %s: base x2 = head x2 byte-identical (%s) -> a live variant, not a mover" % (site, next(iter(frames.values())))
    return False, "NOTE-JUDGE replay %s: frames differ on replay %s -> bisect with --member and judge vs Chrome 148" % (
        site, {"%s%d" % k: v for k, v in frames.items()})


def rw_smoke_checks(path: Path = Path(__file__).resolve().parent / "rw_smoke.txt") -> list[str]:
    """The smoke set's check ids, in file order."""
    return [l.split()[0] for l in path.read_text(encoding="utf-8").splitlines() if l.strip() and not l.startswith("#")]


def rw_invalid(b, d: dict) -> str:
    """Why a pass is not a valid measurement, or "". Full: the seat awake and unlocked and every assertion counted
    (rw_total). Smoke: the seat, every smoke check present, and none of its assertions NOT RUN."""
    seat, tally = d.get("seat") or {}, d.get("tally") or {}
    if seat.get("display_asleep") is not False or seat.get("screen_locked") is not False:
        return "display asleep or screen locked"
    if getattr(b, "rw_set", "full") == "smoke":
        ran = {a.get("check") for a in d.get("assertions") or []}
        missing = [c for c in rw_smoke_checks() if c not in ran]
        if missing:
            return "smoke checks missing: %s" % missing
        if tally.get("NOT RUN"):
            return "%d assertions NOT RUN" % tally["NOT RUN"]
        return ""
    total = sum(v for t, v in tally.items() if t in ("PASS", "FAIL", "NOT RUN"))
    return "" if total == b.rw_total else "tally total %d != %d" % (total, b.rw_total)


def hid_stop_reason(log: str) -> str:
    """The driver's `STOP (HID safety): {...}` line, said plainly: a window over the click point (named), or input."""
    for line in log.splitlines():
        if "STOP (HID safety)" not in line:
            continue
        try:
            d = json.loads(line[line.index("{"):])
        except ValueError:
            break
        if "window is over the point" in str(d.get("error", "")):
            return ("the driver stopped on HID safety: a window of %s (pid %s) is over the click point %s; "
                    "not touched, not retried" % (d.get("owner_name") or "?", d.get("owner") or "?", d.get("at")))
        return "the driver stopped on HID safety: %s; not retried" % (d.get("error") or "someone at the machine")
    return "the driver stopped on HID safety (someone at the machine); not retried"


# TEST-CADENCE: with rw_set "auto" (the default) a batch runs the full real-window set only when its diff touches
# one of these (the app, its window and input, the engine's thread and presenter protocol, the driver itself);
# every other batch runs SMOKE (startup included). The full set runs x2 in the nightly either way.
RW_FULL_PATHS = (
    "crates/hiwave-app/",
    "crates/hiwave-shell/",
    "crates/rustkit-viewhost/",
    "crates/rustkit-compositor/",
    "crates/rustkit-core/src/input.rs",
    "crates/rustkit-engine/src/content_thread.rs",
    "crates/rustkit-engine/src/page_protocol.rs",
    "crates/rustkit-engine/src/presenter.rs",
    "crates/rustkit-engine/src/text_input.rs",
    "crates/rustkit-engine/src/engine_input.rs",
    "crates/rustkit-engine/src/engine_forms.rs",
    "crates/rustkit-engine/src/engine_render.rs",
    "crates/rustkit-engine/src/engine_script_flush.rs",
    "crates/rustkit-engine/src/select_popup",      # select_popup*.rs
    "crates/rustkit-engine/src/tests/select_popup_tests.rs",
    "crates/rustkit-engine/src/tab_focus.rs",
    "crates/rustkit-engine/src/drag_drop.rs",
    "crates/rustkit-engine/src/window_scroll.rs",
    "crates/rustkit-engine/src/selection.rs",
    "crates/rustkit-engine/src/frame_stages.rs",
    "crates/rustkit-engine/src/wgate.rs",
    "tools/real_window/",
    "scripts/gate/rw_smoke.txt",
)
# Any Cargo.toml or Cargo.lock (a dependency or feature change reaches the app).
RW_FULL_NAMES = ("Cargo.toml", "Cargo.lock")
# rustkit-engine's input entry points live in engine_input.rs (split out of lib.rs). engine_input.rs is in
# RW_FULL_PATHS so every change to it runs the full real-window set; RW_ENGINE_LIB / rw_lib_hunks remain pinned
# to it so renames of the input entry points are still caught by the script-guard tests.
RW_ENGINE_LIB = "crates/rustkit-engine/src/engine_input.rs"
RW_ENGINE_LIB_FNS = ("scroll_view", "wheel_at", "wheel_phase_at", "focus_at_point", "mouse_down_at_point",
                     "mouse_move_at_point")
# Input handlers the entry points never call (R2 on #2007); the entry points' own callees are derived (rw_input_fns).
RW_ENGINE_LIB_HANDLERS = ("scroll_at", "click_at_point", "handle_text_key", "handle_key_up", "mouse_leave", "hover_feedback",
                          "set_scroll_offset", "focus_view", "note_input")
RW_CALL_DEPTH = 2


def rw_full_paths(paths) -> list[str]:
    """The changed paths that call for the full real-window set (lib.rs is judged by its hunks, rw_lib_hunks)."""
    return sorted(p for p in paths if any(p == r or p.startswith(r) for r in RW_FULL_PATHS)
                  or p.rsplit("/", 1)[-1] in RW_FULL_NAMES)


def fn_spans(text: str, names) -> dict:
    """{name: (first line, last line)} (1-based) of each `fn name` in Rust source, by brace depth from its line.
    A name found more than once spans from its first definition to its last one's end; an unbalanced body runs
    to the end of the file (the safe side)."""
    lines = text.splitlines()
    out = {}
    for name in names:
        pat = re.compile(r"\bfn\s+%s\b" % re.escape(name))
        for i, line in enumerate(lines):
            if not pat.search(line):
                continue
            depth, opened, end = 0, False, len(lines)
            for j in range(i, len(lines)):
                code = lines[j].split("//", 1)[0]
                depth += code.count("{") - code.count("}")
                opened = opened or "{" in code
                if opened and depth <= 0:
                    end = j + 1
                    break
                if not opened and code.rstrip().endswith(";"):
                    end = j + 1   # a declaration without a body
                    break
            lo, hi = out.get(name, (i + 1, end))
            out[name] = (min(lo, i + 1), max(hi, end))
    return out


def changed_new_lines(diff_u0: str) -> list[tuple[int, int]]:
    """[(first, last)] new-side line ranges of a `git diff -U0`; a pure deletion is the line it sits at."""
    out = []
    for m in re.finditer(r"^@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))? @@", diff_u0, re.M):
        start, count = int(m.group(1)), int(m.group(2) or "1")
        out.append((start, start + max(count, 1) - 1))
    return out


def rw_input_fns(text: str) -> list[str]:
    """The input functions of lib.rs: the entry points, the `self.<fn>(` calls in their bodies RW_CALL_DEPTH levels
    deep (only those defined in the file), and the named handlers."""
    lines = text.splitlines()
    found, frontier = list(RW_ENGINE_LIB_FNS), list(RW_ENGINE_LIB_FNS)
    for _ in range(RW_CALL_DEPTH):
        spans = fn_spans(text, frontier)
        calls = []
        for lo, hi in spans.values():
            calls += re.findall(r"\bself\.([A-Za-z_]\w*)\s*\(", "\n".join(lines[lo - 1:hi]))
        defined = fn_spans(text, sorted(set(calls) - set(found)))
        frontier = sorted(defined)
        found += frontier
    return found + [h for h in RW_ENGINE_LIB_HANDLERS if h not in found]


def rw_lib_hunks(diff_u0: str, head_text: str) -> list[str]:
    """The input functions of lib.rs (rw_input_fns) that a changed line falls inside. Fails closed: an entry point
    missing from the candidate's lib.rs (renamed or removed) is a hit of its own, so the batch runs the full set
    and the gate log says why."""
    missing = [f for f in RW_ENGINE_LIB_FNS if f not in fn_spans(head_text, (f,))]
    if missing:
        return ["entry point missing: %s" % f for f in missing]
    fns = rw_input_fns(head_text)
    spans = fn_spans(head_text, fns)
    ranges = changed_new_lines(diff_u0)
    return [f for f in fns if f in spans and any(a <= spans[f][1] and b >= spans[f][0] for a, b in ranges)]


def resolve_rw_set(ctx) -> str:
    """rw_set "auto" -> "full" or "smoke" from the batch's diff (base..HEAD); a diff that cannot be read is full."""
    b = ctx.batch
    if getattr(b, "rw_set", "full") != "auto":
        return b.rw_set
    try:
        paths = git(ctx, "diff", "--name-only", b.base, "HEAD").splitlines()
    except (RuntimeError, OSError) as e:
        ctx.note("real window: rw_set auto -> full (diff unreadable: %s)" % e)
        b.rw_set = "full"
        return "full"
    hits = rw_full_paths(paths)
    if RW_ENGINE_LIB in paths:
        try:
            fns = rw_lib_hunks(git(ctx, "diff", "-U0", b.base, "HEAD", "--", RW_ENGINE_LIB),
                               git(ctx, "show", "HEAD:" + RW_ENGINE_LIB))
        except (RuntimeError, OSError):
            fns = ["(diff unreadable)"]
        hits += ["%s: %s" % (RW_ENGINE_LIB, f) for f in fns]
    b.rw_set = "full" if hits else "smoke"
    ctx.note("real window: rw_set auto -> %s%s" % (b.rw_set, (" (%s)" % ", ".join(hits[:6])) if hits else
                                                    " (no app or event-loop path changed)"))
    return b.rw_set


def stage_realwindow(ctx) -> bool:
    # smoke: one pass of the smoke set (the driver reads HIWAVE_RW_CHECKS); full: every check, rw_passes passes
    if resolve_rw_set(ctx) == "smoke":
        os.environ["HIWAVE_RW_CHECKS"] = ",".join(rw_smoke_checks())
        passes = 1
        ctx.note("real window: SMOKE set, one pass: %s" % os.environ["HIWAVE_RW_CHECKS"])
    else:
        os.environ.pop("HIWAVE_RW_CHECKS", None)
        passes = ctx.batch.rw_passes
    for k in range(1, passes + 1):
        r = rw_pass(ctx, k)
        if r != "ok":
            ctx.log(("HELD rw%d: " if r.startswith("held") else "RED rw%d: ") % k + r)
            return False
    return True


# ------------------------------------------------------------------ the list

def stages(batch) -> list[tuple[str, str, object]]:
    """[(name, tier, fn)] in order; the batch runs those of its tier and below, minus `stages_skip`."""
    out = [("merge", "light", stage_merge), ("members", "light", stage_members)]
    rest = [("board", "full", stage_board), ("ab", "full", stage_ab), ("anim", "full", stage_anim), ("wpt", "full", stage_wpt), ("test262", "full", stage_test262)]
    if batch.linux_seat:  # LINUX-HEADLESS-OFFLOAD: the Linux verdict + the Mac-only tests replace headless + r1
        import linux
        # The engine stage goes after everything that does not need the verdict, so those stages overlap the
        # wait for it; then the counts (they read the verdict), then the real window.
        out += [(n, "light", suite(n, a, s)) for n, a, s in SUITES if n not in ("headless", "r1")]
        out += [("scripts", "light", stage_scripts), ("builds", "light", stage_builds), ("campaign", "light", stage_campaign)]
        out += rest
        out += [("engine", "light", lambda ctx: linux.stage_engine(ctx, git(ctx, "rev-parse", "HEAD^{tree}"))),
                ("counts", "light", stage_counts)]
    else:
        out += [(n, "light", suite(n, a, s)) for n, a, s in SUITES]
        out += [("scripts", "light", stage_scripts), ("builds", "light", stage_builds), ("counts", "light", stage_counts),
                ("campaign", "light", stage_campaign)]
        out += rest
    out += [("realwindow", "full", stage_realwindow)]
    tiers = ("light",) if batch.tier == "light" else ("light", "full")
    return [s for s in out if s[1] in tiers and s[0] not in batch.stages_skip]


def is_ancestor(wt: Path, a: str, b: str) -> bool:
    """`a` is `b` or an ancestor of it in the checkout `wt` (both must be present)."""
    return subprocess.run(["git", "-C", str(wt), "merge-base", "--is-ancestor", a, b], capture_output=True).returncode == 0


def fetch_pull(wt: Path, pr: int) -> bool:
    """git fetch origin pull/N/head into the checkout; True when it worked."""
    return subprocess.run(["git", "-C", str(wt), "fetch", "-q", "origin", "pull/%d/head" % pr], capture_output=True).returncode == 0


def pr_ancestor(wt: Path, pr: int):
    """An `ancestor(a, b)` for member #pr that fetches pull/N/head when `b` is not in the checkout yet: a seat's nits
    pushed after the worktree last fetched are exactly the later head `gated_head` is for (#1786 R1)."""
    def ancestor(a: str, b: str) -> bool:
        return is_ancestor(wt, a, b) or (fetch_pull(wt, pr) and is_ancestor(wt, a, b))
    return ancestor


def head_accepted(m, live: str, ancestor) -> bool:
    """The live pull head stands for the batch file's head: the same commit, or (a member with `gated_head = true`)
    a later head the file's head is an ancestor of. A seat pushed nits after the cut (#1773 in 196, #1754 in 197):
    the file's head is what was reviewed and gated, and the newer commits stay on the PR for a later batch."""
    if live == m.head:
        return True
    return bool(getattr(m, "gated_head", False) and live and ancestor(m.head, live))


def pull_head(wt: Path, pr: int) -> str:
    """The sha origin's pull/N/head names now (git ls-remote: no GitHub API), or "" when it cannot be read."""
    r = subprocess.run(["git", "-C", str(wt), "ls-remote", "origin", "refs/pull/%d/head" % pr],
                       capture_output=True, text=True, encoding="utf-8")
    return (r.stdout.split() or [""])[0] if r.returncode == 0 else ""


def pull_head_problems(members, head_of, ancestor_for=lambda pr: (lambda a, b: False)) -> list[str]:
    """--offline skips the GitHub API (live head, labels, reviews), not git: the merge stage still fetches
    pull/N/head and stops unless it is the batch file's head. Preflight catches a head that moved after the
    cut, before base gate 0 and the base capture build (batch 188 try 1, 2026-12-07). `head_of(pr)` gives the
    live pull head ("" when unreadable: the merge stage's fetch reports that one)."""
    probs = []
    for m in members:
        live = head_of(m.pr)
        if live and not head_accepted(m, live, ancestor_for(m.pr)):
            probs.append("#%d pull/%d/head is %s, not the batch file's %s (--offline does not skip this: "
                         "the merge stage fetches the live head)" % (m.pr, m.pr, live[:8], m.short))
    return probs


def preflight(ctx, prune_older_than_s: float = 6 * 3600) -> list[str]:
    """Everything that must hold before launch; returns the problems (empty = go). Prunes the checkout's
    deps/*.o and stale incremental dirs first, then checks the disk floor."""
    b, probs = ctx.batch, []
    from store import missing
    probs += missing(ctx.store.inputs(b, b.tier))
    if not (ctx.wt / ".git").exists():
        probs.append("worktree %s is not a checkout" % ctx.wt)
        return probs
    if git(ctx, "status", "--porcelain"):
        probs.append("worktree is dirty")
    merged = "merge" in ctx.state().get("done", []) and getattr(ctx, "resume_after_merge", False)
    if merged:  # a resume past the merge stage: HEAD is this run's candidate, checked against the dry run below
        pass
    elif git(ctx, "rev-parse", "HEAD", check=False) != b.base:
        probs.append("worktree HEAD is not the base %s" % b.base[:8])
    if git(ctx, "rev-parse", "%s^{tree}" % b.base, check=False) != b.base_tree:
        probs.append("base %s does not have tree %s" % (b.base[:8], b.base_tree[:8]))
    for m in b.members:
        if git(ctx, "cat-file", "-t", m.head, check=False) != "commit":
            probs.append("#%d head %s is not fetched (git fetch origin pull/%d/head)" % (m.pr, m.short, m.pr))
    if not probs:
        plan = plan_trees(ctx.wt, b.base, b.members)
        bad = [p for p in plan if p[1] is None]
        if bad:
            probs.append("dry run: #%d conflicts: %s" % (bad[0][0], bad[0][2][:300]))
        else:
            (ctx.dir / "plan.json").write_text(json.dumps({"trees": {str(p): t for p, t, _ in plan}}, indent=1), encoding="utf-8")
            if merged and git(ctx, "rev-parse", "HEAD^{tree}", check=False) != plan[-1][1]:
                probs.append("resume past merge: HEAD tree is not the dry run's candidate tree %s" % plan[-1][1][:8])
            ctx.note("dry run clean: %s" % " / ".join("#%d %s%s" % (p, t[:8], "" if d == "clean" else " (%s)" % d) for p, t, d in plan))
    if ctx.offline:
        probs += pull_head_problems(b.members, lambda pr: pull_head(ctx.wt, pr), lambda pr: pr_ancestor(ctx.wt, pr))
    else:
        for m in b.members:
            try:
                live = gh_pr(m.pr)
            except RuntimeError as e:
                probs.append(str(e))
                continue
            if not head_accepted(m, live["head"], pr_ancestor(ctx.wt, m.pr)):
                probs.append("#%d live head %s is not the reviewed %s" % (m.pr, live["head"][:8], m.short))
            if live["base"] != "develop":
                probs.append("#%d is based on %s, not develop" % (m.pr, live["base"]))
            if "no-check" in live["labels"]:
                probs.append("#%d carries no-check" % m.pr)
            # R1 and R2 come from the reviews (review.check below); r1-clear and r2-pass are display-only labels.
            try:
                import review
                anc = lambda s, h: subprocess.run(["git", "-C", str(ctx.wt), "merge-base", "--is-ancestor", s, h],
                                                  capture_output=True).returncode == 0
                probs += review.check(m, review.gh_review_doc(m.pr), anc, develop_merge=lambda c: review.is_develop_merge(ctx.wt, c),
                                      after=lambda s, h: review.commits_after(ctx.wt, s, h))
            except (RuntimeError, ValueError) as e:
                probs.append("#%d review check: %s" % (m.pr, e))
    try:
        flaky.load()
    except flaky.FlakyListError as e:
        probs.append(str(e))
    try:
        ctx.rulings()
    except rulings.RulingsError as e:
        probs.append(str(e))
    st = ctx.state()
    if st.get("config") != b.digest and st.get("done"):
        probs.append("run dir %s holds state from another config (%s); use a fresh run dir" % (ctx.dir, st.get("config")))
    if not ctx.dry and (ctx.wt / "target").is_dir():
        prune_target(ctx.wt / "target", prune_older_than_s, ctx.note)
    free = disk_free_gb(ctx.wt)
    ctx.note("disk free %d GB (floor %d)" % (free, b.disk_floor_gb))
    if free < b.disk_floor_gb:
        probs.append("disk %d GB free < %d after the prune" % (free, b.disk_floor_gb))
    return probs
