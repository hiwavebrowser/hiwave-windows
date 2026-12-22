#!/usr/bin/env python3
"""The pre-merge smoke: the per-PR check on Aftermath, posted as the commit status `aftermath-smoke`.

paths.py decides what runs: `lane` (a lane job) builds and runs the suites, then queues `window` as a serial job for
startup and the real-window SMOKE set. Rules and deadlines: docs/GATES.md (Pre-merge smoke).
"""
from __future__ import annotations

import argparse
import json
import os
import re
import shlex
import shutil
import signal
import subprocess
import sys
import time
import uuid
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import paths  # noqa: E402

REPO_SLUG = os.environ.get("SMOKE_REPO", "hiwavebrowser/hiwave-macos")
CONTEXT = "aftermath-smoke"
STARTUP_CHECK = "a2_chrome_boots"
HID_IDLE_S = 180
DISK_FLOOR_GB = int(os.environ.get("SMOKE_DISK_FLOOR_GB", "150"))
LANE_DEADLINE_S = int(os.environ.get("SMOKE_LANE_DEADLINE_S", "5400"))     # the whole lane phase
WINDOW_WAIT_S = int(os.environ.get("SMOKE_WINDOW_WAIT_S", "5400"))         # every wait in the window phase, together
DRIVER_S = int(os.environ.get("SMOKE_DRIVER_S", "1800"))
# The dev profile shares its build with the suites' (deps are opt-level 2); SMOKE_APP_PROFILE=parity for opt 3.
APP_PROFILE = os.environ.get("SMOKE_APP_PROFILE", "dev")
APP_BUILD = "build --profile %s -p hiwave-app --features rustkit,test-hooks" % APP_PROFILE
PASSED = re.compile(r"^test result: \w+\. (\d+) passed; (\d+) failed", re.M)
RESULT = re.compile(r"^test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored", re.M)
LOCAL_SHARE = float(os.environ.get("SMOKE_LOCAL_SHARE", "0.15"))   # the smoke's own shard starts after the small suites
SHARD_START_S = int(os.environ.get("SMOKE_SHARD_START_S", "120"))   # a shard no lane took by then runs here


class Deadline(Exception):
    pass


def say(msg: str) -> None:
    print("[%s] %s" % (time.strftime("%H:%M:%S"), msg), flush=True)


def git(wt: Path, *args, check=True) -> str:
    return subprocess.run(["git", "-C", str(wt), *args], capture_output=True, text=True, check=check, encoding="utf-8").stdout.strip()


def post(sha: str, state: str, desc: str, enabled: bool) -> None:
    """The `aftermath-smoke` commit status on the PR head (description cut to GitHub's 140 characters)."""
    say("STATUS %s %s: %s" % (CONTEXT, state, desc))
    if not enabled:
        return
    r = subprocess.run(["gh", "api", "-X", "POST", "repos/%s/statuses/%s" % (REPO_SLUG, sha),
                        "-f", "state=%s" % state, "-f", "context=%s" % CONTEXT, "-f", "description=%s" % desc[:140]],
                       capture_output=True, text=True, encoding="utf-8")
    if r.returncode:
        say("status post failed: %s" % (r.stderr.strip()[:200]))


def wallclock(timeout_s: int, argv: list) -> list:
    w = Path.home() / ".claude/bin/wallclock"
    return [str(w), str(timeout_s), *argv] if w.exists() else argv


