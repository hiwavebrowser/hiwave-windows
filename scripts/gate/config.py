"""Batch gate configuration: one TOML file per batch, nothing else hand-written.

A batch config names the batch, its base, its members (each at its reviewed head, with a tier
and what it may move) and the floors. Everything carried from one batch to the next (the base
capture binary, the WPT baseline, the test262 runner, the board's base work dir, hwdrive-pre,
HARs) is resolved from the fixed store (store.py), never copied per batch.

    number = 145
    base = "7816c9c38d6b442884d6b94f1bfaa1f31ca6a16d"      # origin/develop at the cut
    base_tree = "496830056727bca99c0d205c6b22a1f9ff85630d"
    worktree = "~/Repos/.worktrees/ag-batch67"              # the lane checkout (its own target/)
    previous = 144                                           # whose banked outputs are the baselines

    [floors]          # test counts that may not drop (sum of `test result: ok.` passed per suite)
    engine = 3014     # headless lib + r1
    bindings = 801
    layout = 1010
    js = 284
    net = 113
    scripts = 652     # pytest scripts/tests passed (the scripts stage's summary line)

    [[member]]
    pr = 1514
    head = "89730353c65742aff9961c92372007a5e1dcba75"
    tier = "full"            # light: gate 0, counts, suites, campaign; full: + board, A/B, WPT, test262, real window
    movers = "toward-chrome" # or "none": a capture moved by this member stops the gate
    build = ["rustkit-engine"]   # extra `cargo test --no-run -p` after this merge
    same_bin = false         # true for a test-only / tooling member: its capture bin must equal the one before it
      [member.resolve]       # optional: a conflict with the merge so far, resolved by hand once: path -> file
      ".gitignore" = "batch145-resolve/gitignore"   # (relative to this config); every conflicted path must be listed
      [[member.test]]
      cargo = "-p rustkit-engine --features headless --lib timer_beacon_wait_tests"
      names = ["a_load_script_request_is_still_waited_for"]
      passed = 4             # optional: exact `N passed; 0 failed`
      [[member.pytest]]
      file = "scripts/tests/test_flight_diff.py"
      names = ["test_the_planted_timer_swap_is_the_first_divergence"]

    # A WPT case's move away that its owner accepted, for this batch only (never carried to the next batch):
    # the WPT stage passes an exact match (same case, same from -> to) and reports it as ACCEPTED with the link;
    # any other number, a lost PASS, or another away is still red.
    accepted_moves = [{case = "css-position/position-absolute-in-inline-007b", from = 5.5687, to = 5.6917,
                       link = "https://github.com/hiwavebrowser/hiwave-macos/pull/1611#issuecomment-7384761621"}]

The batch's tier is the highest of its members' (or `tier = "full"` at the top to force it).
"""
from __future__ import annotations

import hashlib
import os
import re
import tomllib
from dataclasses import dataclass, field
from pathlib import Path

TIERS = ("light", "full")
SHA = re.compile(r"^[0-9a-f]{40}$")


class ConfigError(ValueError):
    pass


@dataclass
class CargoTest:
    cargo: str
    names: list[str] = field(default_factory=list)
    passed: int | None = None


@dataclass
class PyTest:
    file: str
    names: list[str] = field(default_factory=list)


@dataclass
class Member:
    pr: int
    head: str
    tier: str = "light"
    movers: str = "none"
    build: list[str] = field(default_factory=list)
    tests: list[CargoTest] = field(default_factory=list)
    pytests: list[PyTest] = field(default_factory=list)
    same_bin: bool = False   # test-only / tooling member: its capture bin must be byte-identical to the one before it
    allow_draft: bool = False   # preflight refuses a draft member unless this is set (rule 10)
    allow_no_r1: bool = False   # preflight refuses a member with no R1 CLEAR on its head unless this is set
    allow_no_r2: bool = False   # preflight and merge refuse a member with no R2 PASS review on its head unless this is set
    default_flip: bool = False  # switches a property on or flips a default (CLAUDE.md rule 3): the batch runs RS-PAIR
    gated_head: bool = False    # accept the file's head when it is an ancestor of the live pull head (nits pushed mid-batch)
    resolve: dict[str, Path] = field(default_factory=dict)   # conflicted path -> file holding its resolved content

    @property
    def short(self) -> str:
        return self.head[:8]


AB_CLOCKS = ("real", "pinned", "both")
AB_INPUTS = ("live", "both", "replay")
# an accepted move's approval: a GitHub PR or issue, or one comment / review on it
APPROVAL_LINK = re.compile(r"^https://github\.com/[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+/(pull|issues)/[0-9]+"
                           r"(#(issuecomment-[0-9]+|pullrequestreview-[0-9]+|discussion_r[0-9]+))?$")
