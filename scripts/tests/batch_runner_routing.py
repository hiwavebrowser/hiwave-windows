"""How a workflow job's `runs-on` is read by the script guards.

A macOS job in `.github/workflows/parity.yml` or `develop-compile.yml` names its
runner in one of two ways:

- a plain label, e.g. `macos-15` or `ubuntu-latest`;
- the runner routing expression (parity.yml, "Runner routing"):
  `${{ (<two conditions joined by &&>) && fromJSON('[<self-hosted labels>]') || 'macos-15' }}`,
  which picks the self-hosted runner only when the repository variable
  AFTERMATH_RUNNER is `on` AND the run is not a pull request from a fork (any
  push, schedule or workflow_dispatch run, or a pull request whose head
  repository is this repository); otherwise the job runs on the fallback label.
  Same-repository PRs since 2026-12-04 (morning); push, schedule, dispatch and
  develop-compile since the same day (afternoon).

Guards that used to compare `runs-on` with a label call `github_hosted_runner`:
it returns the label the job runs on whenever it is not routed, and fails on any
other shape, so a `runs-on` that reaches a self-hosted machine some other way, or
an expression this file cannot read, is a red guard and not an uncounted job.

Not a test file (no `test_` prefix): the guards import it, as they do posix_bash.
"""
import json
import re

# The routed jobs in parity.yml: the five macOS jobs a PR can run, and the
# nightly swarm. commit-gate (master pushes only) stays on GitHub's runners: it
# is the one macOS job that is given a token for another repository.
# nightly-aggregate runs on ubuntu-latest, as pr-aggregate does.
ROUTED_JOBS = ("f1-test-compile", "unit-suites", "render-suites", "capture-suites", "pr-swarm", "nightly-swarm")

# Every routed job, by workflow file. No other job in any file may be routed.
# parity-metrics.yml stays on GitHub's runners: it pushes a branch.
ROUTED = {
    "parity.yml": ROUTED_JOBS,
    "develop-compile.yml": ("compile",),
}

# The runner when the switch is off, or the run is a pull request from a fork.
FALLBACK = "macos-15"

# The self-hosted runner's labels. `aftermath` is the one that names the machine.
SELF_HOSTED_LABELS = ["self-hosted", "macOS", "ARM64", "aftermath"]

# BOTH of these must hold for the self-hosted labels to be chosen. The second
# is the one place an `||` is allowed: "not a pull request, or a pull request
# from this repository", i.e. never a fork.
NOT_A_FORK_PR = (
    "(github.event_name != 'pull_request' || "
    "github.event.pull_request.head.repo.full_name == github.repository)"
)
CONDITIONS = (
    "vars.AFTERMATH_RUNNER == 'on'",
    NOT_A_FORK_PR,
)

# Words that must not appear in a job outside the routing itself.
SELF_HOSTED_WORDS = ("self-hosted", "aftermath")

# The only two step conditions on the runner's kind. A step with the first
# runs on the self-hosted runner alone; one with the second on GitHub's alone.
SELF_HOSTED_IF = "runner.environment == 'self-hosted'"
GITHUB_HOSTED_IF = "runner.environment == 'github-hosted'"

# The target-dir step runs one script, so its five copies are one line each.
# The script chooses $HOME/ci-target-<RUNNER_NAME> (one dir per runner: several
# runner instances share the machine and its label), and first deletes it when
# it has grown past MAX_USED_GB, when all the runners' dirs together hold more
# than MAX_TOTAL_GB, or when its volume has under MIN_FREE_GB free: cargo never
# collects old artifacts, and the directory was 13 GB after one run.
TARGET_DIR_STEP_IF = SELF_HOSTED_IF
TARGET_DIR_SCRIPT = "scripts/ci_self_hosted_target_dir.sh"
TARGET_DIR_STEP_RUN = f"bash {TARGET_DIR_SCRIPT}"
TARGET_DIR_ASSIGNMENT = 'target="$HOME/ci-target-$runner"'
TARGET_DIR_RM = 'rm -rf -- "$target"'
TARGET_DIR_ENV_LINE = 'echo "CARGO_TARGET_DIR=$target" >> "$GITHUB_ENV"'
MAX_USED_GB = 80
MAX_TOTAL_GB = 200
MIN_FREE_GB = 150