def run(cmd: list, log: Path, cwd: Path, env: dict, timeout_s: int) -> tuple[int, float]:
    """(rc, seconds); Deadline after timeout_s, with the command's own process group stopped."""
    t0 = time.time()
    with open(log, "w", encoding="utf-8") as f:
        argv = wallclock(timeout_s, cmd)
        p = subprocess.Popen(argv, cwd=str(cwd), env=env, stdout=f, stderr=subprocess.STDOUT, start_new_session=True)
        try:   # wallclock stops it first when present; this is the backstop
            rc = p.wait(timeout=timeout_s + (60 if argv is not cmd else 0))
        except BaseException as e:   # a timeout, or the job itself being stopped
            try:
                os.killpg(p.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            p.wait()
            if isinstance(e, subprocess.TimeoutExpired):
                raise Deadline("%s passed its %ds limit" % (" ".join(cmd[:4]), timeout_s)) from None
            raise
    return rc, time.time() - t0


def mins(s: float) -> str:
    return "%dm%02ds" % (s // 60, s % 60)


def save(out: Path, st: dict) -> None:
    (out / "smoke.json").write_text(json.dumps(st, indent=1), encoding="utf-8")


# ------------------------------------------------------------------ lane phase

def tests_run(log: Path) -> int:
    """passed + failed over every `test result:` line in a cargo test log; a target with no harness (`harness =
    false`: its own main, no result line) counts as one when cargo carried on past it."""
    blocks = re.split(r"^\s+Running ", log.read_text(errors="replace", encoding="utf-8"), flags=re.M)
    n = sum(int(p) + int(f) for p, f in PASSED.findall(blocks[0]))
    for b in blocks[1:]:
        found = PASSED.findall(b)
        n += sum(int(p) + int(f) for p, f in found) if found else 1
    return n


def metadata(wt: Path, env: dict) -> dict:
    r = subprocess.run(["cargo", "metadata", "--format-version", "1", "--no-deps"], cwd=str(wt), env=env,
                       capture_output=True, text=True, timeout=300, encoding="utf-8")
    if r.returncode:
        raise RuntimeError("cargo metadata rc %d: %s" % (r.returncode, r.stderr.strip()[:200]))
    return json.loads(r.stdout)


def lane(a) -> int:
    t0 = time.time()
    wt, out = Path(a.wt), Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    (out / "logs").mkdir(exist_ok=True)
    git(wt, "fetch", "-q", "origin", "+develop:refs/remotes/origin/develop")
    git(wt, "fetch", "-q", "origin", "pull/%d/head" % a.pr)   # alone, so FETCH_HEAD is the PR head
    sha = git(wt, "rev-parse", "FETCH_HEAD")
    if a.sha and a.sha != sha:
        say("pull/%d/head is %s, not the asked %s: stopping" % (a.pr, sha[:8], a.sha[:8]))
        if len(a.sha) == 40:   # a push landed after the poller queued this head: its `pending` must not stay
            post(a.sha, "error", "superseded by %s before the smoke started; not run" % sha[:8], a.post)
        return 2
    a.posted_sha = sha
    git(wt, "checkout", "-q", "--detach", sha)
    base = git(wt, "merge-base", "origin/develop", sha)
    st = {"pr": a.pr, "sha": sha, "base": base, "start": t0, "run_id": uuid.uuid4().hex, "results": []}
    post(sha, "pending", "running: build and suites", a.post)
    env = {**os.environ, "CARGO_TARGET_DIR": str(a.target or wt / "target"), "CARGO_INCREMENTAL": "0"}
    if os.environ.get("SMOKE_CARGO_JOBS"):
        env["CARGO_BUILD_JOBS"] = os.environ["SMOKE_CARGO_JOBS"]
    pl = paths.plan(paths.changed(wt, base, sha), wt, metadata=metadata(wt, env))
    st["plan"] = {k: pl[k] for k in ("stages", "smoke", "tip_gate", "workspace", "touched", "suites")}
    save(out, st)
    say("plan: smoke %s; tip gate %s; suites %s" % (pl["smoke"], pl["tip_gate"], [s["crate"] for s in pl["suites"]]))
    if not pl["smoke"]:
        post(sha, "success", "CI only (docs/scripts paths); tip gate: %s" % (", ".join(pl["tip_gate"]) or "none"), a.post)
        return 0
    free = shutil.disk_usage(wt).free // (1 << 30)
    if free < DISK_FLOOR_GB:
        post(sha, "failure", "not run: %d GB free < %d" % (free, DISK_FLOOR_GB), a.post)
        return 2
    window_tests = [s for s in pl["suites"] if s["window_args"]]
    window = [c for c in ("startup", "realwindow") if c in pl["smoke"]]
    steps = [("app", shlex.split(APP_BUILD), None)] if window else []
    steps += [("test-%s" % s["crate"], shlex.split(s["args"]), s["crate"]) for s in pl["suites"] if s["args"] and s.get("shards", 1) < 2]
    steps += [("build-window-%s" % s["crate"], shlex.split(s["window_args"]) + ["--no-run"], None) for s in window_tests]
    failed, total = [], 0
    sharded = [start_sharded(s, wt, out, env, t0, st["run_id"]) for s in pl["suites"] if s["args"] and s.get("shards", 1) >= 2]
    for name, cmd, crate in steps:
        left = LANE_DEADLINE_S - (time.time() - t0)
        if left <= 0:
            raise Deadline("lane deadline %ds passed before %s" % (LANE_DEADLINE_S, name))
        log = out / "logs" / (name + ".log")
        rc, secs = run(["nice", "-n", "10", "cargo", *cmd], log, wt, env, int(left))
        n = tests_run(log) if crate else None
        st["results"].append({"step": name, "cmd": " ".join(cmd), "rc": rc, "wall_s": round(secs), "tests": n})
        save(out, st)
        say("%s rc %d in %s%s" % (name, rc, mins(secs), "" if n is None else ", %d tests" % n))
        if rc:
            failed.append(name)
        elif crate and crate in pl["touched"] and n == 0:
            failed.append("%s (0 tests ran)" % name)   # a touched crate whose suite ran nothing proves nothing
        total += n or 0
    for h in sharded:   # heavy suites: their lane shards ran while the steps above did (docs/GATES.md)
        ts = time.time()
        n, bad = finish_sharded(h, wt, out, env, t0)
        st["results"].append({"step": "test-%s" % h["crate"], "sharded": True, "tests": n, "failed": bad,
                              "wall_s": round(time.time() - ts)})
        save(out, st)
        failed += bad
        if h["crate"] in pl["touched"] and n == 0:
            failed.append("test-%s (0 tests ran)" % h["crate"])
        total += n
    if not failed and pl["suites"] and total == 0 and not window_tests:
        failed.append("suites (0 tests ran)")
    if failed:
        post(sha, "failure", "FAIL %s (%s)" % (", ".join(failed), mins(time.time() - t0)), a.post)
        return 1
    if not window and not window_tests:
        post(sha, "success", "%d tests green in %s; tip gate: %s" % (
            total, mins(time.time() - t0), ", ".join(pl["tip_gate"]) or "none"), a.post)
        return 0
    if window:
        bins = out / "bins"
        bins.mkdir(exist_ok=True)
        shutil.copy2(Path(env["CARGO_TARGET_DIR"]) / ("debug" if APP_PROFILE == "dev" else APP_PROFILE) / "hiwave", bins / "hiwave-th")
    st["window"] = ([STARTUP_CHECK] + (rw_smoke_checks() if "realwindow" in window else [])) if window else []
    st["window_tests"] = [s["window_args"] for s in window_tests]
    st["target"] = env["CARGO_TARGET_DIR"]
    st["lane_s"], st["lane_tests"] = round(time.time() - t0), total
    save(out, st)
    post(sha, "pending", "%d tests green in %s; real window queued" % (total, mins(st["lane_s"])), a.post)
    return 0 if getattr(a, "lane_only", False) else queue_window(a, out)


def partition(names: list[str], k: int, local_share: float = 0.0) -> list[list[str]]:
    """k shards of full test names (run with --exact: a substring filter like `console` matched most of the suite),
    grouped by top-level module. Shard 0 (the smoke's own, which starts after the small suites) gets local_share of
    the tests, the lane shards an even split of the rest; groups go largest first to the shard furthest under."""
    groups = {}
    for n in names:
        groups.setdefault(n.split("::", 1)[0], []).append(n)
    target = [len(names) * local_share] + [len(names) * (1 - local_share) / (k - 1)] * (k - 1) if k > 1 else [len(names)]
    shards = [[] for _ in range(k)]
    for _, members in sorted(groups.items(), key=lambda g: (-len(g[1]), g[0])):
        i = max(range(k), key=lambda j: (target[j] - len(shards[j]), -j))
        shards[i].extend(members)
    return [shards[0]] + [sh for sh in shards[1:] if sh]   # an empty lane shard would run every test (--exact, no names)


def counted(log: Path) -> int:
    """passed + failed + ignored over a log's `test result:` lines."""
    return sum(int(a) + int(b) + int(c) for a, b, c in RESULT.findall(log.read_text(errors="replace", encoding="utf-8")))


def cargo_env(wt: Path) -> str:
    """export lines for .cargo/config.toml [env] (RUST_MIN_STACK): cargo sets it only for what it runs itself."""
    import tomllib
    try:
        table = tomllib.loads((wt / ".cargo/config.toml").read_text(encoding="utf-8")).get("env", {})
    except (OSError, tomllib.TOMLDecodeError):
        return ""
    vals = {k: (v.get("value") if isinstance(v, dict) else v) for k, v in table.items()}
    return "".join("export %s=%s\n" % (k, shlex.quote(str(v))) for k, v in vals.items() if v is not None)


SHARDS: dict[str, str] = {}   # lane shard job name -> its test binary, for stop_shards


def start_sharded(s: dict, wt: Path, out: Path, env: dict, t0: float, run_id: str = "") -> dict:
    """Build the crate's tests once and queue lib-test shards 1..N-1 as lane jobs on that binary (read-only)."""
    crate, k = s["crate"], s["shards"]
    log = out / "logs" / ("build-%s.log" % crate)
    cmd = shlex.split(s["args"]) + ["--no-run", "--message-format=json-render-diagnostics"]
    with open(log, "w", encoding="utf-8") as f:
        r = subprocess.run(["nice", "-n", "10", "cargo", *cmd], cwd=str(wt), env=env, stdout=subprocess.PIPE, stderr=f,
                           text=True, timeout=max(60, LANE_DEADLINE_S - (time.time() - t0)), encoding="utf-8")
    if r.returncode:
        return {"crate": crate, "bad": ["build-%s rc %d" % (crate, r.returncode)]}
    lib_bin, others, pkg_dir = None, [], None
    for line in r.stdout.splitlines():
        try:
            m = json.loads(line)
        except ValueError:
            continue
        # `cargo test -p <crate>` builds test executables for that crate only
        if m.get("reason") == "compiler-artifact" and m.get("executable") and (m.get("profile") or {}).get("test"):
            pkg_dir = Path(m["manifest_path"]).parent
            if "lib" in m["target"]["kind"]:
                lib_bin = m["executable"]
            else:
                others.append(m["executable"])
    if not lib_bin:
        return {"crate": crate, "bad": ["build-%s: no lib test binary" % crate]}
    names = [l[:-len(": test")] for l in subprocess.run([lib_bin, "--list", "--format", "terse"], cwd=str(pkg_dir),
             capture_output=True, text=True, timeout=120, encoding="utf-8").stdout.splitlines() if l.endswith(": test")]
    parts = partition(names, k, LOCAL_SHARE)
    q = qdir_of() / "lanes"
    renv = cargo_env(wt) + "export CARGO_MANIFEST_DIR=%s CARGO_PKG_NAME=%s\n" % (shlex.quote(str(pkg_dir)), shlex.quote(crate))
    jobs, sha = [], git(wt, "rev-parse", "HEAD")
    for i, filt in enumerate(parts):
        name = shard_name(out, run_id, crate, i)
        body = "#!/bin/bash\n# %s: shard %d/%d of %s's lib tests for the pre-merge smoke (smoke.py)\n%scd %s || exit 4\n%sexec %s --exact %s\n" % (
            name, i + 1, len(parts), crate, shard_preflight(name, wt, sha, lib_bin), shlex.quote(str(pkg_dir)), renv,
            shlex.quote(lib_bin), " ".join(shlex.quote(f) for f in filt))
        (out / (name + ".sh")).write_text(body, encoding="utf-8")
        if i:
            tmp = q / (name + ".cmd.tmp")
            tmp.write_text(body, encoding="utf-8")
            tmp.rename(q / (name + ".cmd"))
            SHARDS[name] = lib_bin
        jobs.append((name, filt))
    say("%s: %d lib tests in %d shards (%s); %d other test targets here" % (
        crate, len(names), len(parts), ", ".join(str(len(f)) for _, f in jobs), len(others)))
    return {"crate": crate, "bad": [], "jobs": jobs, "others": others, "pkg_dir": pkg_dir, "queued_at": time.time()}


def shard_name(out: Path, run_id: str, crate: str, i: int) -> str:
    """The run id keeps two smokes of one head (a rerun) from stopping each other's shards."""
    return "%s-%s-%s-s%d" % (out.name, run_id[:8], crate, i)


def shard_preflight(name: str, wt: Path, sha: str, exe: str) -> str:
    """A shard reads fixtures from the checkout at run time: a checkout gone or moved to another commit
    (a later job re-cloned it) fails the shard at once instead of failing its tests one by one."""
    q = shlex.quote
    return ("[ \"$(git -C %s rev-parse HEAD 2>/dev/null)\" = %s ] || { echo %s; exit 4; }\n"
            "[ -x %s ] || { echo %s; exit 4; }\n") % (
        q(str(wt.resolve())), sha, q("smoke shard %s: checkout %s is missing or no longer at %s; not run" % (name, wt, sha[:8])),
        q(exe), q("smoke shard %s: test binary %s is missing; not run" % (name, exe)))


def stop_shards() -> list[str]:
    """A stopped smoke takes its lane shards with it: queued ones leave the queue, and running ones get SIGTERM
    by the pid in running/<name>.pid, only when that pid is still this shard (bash on its .cmd or its binary)."""
    lanes, said = qdir_of() / "lanes", []
    for name, exe in list(SHARDS.items()):
        try:
            (lanes / (name + ".cmd")).unlink()
            said.append("%s unqueued" % name)
            continue
        except FileNotFoundError:
            pass
        pf = lanes / "running" / (name + ".pid")
        for _ in range(5):   # the runner moves the .cmd before it writes the pid file
            if pf.exists() or not (lanes / "running" / (name + ".cmd")).exists():
                break
            time.sleep(1)
        try:
            pid = int(pf.read_text(encoding="utf-8").split()[1])
            cmd = subprocess.run(["ps", "-o", "command=", "-p", str(pid)], capture_output=True, text=True, encoding="utf-8").stdout
        except (OSError, IndexError, ValueError):
            continue
        if "/running/%s.cmd" % name in cmd or cmd.startswith(exe):
            try:
                os.kill(pid, signal.SIGTERM)
                said.append("%s pid %d stopped" % (name, pid))
            except ProcessLookupError:
                pass
    SHARDS.clear()
    return said


def finish_sharded(h: dict, wt: Path, out: Path, env: dict, t0: float) -> tuple[int, list[str]]:
    """Run shard 0 and the other test targets here, take back shards no lane started, collect the rest."""
    if h["bad"]:
        return 0, h["bad"]
    crate, jobs, others, pkg_dir, ts = h["crate"], h["jobs"], h["others"], h["pkg_dir"], h["queued_at"]
    q = qdir_of() / "lanes"
    bad, n, times = [], 0, {}
    local = [jobs[0][0]]
    if jobs[0][1]:   # an empty shard 0 must not run: --exact with no names runs every test
        times[jobs[0][0]] = run(["bash", str(out / (jobs[0][0] + ".sh"))], out / "logs" / (jobs[0][0] + ".log"), wt, env,
                                int(LANE_DEADLINE_S - (time.time() - t0)))
    else:
        (out / "logs" / (jobs[0][0] + ".log")).write_text("", encoding="utf-8")
        times[jobs[0][0]] = (0, 0.0)
    for exe in others:   # integration tests: whole, here
        nm = "%s-%s" % (crate, Path(exe).name.rsplit("-", 1)[0])
        rc2, secs2 = run([exe], out / "logs" / (nm + ".log"), pkg_dir, {**env, "CARGO_MANIFEST_DIR": str(pkg_dir)},
                         int(LANE_DEADLINE_S - (time.time() - t0)))
        n += tests_run(out / "logs" / (nm + ".log"))
        if rc2:
            bad.append("%s rc %d" % (nm, rc2))
    for name, _ in jobs[1:]:   # a shard no lane started within SMOKE_SHARD_START_S: take it back and run it here
        cmd_f = q / (name + ".cmd")
        while cmd_f.exists() and time.time() - ts < SHARD_START_S:
            time.sleep(5)
        try:
            cmd_f.rename(out / (name + ".taken"))
        except OSError:
            continue
        local.append(name)
        times[name] = run(["bash", str(out / (name + ".sh"))], out / "logs" / (name + ".log"), wt, env,
                          int(LANE_DEADLINE_S - (time.time() - t0)))
    done = qdir_of() / "done"
    for name, _ in jobs[1:]:
        if name in local:
            continue
        lg = done / (name + ".log")
        while not re.search(r"^EXIT ", lg.read_text(errors="replace", encoding="utf-8") if lg.exists() else "", re.M):
            if time.time() - t0 > LANE_DEADLINE_S:
                raise Deadline("shard %s did not finish by the lane deadline" % name)
            time.sleep(10)
        text = lg.read_text(errors="replace", encoding="utf-8")
        shutil.copy2(lg, out / "logs" / (name + ".log"))
        m = re.search(r"^EXIT (\S+)", text, re.M)
        rc = int(m.group(1)) if m.group(1).isdigit() else 99
        st_ = re.search(r"^\[(\d{4}-\d\d-\d\d \d\d:\d\d:\d\d)\] START", text, re.M)
        en_ = re.search(r"^EXIT \S+ (\d{4}-\d\d-\d\d \d\d:\d\d:\d\d)", text, re.M)
        secs = (time.mktime(time.strptime(en_.group(1), "%Y-%m-%d %H:%M:%S")) -
                time.mktime(time.strptime(st_.group(1), "%Y-%m-%d %H:%M:%S"))) if st_ and en_ else -1
        times[name] = (rc, secs)
    for name, filt in jobs:
        rc, secs = times[name]
        got, want = counted(out / "logs" / (name + ".log")), len(filt)
        say("%s rc %d in %s, %d of %d tests%s" % (name, rc, mins(max(secs, 0)), got, want, " (here)" if name in local else " (lane)"))
        n += got
        if rc:
            bad.append("%s rc %d" % (name, rc))
        elif got != want:
            bad.append("%s ran %d of %d tests" % (name, got, want))
    return n, bad


def qdir_of() -> Path:
    return Path(os.environ.get("GATE_QUEUE_DIR") or Path(os.environ.get("GATE_STATE_DIR", Path.home() / "repos/gate-state")) / "queue")


def rw_smoke_checks() -> list[str]:
    return [l.split()[0] for l in (HERE / "rw_smoke.txt").read_text(encoding="utf-8").splitlines() if l.strip() and not l.startswith("#")]


def queue_window(a, out: Path) -> int:
    """The window phase as a serial-queue job: the real window never runs in a lane."""
    q = Path(os.environ.get("GATE_QUEUE_DIR") or Path(os.environ.get("GATE_STATE_DIR", Path.home() / "repos/gate-state")) / "queue")
    name = "%s-w" % out.name
    body = "#!/bin/bash\n# %s: the pre-merge smoke's real-window phase for #%d (scripts/gate/smoke.py)\n" % (name, a.pr)
    body += "export PATH=%s\n" % shlex.quote(os.environ.get("PATH", ""))
    body += "cd %s && %s %s window --out %s --wt %s%s%s\n" % (
        shlex.quote(str(a.wt)), shlex.quote(sys.executable), shlex.quote(str(HERE / "smoke.py")),
        shlex.quote(str(out)), shlex.quote(str(a.wt)), " --post" if a.post else "",
        "".join(" --remove-after %s" % shlex.quote(r) for r in (getattr(a, "remove_after", None) or [])))
    tmp = q / (name + ".cmd.tmp")
    tmp.write_text(body, encoding="utf-8")
    tmp.rename(q / (name + ".cmd"))
    a.window_queued = True   # the window job removes the --remove-after paths, not this phase
    say("queued the window phase as serial job %s" % name)
    return 0


# ------------------------------------------------------------------ window phase (serial queue)

def holder(share: Path, m: str) -> int | None:
    """The live pid gate.<m> names (gate_busy.sh's "<what> since <date> pid N"), or None."""
    try:
        last = (share / ("gate.%s" % m)).read_text(encoding="utf-8").split()
    except OSError:
        return None
    if len(last) >= 2 and last[-2] == "pid" and last[-1].isdigit():
        try:
            os.kill(int(last[-1]), 0)
            return int(last[-1])
        except OSError:
            pass
    return None


def timed_holds(share: Path, me: int | None = None) -> bool:
    """A live holder other than `me` of gate.busy / gate.handed (a timed run) or gate.smoke (another smoke)."""
    return any(holder(share, m) not in (None, me) for m in ("busy", "handed", "smoke"))


def lanes_running(qdir: Path) -> list[str]:
    """Lane jobs still alive (lanes/running/<name>.pid: "<slot> <pid>")."""
    out = []
    for f in (qdir / "lanes" / "running").glob("*.pid"):
        try:
            os.kill(int(f.read_text(encoding="utf-8").split()[-1]), 0)
            out.append(f.stem)
        except (OSError, ValueError, IndexError):
            pass
    return out


def mark(share: Path, m: str, what: str) -> None:
    f = share / ("gate.%s" % m)
    tmp = f.with_name(f.name + ".tmp.%d" % os.getpid())
    tmp.write_text("%s since %s pid %d\n" % (what, time.strftime("%F %T"), os.getpid()), encoding="utf-8")
    tmp.rename(f)


def unmark(share: Path, m: str) -> None:
    if holder(share, m) == os.getpid():
        (share / ("gate.%s" % m)).unlink(missing_ok=True)


def wait_for(cond, what: str, until: float, every: int = 30) -> None:
    """Poll cond() (a reason to wait, or "") until it clears; Deadline at `until`."""
    said = None
    while True:
        why = cond()
        if not why:
            return
        if time.time() >= until:
            raise Deadline("%s: still %s after the %ds window wait" % (what, why, WINDOW_WAIT_S))
        if why != said:
            say("waiting: %s" % why)
            said = why
        time.sleep(every)


def window(a) -> int:
    from runner import hid_idle_s, load1
    from store import Store
    out, store = Path(a.out), Store()
    st = json.loads((out / "smoke.json").read_text(encoding="utf-8"))
    sha, checks, run_id = st["sha"], st["window"], st["run_id"]
    a.posted_sha = sha
    share = Path(os.environ.get("GATE_BUSY_DIR", "/Users/Shared/hiwave-ci"))
    qdir = Path(os.environ.get("GATE_QUEUE_DIR") or Path(os.environ.get("GATE_STATE_DIR", Path.home() / "repos/gate-state")) / "queue")
    me, what = os.getpid(), "smoke-rw #%d" % st["pr"]
    t_wait = time.time()
    until = t_wait + WINDOW_WAIT_S
    try:
        # gate.smoke, the smoke's own marker (gate.busy means a timed run only): new lane jobs and CI jobs wait on it.
        while True:   # re-check it names us: another taker may race
            wait_for(lambda: "a timed run or another smoke holds the machine" if timed_holds(share, me) else "", "marker", until)
            mark(share, "smoke", what)
            if holder(share, "smoke") == me and not timed_holds(share, me):
                break
            unmark(share, "smoke")
        wait_for(lambda: ("lane jobs running: %s" % ",".join(lanes_running(qdir))) if lanes_running(qdir) else
                 "the real-window lock is held" if store.lock.exists() else
                 "load %.1f >= %g" % (load1(), store.load_max) if load1() >= store.load_max else
                 "HID idle %d s < %d" % (hid_idle_s(), HID_IDLE_S) if hid_idle_s() < HID_IDLE_S else "", "drain", until)
        pf = subprocess.run([str(store.hwdrive_pre), "preflight"], capture_output=True, text=True, timeout=60, encoding="utf-8").stdout
        try:
            pfj = json.loads(pf)
        except ValueError:
            pfj = {}
        if pfj.get("display_asleep") is not False or pfj.get("screen_locked") is not False:
            post(sha, "failure", "held: display asleep or screen locked; real window not run", a.post)
            return 3
        store.lock.mkdir()   # free a moment ago; gate.smoke keeps the lanes and CI from starting meanwhile
        t0 = time.time()
        try:
            return run_window(a, out, st, store, checks, run_id, t_wait, t0)
        finally:
            store.lock.rmdir()
    finally:
        unmark(share, "smoke")


def run_window(a, out: Path, st: dict, store, checks: list, run_id: str, t_wait: float, t0: float) -> int:
    sha, failed, timing = st["sha"], [], []
    env = {**os.environ, "CARGO_TARGET_DIR": st["target"], "CARGO_INCREMENTAL": "0"}
    for i, args in enumerate(st.get("window_tests", [])):   # integration tests that open a window, built in the lane
        rc, secs = run(["cargo", *shlex.split(args)], out / "logs" / ("window-test-%d.log" % i), Path(a.wt), env, DRIVER_S)
        n = tests_run(out / "logs" / ("window-test-%d.log" % i))
        say("window tests `%s` rc %d, %d tests in %s" % (args, rc, n, mins(secs)))
        if rc or n == 0:
            failed.append("window tests %s" % args.split(" --test ", 1)[-1])
    rw = out / ("rw-%s" % run_id)   # this run's own dir: an older result.json cannot be read as this run's
    if checks:
        shutil.rmtree(rw, ignore_errors=True)
        with open(out / "logs" / "rw.log", "w", encoding="utf-8") as f:
            p = subprocess.Popen([sys.executable, "tools/real_window/driver.py", "--app", str(out / "bins/hiwave-th"),
                                  "--out", str(rw), "--checks", ",".join(checks)],
                                 cwd=str(a.wt), env={**os.environ, "HIWAVE_TEST_HOOKS": "1"}, stdout=f,
                                 stderr=subprocess.STDOUT, start_new_session=True)
            try:
                drc = p.wait(timeout=DRIVER_S)
            except subprocess.TimeoutExpired:
                drc = None
            finally:
                try:   # our own process group only: the driver and what it started
                    os.killpg(p.pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
    total = time.time() - st["start"]
    st["window_wait_s"], st["window_s"], st["total_s"] = round(t0 - t_wait), round(time.time() - t0), round(total)
    save(out, st)
    if checks:
        if "STOP (HID safety)" in (out / "logs" / "rw.log").read_text(errors="replace", encoding="utf-8"):
            post(sha, "failure", "held: someone used the machine during the real window; not retried", a.post)
            return 3
        res = rw / "result.json"
        try:
            d = json.loads(res.read_text(encoding="utf-8")) if res.stat().st_mtime >= t0 else None
        except (OSError, ValueError):
            d = None
        if drc is None:
            failed.append("driver timed out after %ds" % DRIVER_S)
        elif d is None:
            failed.append("no result.json from this run (driver rc %s)" % drc)
        else:
            ran = {x.get("check") for x in d.get("assertions") or []}
            missing = [c for c in checks if c not in ran]
            bad = [x for x in d.get("assertions") or [] if x.get("status") == "FAIL"]
            # The driver's kind "timing" rows: a measured time over its limit, written only when the action happened
            # (expect_timed). Report-only here: the smoke follows lane builds, not a quiet window; the tip gate judges them.
            timing = sorted({x.get("check") for x in bad if x.get("kind") == "timing"})
            fails = sorted({x.get("check") for x in bad if x.get("kind") != "timing"})
            for x in bad:
                if x.get("kind") == "timing":
                    say("REPORT-ONLY timing FAIL %s: %s (%s)" % (x.get("check"), x.get("name"), x.get("detail")))
            rc_unexplained = drc and not bad   # the driver exits 1 for any FAIL, timing ones included
            if fails or missing or (d.get("tally") or {}).get("NOT RUN") or rc_unexplained:
                failed.append("real window FAIL %s%s%s" % (",".join(fails) or "-", "; missing %s" % ",".join(missing) if missing else "",
                                                          "; driver rc %d" % drc if rc_unexplained else ""))
    note = "; timing report-only: %s" % ",".join(timing) if timing else ""
    if failed:
        post(sha, "failure", "%s (%s)%s" % ("; ".join(failed), mins(total), note), a.post)
        return 1
    post(sha, "success", "%d tests + startup%s green in %s%s; tip gate: %s" % (
        st.get("lane_tests", 0), " + RW smoke" if len(checks) > 1 else "", mins(total), note,
        ", ".join(st["plan"]["tip_gate"]) or "none"), a.post)
    return 0


def guarded(fn, a) -> int:
    """Any exception or deadline posts failure: the status never stays pending."""
    a.posted_sha, a.window_queued = None, False
    try:
        return fn(a)
    except BaseException as e:   # noqa: BLE001  (KeyboardInterrupt / SIGTERM too)
        old = signal.signal(signal.SIGTERM, signal.SIG_IGN)   # a second SIGTERM must not cut the stop short
        try:
            say("%s: %s" % (type(e).__name__, e))
            for line in stop_shards():
                say(line)
            if a.posted_sha:
                post(a.posted_sha, "failure", "smoke %s stopped: %s: %s" % (a.cmd, type(e).__name__, str(e)[:80]), a.post)
        finally:
            signal.signal(signal.SIGTERM, old)
        return 2
    finally:
        if not a.window_queued:   # the last phase of this run: its own checkout, target and binaries go
            for r in getattr(a, "remove_after", None) or []:
                shutil.rmtree(r, ignore_errors=True)
                say("removed %s" % r)


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    ln = sub.add_parser("lane")
    ln.add_argument("--pr", type=int, required=True)
    ln.add_argument("--sha", help="stop unless pull/N/head is this commit")
    ln.add_argument("--wt", required=True, help="this job's own checkout")
    ln.add_argument("--out", required=True)
    ln.add_argument("--target", help="CARGO_TARGET_DIR (default <wt>/target)")
    ln.add_argument("--post", action="store_true", help="post the commit status (else print it only)")
    ln.add_argument("--lane-only", action="store_true", help="trial: stop after the lane phase, queue no window job")
    ln.add_argument("--remove-after", action="append", help="a path of this run's own to delete after its last phase")
    w = sub.add_parser("window")
    w.add_argument("--out", required=True)
    w.add_argument("--wt", required=True)
    w.add_argument("--post", action="store_true")
    w.add_argument("--remove-after", action="append", help="a path of this run's own to delete when it ends")
    pl = sub.add_parser("plan", help="print the plan for a PR's checkout without running anything")
    pl.add_argument("--wt", required=True)
    pl.add_argument("--base", required=True)
    pl.add_argument("--head", default="HEAD")
    pl.add_argument("--metadata", help="cargo metadata --format-version 1 --no-deps output")
    a = ap.parse_args(argv)
    if a.cmd == "plan":
        md = json.loads(Path(a.metadata).read_text(encoding="utf-8")) if a.metadata else None
        print(json.dumps(paths.plan(paths.changed(Path(a.wt), a.base, a.head), Path(a.wt), metadata=md), indent=1))
        return 0
    signal.signal(signal.SIGTERM, lambda *_: (_ for _ in ()).throw(SystemExit("SIGTERM")))
    return guarded(lane if a.cmd == "lane" else window, a)


if __name__ == "__main__":
    sys.exit(main())
