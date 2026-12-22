"""Run machinery: the run directory, the times log, per-stage timing, load / lock / HID waits, commands.

Every stage gets one line in timing.jsonl:
    {"stage", "start", "end", "wall_s", "load_wait_s", "lock_wait_s", "hid_wait_s", "run_s", "rc"}
where run_s = wall_s minus the three waits, so a batch's time splits into "the machine was busy",
"another seat held the real window", "someone was at the keyboard" and "the gate itself".
times.txt carries the human-readable lines the alarm (alarm.py) watches.

With `gate.py run --lanes` (lanes.py) some stages run side by side. A lane works through a copy of the run's Ctx
(`Ctx.for_lane`): its lines carry the lane's name, `(crates) START app1 ...`, and go to lanes/<lane>.txt as well;
its timing records carry "lane"; its commands run in their own process group so that a red in another lane can
stop them (`Cancelled`); and its per-command load gate is off, because the load is the other lanes'.
"""
from __future__ import annotations

import copy
import json
import os
import shlex
import shutil
import signal
import subprocess
import threading
import time
from pathlib import Path

ALARM_WORDS = ("RED ", "STOP", "GATE DONE", "HELD", "INVALID", "NOTE-JUDGE")


class Cancelled(Exception):
    """A lane's command was stopped (or not started) because another lane went red."""


def tree_groups(pid: int) -> set[int]:
    """The process groups of `pid` and everything descended from it, never this process's own group."""
    out = subprocess.run(["ps", "-axo", "pid=,ppid=,pgid="], capture_output=True, text=True, encoding="utf-8").stdout
    kids, pgid = {}, {}
    for line in out.splitlines():
        f = line.split()
        if len(f) == 3 and all(x.isdigit() for x in f):
            kids.setdefault(int(f[1]), []).append(int(f[0]))
            pgid[int(f[0])] = int(f[2])
    tree, todo = [pid], [pid]
    while todo:
        for k in kids.get(todo.pop(), []):
            tree.append(k)
            todo.append(k)
    return {pgid[x] for x in tree if x in pgid} - {os.getpgrp(), 0, 1}


def signal_groups(groups, sig) -> None:
    for g in groups:
        try:
            os.killpg(g, sig)
        except (ProcessLookupError, PermissionError):
            pass


def load1() -> float:
    try:
        return os.getloadavg()[0]
    except OSError:
        return 0.0


def hid_idle_s() -> int:
    """Seconds since the last keyboard / mouse input (macOS IOHIDSystem); a large number elsewhere."""
    try:
        out = subprocess.run(["ioreg", "-c", "IOHIDSystem"], capture_output=True, text=True, timeout=10, encoding="utf-8").stdout
    except (OSError, subprocess.TimeoutExpired):
        return 1 << 30
    for line in out.splitlines():
        if "HIDIdleTime" in line:
            try:
                return int(line.split("=")[-1].strip()) // 1_000_000_000
            except ValueError:
                break
    return 1 << 30


def disk_free_gb(path: Path) -> int:
    return shutil.disk_usage(path).free // (1 << 30)


def prune_target(target: Path, older_than_s: float, log=lambda s: None) -> dict:
    """CLAUDE.md working rule 5 plus stale incremental state: delete target/debug/deps/*.o, and every
    target/debug/incremental/<crate-hash> dir not touched for `older_than_s`. Only when no cargo job runs
    in this checkout (the caller's job)."""
    deps, inc = target / "debug" / "deps", target / "debug" / "incremental"
    n_o = n_inc = 0
    if deps.is_dir():
        for p in deps.iterdir():
            if p.suffix == ".o":
                p.unlink(missing_ok=True)
                n_o += 1
    cut = time.time() - older_than_s
    if inc.is_dir():
        for p in inc.iterdir():
            try:
                if p.stat().st_mtime < cut:
                    shutil.rmtree(p, ignore_errors=True)
                    n_inc += 1
            except OSError:
                pass
    r = {"deps_o_deleted": n_o, "incremental_dirs_deleted": n_inc}
    log("prune %s: %s" % (target, r))
    return r