# The swarm jobs are the routed jobs that need node and Python. On the
# self-hosted runner they take them from Homebrew instead of the setup actions.
# The order matters: each line written to $GITHUB_PATH goes in FRONT of PATH,
# so the last line wins, and the Python 3.11 directory has to win over any
# other python3 in /opt/homebrew/bin.
SWARM_JOB = "pr-swarm"
SWARM_JOBS = ("pr-swarm", "nightly-swarm")
HOMEBREW_MARK = "/opt/homebrew"
PATH_STEP_NAME = "Homebrew node and Python 3.11 on PATH (self-hosted runner only)"
PATH_STEP_RUN_LINES = [
    'echo "/opt/homebrew/bin" >> "$GITHUB_PATH"',
    'echo "/opt/homebrew/opt/python@3.11/libexec/bin" >> "$GITHUB_PATH"',
]
VERSION_STEP_NAME = "Tool versions (self-hosted runner only)"

# Every routed job runs dtolnay/rust-toolchain, which calls `rustc +<version>`
# and so needs rustup's PROXY on PATH. The self-hosted runner's rustup is
# Homebrew's: the action sees rustup, skips its own install (and the PATH line
# that goes with it), and Homebrew keeps the proxies in a directory that is not
# on PATH. The first trial run failed there with `rustc: command not found`.
# So each routed job puts that directory on PATH BEFORE the toolchain step, and
# says so clearly when the proxy is missing.
RUSTUP_BIN = "/opt/homebrew/opt/rustup/bin"
RUSTUP_STEP_NAME = "Homebrew rustup proxies on PATH (self-hosted runner only)"
RUSTUP_STEP_PATH_LINE = f'echo "{RUSTUP_BIN}" >> "$GITHUB_PATH"'

_ROUTING = re.compile(
    r"^\$\{\{ \((?P<conditions>[^()]*(?:\([^()]*\)[^()]*)*)\) && "
    r"fromJSON\('(?P<labels>\[[^']*\])'\) \|\| '(?P<fallback>[^']*)' \}\}$"
)


def parse_routing(runs_on):
    """The parts of a routing expression, or None when `runs_on` is not one.

    Returns {"conditions": [...], "labels": [...], "fallback": "..."}.
    """
    if not isinstance(runs_on, str):
        return None
    match = _ROUTING.match(runs_on.strip())
    if not match:
        return None
    return {
        "conditions": [c.strip() for c in match.group("conditions").split(" && ")],
        "labels": json.loads(match.group("labels")),
        "fallback": match.group("fallback"),
    }


def assert_guarded_routing(runs_on, where):
    """`runs_on` is the routing expression, behind exactly the two conditions."""
    routing = parse_routing(runs_on)
    assert routing is not None, f"{where}: runs-on is not the routing expression: {runs_on!r}"
    conditions = routing["conditions"]
    loose = [c for c in conditions if "||" in c and c != NOT_A_FORK_PR]
    assert not loose, (
        f"{where}: an `||` inside the routing conditions opens the self-hosted runner "
        f"to runs the conditions exclude: {loose}"
    )
    missing = [c for c in CONDITIONS if c not in conditions]
    assert not missing, f"{where}: the self-hosted runner is reachable without {missing}"
    extra = [c for c in conditions if c not in CONDITIONS]
    assert not extra, f"{where}: routing conditions this guard does not know: {extra}"
    assert routing["labels"] == SELF_HOSTED_LABELS, (
        f"{where}: self-hosted labels are {routing['labels']}, want {SELF_HOSTED_LABELS}"
    )
    assert routing["fallback"] == FALLBACK, (
        f"{where}: the fallback runner is {routing['fallback']!r}, want {FALLBACK!r}"
    )
    return routing


def github_hosted_runner(runs_on, where):
    """The label a job runs on when it is not routed to the self-hosted runner.

    A plain label is returned as it is. The routing expression is checked
    (`assert_guarded_routing`) and its fallback returned. Anything else fails:
    a list, another expression, or a plain label that is a self-hosted one.
    """
    assert isinstance(runs_on, str), f"{where}: runs-on is not a string: {runs_on!r}"
    if "${{" not in runs_on:
        for word in SELF_HOSTED_WORDS:
            assert word not in runs_on, f"{where}: runs-on names a self-hosted runner outright: {runs_on!r}"
        return runs_on
    return assert_guarded_routing(runs_on, where)["fallback"]


