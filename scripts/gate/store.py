"""The gate's fixed, Mac-local store: everything a batch reads that is not in the tree.

Nothing is copied from one batch's scratch to the next. A green batch `bank`s its outputs here
under its own number, and the next batch's config names `previous = N` to read them:

    <store>/                                   HIWAVE_GATE_STORE, default ~/Library/Application Support/hiwave/gate-store
      machine.toml                             machine-local paths (below); never in git
      batches/batch<N>.toml                    the batch configs
      bank/batch<N>/parity-capture             the candidate capture binary (= the next batch's base arm)
      bank/batch<N>/wpt.json                   the candidate's WPT last-run.json (the next WPT baseline)
      bank/batch<N>/test262-runner             the candidate's test262 runner (the next base runner)
      bank/batch<N>/board-work/                the candidate's chrome-board work dir (RustKit bytes per row)
      bank/batch<N>/rulings.toml               the rulings the banked run used (rulings.py)
      rulings/batch<N>.toml                    ruled board / campaign / anim movers (rulings.py); not in the digest
      tools/hwdrive-pre                        the real-window preflight (display asleep / screen locked)
      har/<site>/...                           HAR archives for offline replay (site-specific: never in git)
      known-failures/<os>/batch<N>.json        each run's known failures, and latest.json
      runs/batch<N>/                           a run: times.txt, timing.jsonl, state.json, logs/, bins/, outputs

machine.toml (all optional, with these defaults):

    chrome = "<main checkout>/.browsers/chrome/mac_arm-148.0.7778.216/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"
    replay_server = "<this checkout>/tools/replay/server.py"   # never an out-of-tree copy (see below)
    cargo = "~/.claude/bin/cargo-serial"       # the cross-checkout cargo serialiser
    wallclock = "~/.claude/bin/wallclock"      # the wall-clock limiter
    lock = "~/.claude/realwindow.lock"         # the real-window lock (a directory)
    load_max = 6.0                             # the load gate's 1-min load limit (a batch config's load_max wins);
                                               # ~12 on Aftermath's 18 cores, whose own builds reach 5-7
    cargo_jobs = 2                             # CARGO_BUILD_JOBS for the gate's cargo runs (2 on a shared Mac;
                                               # more on a gate-only machine such as Aftermath)
    path = []                                  # appended to PATH for every command; on Aftermath (a non-login
                                               # SSH shell has no Homebrew or rustup) ["/opt/homebrew/bin",
                                               # "/opt/homebrew/opt/rustup/bin"]
"""
from __future__ import annotations

import os
import platform
import tomllib
from pathlib import Path


def default_root() -> Path:
    env = os.environ.get("HIWAVE_GATE_STORE")
    if env:
        return Path(os.path.expanduser(env))
    return Path.home() / "Library" / "Application Support" / "hiwave" / "gate-store"


def os_name() -> str:
    return {"Darwin": "macos", "Linux": "linux", "Windows": "windows"}.get(platform.system(), platform.system().lower())


class Store:
    def __init__(self, root: Path | None = None):
        self.root = Path(root) if root else default_root()
        mt = self.root / "machine.toml"
        self.machine = tomllib.loads(mt.read_text(encoding="utf-8")) if mt.exists() else {}

    def _m(self, key, default):
        return Path(os.path.expanduser(str(self.machine.get(key, default))))

    @property
    def chrome(self) -> Path:
        return self._m("chrome", Path.home() / "Repos/hiwave/hiwave-macos/.browsers/chrome/mac_arm-148.0.7778.216/chrome-mac-arm64"
                       / "Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing")

    @property
    def replay_server(self) -> Path:
        # The repo's own server. The old default, an out-of-tree copy under handtest-runs, lacked
        # request_queue_size = 256: request bursts were refused at the default backlog of 5, and each
        # replay lost a different set of script chunks, which looked like run-to-run variance.
        return self._m("replay_server", Path(__file__).resolve().parents[2] / "tools/replay/server.py")

    @property
    def cargo(self) -> Path:
        return self._m("cargo", Path.home() / ".claude/bin/cargo-serial")

    @property
    def wallclock(self) -> Path:
        return self._m("wallclock", Path.home() / ".claude/bin/wallclock")

    @property
    def load_max(self) -> float:
        return float(self.machine.get("load_max", 6.0))

    @property
    def cargo_jobs(self) -> int:
        return int(self.machine.get("cargo_jobs", 2))

    @property
    def path_suffix(self) -> list[str]:
        return [os.path.expanduser(p) for p in self.machine.get("path", [])]

    @property
    def lock(self) -> Path:
        return self._m("lock", Path.home() / ".claude/realwindow.lock")

    def bank(self, n: int) -> Path:
        return self.root / "bank" / ("batch%d" % n)

    def run_dir(self, n: int) -> Path:
        return self.root / "runs" / ("batch%d" % n)

    def config(self, n: int) -> Path:
        return self.root / "batches" / ("batch%d.toml" % n)

    @property
    def hwdrive_pre(self) -> Path:
        return self.root / "tools" / "hwdrive-pre"

    def har(self, site: str) -> Path:
        return self.root / "har" / site

    def known_failures(self, n: int | None = None, osn: str | None = None) -> Path:
        d = self.root / "known-failures" / (osn or os_name())
        return d / ("batch%d.json" % n if n is not None else "latest.json")

    def inputs(self, batch, tier: str) -> list[tuple[str, Path, str]]:
        """Every input the run reads from outside the tree: (label, path, kind), kind in file / exec / dir."""
        prev = self.bank(batch.previous)
        need = [("base arm: batch%d parity-capture" % batch.previous, prev / "parity-capture", "exec"),
                ("cargo serialiser", self.cargo, "exec"),
                ("wall-clock limiter", self.wallclock, "exec")]
        if tier == "full":
            need += [("WPT baseline: batch%d wpt.json" % batch.previous, prev / "wpt.json", "file"),
                     ("test262 base runner: batch%d" % batch.previous, prev / "test262-runner", "exec"),
                     ("chrome board base work: batch%d" % batch.previous, prev / "board-work", "dir"),
                     ("Chrome for Testing 148", self.chrome, "exec"),
                     ("hwdrive-pre", self.hwdrive_pre, "exec")]
        return need


def missing(inputs) -> list[str]:
    out = []
    for label, p, kind in inputs:
        ok = p.is_dir() if kind == "dir" else p.is_file() and (kind != "exec" or os.access(p, os.X_OK))
        if not ok:
            out.append("%s: %s (%s)" % (label, p, "not a directory" if kind == "dir" else "missing or not executable" if kind == "exec" else "missing"))
    return out