class Ctx:
    def __init__(self, batch, store, run_dir: Path, dry: bool = False):
        self.batch, self.store, self.dir, self.dry = batch, store, Path(run_dir), dry
        self.dir.mkdir(parents=True, exist_ok=True)
        (self.dir / "logs").mkdir(exist_ok=True)
        (self.dir / "bins").mkdir(exist_ok=True)
        self.times = self.dir / "times.txt"
        self.timing = self.dir / "timing.jsonl"
        self.state_path = self.dir / "state.json"
        self.wt = batch.worktree
        self._waits = {"load": 0.0, "lock": 0.0, "hid": 0.0}
        self.lane = None             # a lane's name on the copies `for_lane` makes; None on the run's own Ctx
        self.cancel = None           # lanes only: a threading.Event, set when a lane goes red
        self.prebuilt = frozenset()  # lanes only: the builds done before the lanes started (stages.py reads it)
        self._io = threading.Lock()  # one writer at a time on times.txt / timing.jsonl / state.json
        self.cut = False

    def for_lane(self, lane: str, cancel) -> "Ctx":
        """This run's Ctx for one lane: same run dir, store and locks; its own name and its own wait split."""
        c = copy.copy(self)
        c.lane, c.cancel = lane, cancel
        c._waits = {"load": 0.0, "lock": 0.0, "hid": 0.0}
        (self.dir / "lanes").mkdir(exist_ok=True)
        return c

    def check_cancel(self):
        """In a lane: raise Cancelled once another lane has gone red. Outside lanes: nothing."""
        if self.cancel is not None and self.cancel.is_set():
            raise Cancelled("stopped: another lane went red")

    @property
    def target(self) -> Path:
        """The cargo target dir of this run's checkout."""
        return self.wt / "target"

    # ---- logging
    def log(self, msg: str, stamp: bool = True):
        tag = "(%s) " % self.lane if self.lane else ""
        head = ("[%s] " % time.strftime("%H:%M:%S")) if stamp else "  "
        with self._io:
            with open(self.times, "a", encoding="utf-8") as f:
                f.write(head + tag + msg + "\n")
            if self.lane:
                with open(self.dir / "lanes" / (self.lane + ".txt"), "a", encoding="utf-8") as f:
                    f.write(head + msg + "\n")

    def note(self, msg: str):
        self.log(msg, stamp=False)

    # ---- state (which stages are done, for resume); bound to the config digest
    def state(self) -> dict:
        if self.state_path.exists():
            return json.loads(self.state_path.read_text(encoding="utf-8"))
        return {"config": self.batch.digest, "done": [], "results": {}}

    def save(self, st: dict):
        with self._io:
            self.state_path.write_text(json.dumps(st, indent=1), encoding="utf-8")

    def mark_done(self, st: dict, stage: str):
        """Record a green stage in the run state and save it. Lanes call this from their threads at the same time;
        the append is under the same lock as the log and the state file, so every save writes a whole list
        (a bare list.append is atomic on CPython anyway, but the lock does not lean on that)."""
        with self._io:
            st["done"].append(stage)
        self.save(st)

    def rulings(self) -> list:
        """The rulings file (rulings.py), read fresh on every call so a resume sees a ruling added after a RED."""
        import rulings
        return rulings.load(rulings.path_for(self.store.root, self.dir, self.batch.number), self.batch.digest)

    @property
    def load_max(self) -> float:
        """The batch config's load_max, else the machine's (machine.toml), else 6."""
        return self.batch.load_max if self.batch.load_max is not None else self.store.load_max

    # ---- waits (each returns the seconds it waited and adds them to the current stage's split)
    def wait_lock(self, what: str) -> float:
        t0, said = time.time(), False
        while self.store.lock.exists():
            self.check_cancel()
            if not said:
                self.log("real-window lock held by another seat; waiting before %s" % what)
                said = True
            time.sleep(30)
        w = time.time() - t0
        self._waits["lock"] += w
        if said:
            self.log("real-window lock free after %ds (%s)" % (w, what))
        return w

    def wait_load(self, what: str, limit: float | None = None, cap_s: int = 3600) -> float:
        if self.lane:  # the load here is the other lanes'; lanes.py gates the load once, before they start
            return 0.0
        limit = limit or self.load_max
        t0 = time.time()
        while load1() >= limit:
            if time.time() - t0 >= cap_s:
                self.log("load gate (%s): %d min at load %.2f, STARTING ANYWAY" % (what, cap_s // 60, load1()))
                break
            time.sleep(30)
        w = time.time() - t0
        self._waits["load"] += w
        self.log("load gate (%s) ok: 1-min %.2f after %ds (< %g)" % (what, load1(), w, limit))
        return w

    def wait_hid(self, what: str) -> float:
        t0 = time.time()
        while hid_idle_s() < self.batch.hid_idle_s:
            time.sleep(30)
        w = time.time() - t0
        self._waits["hid"] += w
        self.log("HID idle >= %ds (%s) after %ds" % (self.batch.hid_idle_s, what, w))
        return w

    # ---- commands
    def sh(self, name: str, argv, cwd: Path | None = None, env: dict | None = None, timeout_s: int = 3600,
           wait: bool = True) -> int:
        """Run argv under the wall-clock limiter, output to logs/<name>.log; returns the exit code.
        Waits for the real-window lock and the load gate first (wait=False skips both)."""
        self.check_cancel()
        if wait:
            self.wait_lock(name)
            self.wait_load(name)
        log = self.dir / "logs" / (name + ".log")
        cmd = [str(self.store.wallclock), str(timeout_s), *map(str, argv)] if self.store.wallclock.exists() else list(map(str, argv))
        t0 = time.time()
        self.log("START %s load %.2f" % (name, load1()))
        if self.dry:
            log.write_text("DRY %s\n" % shlex.join(cmd), encoding="utf-8")
            rc = 0
        else:
            with open(log, "w", encoding="utf-8") as f:
                full = {**os.environ, **(env or {})}
                if self.store.path_suffix:  # machine.toml `path`: e.g. Homebrew and rustup over a non-login SSH shell.
                    # Appended, not prepended, so a stage's own PATH entries (the campaign's stub cargo) still win.
                    full["PATH"] = os.pathsep.join(p for p in [full.get("PATH", "")] + self.store.path_suffix if p)
                if self.cancel is None:
                    rc = subprocess.run(cmd, cwd=str(cwd or self.wt), env=full,
                                        stdout=f, stderr=subprocess.STDOUT).returncode
                else:
                    rc, stopped = self._run_cancellable(cmd, str(cwd or self.wt), full, f)
        self.log("END %s rc=%d wall=%ds load %.2f" % (name, rc, time.time() - t0, load1()))
        # Cut, not red, only when this command was stopped for another lane's red. A command that ended on its own
        # with a non-zero code is this stage's red, even when another lane went red in the same instant.
        if rc and self.cancel is not None and stopped:
            raise Cancelled("%s stopped: another lane went red" % name)
        return rc

    def _run_cancellable(self, cmd, cwd, env, out) -> tuple[int, bool]:
        """A lane's command, in its own session. When another lane goes red, every process group under it gets
        SIGTERM, then SIGKILL after 15 s: the command, and what it started (the wall-clock limiter runs the real
        command in a group of its own, so the command's group alone would leave the work running).
        Returns (exit code, whether this call stopped the command)."""
        p = subprocess.Popen(cmd, cwd=cwd, env=env, stdout=out, stderr=subprocess.STDOUT, start_new_session=True)
        groups, killed_at, hard = set(), None, False
        while True:
            try:
                return p.wait(timeout=0.5), killed_at is not None
            except subprocess.TimeoutExpired:
                pass
            if not self.cancel.is_set():
                continue
            if killed_at is None:
                killed_at = time.time()
                groups = tree_groups(p.pid)
                signal_groups(groups, signal.SIGTERM)
            elif not hard and time.time() - killed_at > 15:
                hard = True
                signal_groups(groups | tree_groups(p.pid), signal.SIGKILL)

    def cargo(self, name: str, args: str, timeout_s: int = 3600, env: dict | None = None) -> int:
        return self.sh(name, ["nice", "-n", "19", self.store.cargo, *shlex.split(args)], timeout_s=timeout_s,
                       env={"CARGO_TARGET_DIR": str(self.target), "CARGO_BUILD_JOBS": str(self.store.cargo_jobs), **(env or {})})

    def logtext(self, name: str) -> str:
        p = self.dir / "logs" / (name + ".log")
        return p.read_text(errors="replace", encoding="utf-8") if p.exists() else ""

    # ---- one stage, timed
    def timed(self, stage: str, fn) -> bool:
        self._waits = {"load": 0.0, "lock": 0.0, "hid": 0.0, "linux": 0.0}
        t0, cut = time.time(), False
        try:
            ok = bool(fn(self))
        except Cancelled as e:  # not this stage's red: lanes.py names the lane that went red
            self.note("%s cancelled: %s" % (stage, e))
            ok, cut = False, True
        except Exception as e:  # a crash in the gate tool is a red, with its reason
            self.note("%s raised %s: %s" % (stage, type(e).__name__, e))
            ok = False
        t1 = time.time()
        w = self._waits
        rec = {"stage": stage, "start": round(t0), "end": round(t1), "wall_s": round(t1 - t0, 1),
               "load_wait_s": round(w["load"], 1), "lock_wait_s": round(w["lock"], 1), "hid_wait_s": round(w["hid"], 1),
               "linux_wait_s": round(w.get("linux", 0.0), 1),
               "run_s": round(t1 - t0 - sum(w.values()), 1), "rc": 0 if ok else 1}
        if self.lane:
            rec["lane"] = self.lane
        if cut:
            rec["cancelled"] = True
        self.cut = cut  # the stage was stopped for another lane's red (gate.py's step reads it)
        with self._io:
            with open(self.timing, "a", encoding="utf-8") as f:
                f.write(json.dumps(rec) + "\n")
        return ok


def timing_summary(run_dir: Path) -> str:
    p = Path(run_dir) / "timing.jsonl"
    if not p.exists():
        return "no timing.jsonl in %s" % run_dir
    recs = [json.loads(line) for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]
    keys = ("wall_s", "run_s", "load_wait_s", "lock_wait_s", "hid_wait_s", "linux_wait_s")  # linux: the Linux verdict wait
    tot = {k: sum(r.get(k, 0) for r in recs) for k in keys}
    lines = ["%-28s %8s %8s %8s %8s %8s %8s %3s" % ("stage", "wall", "run", "load", "lock", "hid", "linux", "rc")]
    for r in sorted(recs, key=lambda r: -r["wall_s"]):
        lines.append("%-28s %8.0f %8.0f %8.0f %8.0f %8.0f %8.0f %3d%s" % ((r["stage"],) + tuple(r.get(k, 0) for k in keys) + (r["rc"],)
                                                                        + ("  " + r["lane"] if r.get("lane") else "",)))
    lines.append("%-28s %8.0f %8.0f %8.0f %8.0f %8.0f %8.0f" % (("TOTAL",) + tuple(tot[k] for k in keys)))
    lj = Path(run_dir) / "lanes.json"
    if lj.exists():  # stages ran side by side: TOTAL above adds their walls up; this is what the clock saw
        for blk in json.loads(lj.read_text(encoding="utf-8")):
            in_lanes = sum(blk["lanes"].values())
            # Not the saving against a run in a row: a stage is slower beside two others. That number takes both runs.
            lines.append("lanes block: wall %.0f s; the lanes' own walls add up to %.0f s (%s), %.0f s more than the clock saw"
                         % (blk["wall_s"], in_lanes, ", ".join("%s %.0f" % kv for kv in blk["lanes"].items()), in_lanes - blk["wall_s"]))
        gate_wall = tot["wall_s"] - sum(sum(b["lanes"].values()) - b["wall_s"] for b in json.loads(lj.read_text(encoding="utf-8")))
        lines.append("%-28s %8.0f   (the gate's own wall with the lanes side by side)" % ("ELAPSED", gate_wall))
    return "\n".join(lines)