_CONTEXT_NAMES = (
    "github.event.pull_request.head.repo.full_name",
    "vars.AFTERMATH_RUNNER",
    "github.event_name",
    "github.repository",
)


def routes_to_self_hosted(runs_on, *, switch, event, head_repo, repository="owner/repo"):
    """Evaluate a routing expression's conditions for one run: True = the self-hosted labels.

    `switch` is the AFTERMATH_RUNNER value (None: unset), `event` the event name,
    `head_repo` the PR head repository's full name (None off a pull request,
    where GitHub gives an empty value). Only the context names above, string
    literals, `==`, `!=`, `&&`, `||` and parentheses may appear: anything else
    is refused, so this reads what the expression says rather than trusting it.
    """
    parts = assert_guarded_routing(runs_on, "probe")
    text = " && ".join(parts["conditions"])
    values = {
        "vars.AFTERMATH_RUNNER": switch or "",
        "github.event_name": event,
        "github.event.pull_request.head.repo.full_name": head_repo or "",
        "github.repository": repository,
    }
    for name in _CONTEXT_NAMES:
        text = text.replace(name, repr(values[name]))
    # GitHub's `==` and `!=` compare strings ignoring case, so the reader does too.
    text = re.sub(r"'[^']*'", lambda m: m.group(0).lower(), text)
    text = text.replace("&&", " and ").replace("||", " or ")
    leftover = re.sub(r"'[^']*'|==|!=|\band\b|\bor\b|[()\s]", "", text)
    assert leftover == "", f"routing conditions hold something this reader does not know: {leftover!r}"
    return bool(eval(text, {"__builtins__": {}}, {}))  # noqa: S307 - only literals and operators remain


def is_rustup_path_step(step):
    """The step that puts Homebrew's rustup proxies on PATH on the self-hosted runner.

    Matched line by line (the wording of the error message aside): it checks
    the proxy is executable, fails with an ::error:: line when it is not, and
    only then writes the directory to $GITHUB_PATH.
    """
    if str(step.get("if", "")).strip() != SELF_HOSTED_IF:
        return False
    if str(step.get("name", "")).strip() != RUSTUP_STEP_NAME:
        return False
    lines = [line.strip() for line in str(step.get("run", "")).splitlines() if line.strip()]
    return (
        len(lines) == 5
        and lines[0] == f"if [ ! -x {RUSTUP_BIN}/rustc ]; then"
        and lines[1].startswith('echo "::error::') and lines[1].endswith('"')
        and lines[2] == "exit 1"
        and lines[3] == "fi"
        and lines[4] == RUSTUP_STEP_PATH_LINE
    )


def step_kind(step):
    """A short name for a step: `target-dir`, `rustup-path`, the action it uses (no version), or its name."""
    if is_target_dir_step(step):
        return "target-dir"
    if is_rustup_path_step(step):
        return "rustup-path"
    uses = str(step.get("uses", ""))
    if uses:
        return uses.split("@", 1)[0]
    return str(step.get("name", "")).strip()


def is_target_dir_step(step):
    """The step that points cargo at the persistent target dir on the self-hosted runner."""
    return (
        str(step.get("if", "")).strip() == TARGET_DIR_STEP_IF
        and str(step.get("run", "")).strip() == TARGET_DIR_STEP_RUN
    )


def lane_run_steps(job):
    """A job's `run` steps, the two self-hosted set-up steps left out.

    The suite guards hold their lane to ONE run step (the one that runs the
    suites and writes the receipt). The target-dir step and the rustup-path
    step are further `run`s that do not run on GitHub's runners at all; on the
    self-hosted one the first writes one line to $GITHUB_ENV and the second
    one line to $GITHUB_PATH. Both are matched line by line, so no other step
    can hide here.
    """
    return [s for s in job["steps"]
            if "run" in s and not is_target_dir_step(s) and not is_rustup_path_step(s)]