ACCEPTED_KEYS = {"case", "from", "to", "link"}


@dataclass
class AcceptedMove:
    """A WPT case's move away from the reference that an owner accepted for this batch only: the case, its diff
    before and after (percent, as wpt.json records them) and the link to the approval. The WPT stage passes only
    an exact match (same case, same from -> to within the stage's tolerance) and reports it as accepted."""
    case: str
    from_pct: float
    to_pct: float
    link: str


@dataclass
class Batch:
    number: int
    base: str
    base_tree: str
    worktree: Path
    previous: int
    members: list[Member]
    floors: dict[str, int]
    tier_override: str | None = None
    gate0_warnings: int = 41   # 42 -> 41 at batch 179 (#1678 removed an unused import)
    renderer_warnings: int = 4
    test_build_warnings: int | None = None   # engine `cargo test --no-run` warnings, when pinned
    load_max: float | None = None   # the load gate's 1-min limit; unset: machine.toml `load_max`, else 6
    disk_floor_gb: int = 60
    hid_idle_s: int = 180
    rw_passes: int = 2
    rw_total: int = 573
    # "smoke": one pass of scripts/gate/rw_smoke.txt; "full": every check, rw_passes passes; "auto" (the default,
    # TEST-CADENCE): full when the batch's diff touches stages.RW_FULL_PATHS, else smoke. The full set runs nightly.
    rw_set: str = "auto"
    # TEST-CADENCE: whether the batch's job runs the live real-site pair (scripts/gate/rs_pair.py `need`):
    # "auto" (the default: on an A/B mover or candidate-only cut, a REQUEST_PATHS change or a default flip),
    # "always" or "never" (the nightly runs it develop vs develop either way).
    rs_pair: str = "auto"
    ab_flakes: list[str] = field(default_factory=lambda: ["walmart", "netflix", "linkedin", "yahoo", "facebook", "youtube"])
    ab_skip: list[str] = field(default_factory=lambda: ["cnn"])
    # DETERMINISTIC-AB: the clock the A/B captures on. "real" (the default until a batch side by side has
    # shown the pinned clock's flake count and wall time), "pinned" (parity-capture --deterministic-clock),
    # or "both": the real-clock table is judged and the pinned one is reported beside it.
    ab_clock: str = "real"
    # REPLAY-FIRST v2 (scripts/gate/replayset.py): what the A/B loads. "live" (until a side-by-side batch has run),
    # "both" (live judged, replay reported beside it) or "replay" (replay judged, live where replay cannot settle).
    ab_input: str = "live"
    stages_skip: list[str] = field(default_factory=list)
    accepted_moves: list[AcceptedMove] = field(default_factory=list)   # WPT moves accepted for this batch only
    # LINUX-HEADLESS-OFFLOAD (scripts/gate/linux.py): the seat whose `linux-verdict` replaces the Mac's
    # headless + r1 suites ("" = off), the exchange clone it is read from, how long to wait for it,
    # and the most Mac-only tests a trusted Linux list leaves.
    linux_seat: str = ""
    linux_announce: bool = False   # after the merges: push batch/<N> and request the verdict (scripts/gate/announce.py)
    linux_exchange: str = "~/.null/exchange"
    linux_wait_s: int = 3600
    linux_mac_only_max: int = 100
    path: Path | None = None
    digest: str = ""

    @property
    def tier(self) -> str:
        if self.tier_override:
            return self.tier_override
        return max((m.tier for m in self.members), key=TIERS.index, default="light")

    def movers_allowed(self) -> set[int]:
        return {m.pr for m in self.members if m.movers != "none"}


def _need(d, key, kind, where):
    if key not in d:
        raise ConfigError("%s: missing `%s`" % (where, key))
    v = d[key]
    if not isinstance(v, kind):
        raise ConfigError("%s: `%s` must be %s" % (where, key, getattr(kind, "__name__", kind)))
    return v


def parse(text: str, path: Path | None = None) -> Batch:
    try:
        d = tomllib.loads(text)
    except tomllib.TOMLDecodeError as e:
        raise ConfigError("not TOML: %s" % e) from None
    number = _need(d, "number", int, "batch")
    base = _need(d, "base", str, "batch")
    base_tree = _need(d, "base_tree", str, "batch")
    for k, v in (("base", base), ("base_tree", base_tree)):
        if not SHA.match(v):
            raise ConfigError("batch: `%s` must be a full 40-hex sha" % k)
    worktree = Path(os.path.expanduser(_need(d, "worktree", str, "batch")))
    members = []
    seen = set()
    for i, m in enumerate(d.get("member", [])):
        where = "member[%d]" % i
        pr = _need(m, "pr", int, where)
        head = _need(m, "head", str, where)
        if not SHA.match(head):
            raise ConfigError("%s: head must be the full 40-hex reviewed sha" % where)
        if pr in seen:
            raise ConfigError("%s: #%d listed twice" % (where, pr))
        seen.add(pr)
        tier = m.get("tier", "light")
        if tier not in TIERS:
            raise ConfigError("%s: tier must be one of %s" % (where, TIERS))
        movers = m.get("movers", "none")
        if movers not in ("none", "toward-chrome"):
            raise ConfigError("%s: movers must be none or toward-chrome" % where)
        tests = [CargoTest(t["cargo"], list(t.get("names", [])), t.get("passed")) for t in m.get("test", [])]
        pytests = [PyTest(t["file"], list(t.get("names", []))) for t in m.get("pytest", [])]
        base_dir = path.parent if path else Path.cwd()
        resolve = {k: base_dir / os.path.expanduser(v) for k, v in m.get("resolve", {}).items()}
        mem = Member(pr, head, tier, movers, list(m.get("build", [])), tests, pytests, bool(m.get("same_bin", False)),
                     resolve=resolve)
        mem.allow_draft = bool(m.get("allow_draft", False))
        mem.allow_no_r1 = bool(m.get("allow_no_r1", False))
        mem.allow_no_r2 = bool(m.get("allow_no_r2", False))
        mem.gated_head = bool(m.get("gated_head", False))
        mem.default_flip = bool(m.get("default_flip", False))
        members.append(mem)
    if not members:
        raise ConfigError("batch: no [[member]]")
    floors = {k: int(v) for k, v in d.get("floors", {}).items()}
    tier = d.get("tier")
    if tier is not None and tier not in TIERS:
        raise ConfigError("batch: tier must be one of %s" % (TIERS,))
    b = Batch(number=number, base=base, base_tree=base_tree, worktree=worktree,
              previous=int(d.get("previous", number - 1)), members=members, floors=floors, tier_override=tier,
              path=path, digest=hashlib.sha1(text.encode()).hexdigest()[:12])
    for k in ("gate0_warnings", "renderer_warnings", "test_build_warnings", "disk_floor_gb", "hid_idle_s",
              "rw_passes", "rw_total", "linux_wait_s", "linux_mac_only_max"):
        if k in d:
            setattr(b, k, int(d[k]))
    if "load_max" in d:
        b.load_max = float(d["load_max"])
    for k in ("ab_flakes", "ab_skip", "stages_skip"):
        if k in d:
            setattr(b, k, list(d[k]))
    if "linux_announce" in d:
        b.linux_announce = bool(d["linux_announce"])
    if "rw_set" in d:
        if d["rw_set"] not in ("smoke", "full", "auto"):
            raise ConfigError("batch: rw_set must be smoke, full or auto")
        b.rw_set = d["rw_set"]
    if "rs_pair" in d:
        if d["rs_pair"] not in ("auto", "always", "never"):
            raise ConfigError("batch: rs_pair must be auto, always or never")
        b.rs_pair = d["rs_pair"]
    for k in ("linux_seat", "linux_exchange"):
        if k in d:
            setattr(b, k, str(d[k]))
    for i, e in enumerate(d.get("accepted_moves", [])):
        where = "accepted_moves[%d]" % i
        if not isinstance(e, dict):
            raise ConfigError("%s: must be a table {case, from, to, link}" % where)
        extra = sorted(set(e) - ACCEPTED_KEYS)
        if extra:
            raise ConfigError("%s: unknown key(s) %s (only case, from, to, link)" % (where, ", ".join(extra)))
        case, link = _need(e, "case", str, where), _need(e, "link", str, where)
        if case in {m.case for m in b.accepted_moves}:
            raise ConfigError("%s: case %s is listed twice" % (where, case))
        nums = []
        for k in ("from", "to"):
            v = _need(e, k, (int, float), where)
            if isinstance(v, bool):
                raise ConfigError("%s: `%s` must be a number" % (where, k))
            nums.append(float(v))
        if not APPROVAL_LINK.match(link):
            raise ConfigError("%s: `link` must be the approval's GitHub PR, issue or comment URL" % where)
        b.accepted_moves.append(AcceptedMove(case, nums[0], nums[1], link))
    if "ab_clock" in d:
        if d["ab_clock"] not in AB_CLOCKS:
            raise ConfigError("batch: ab_clock must be one of %s" % (AB_CLOCKS,))
        b.ab_clock = d["ab_clock"]
    if "ab_input" in d:
        if d["ab_input"] not in AB_INPUTS:
            raise ConfigError("batch: ab_input must be one of %s" % (AB_INPUTS,))
        b.ab_input = d["ab_input"]
    return b


def load(path) -> Batch:
    p = Path(path)
    return parse(p.read_text(encoding="utf-8"), p)
