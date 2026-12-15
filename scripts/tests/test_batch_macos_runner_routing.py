#!/usr/bin/env python3
"""Only the switch-on, non-fork runs reach the self-hosted runner, and no secret goes with them.

WHAT THIS GUARDS
----------------
GitHub's macOS arm64 runners failed to pick up jobs on three batches on
2026-12-02, so the five macOS jobs were routed to a self-hosted runner (label
`aftermath`) for batch PRs, behind a switch that is off by default: the
repository variable AFTERMATH_RUNNER. On 2026-12-04 that runner became the
PRIMARY macOS runner: first for every same-repository PR, then (the same day,
after a scheduled run lost three jobs to GitHub's capacity) for push, schedule
and workflow_dispatch runs too, the nightly swarm, and develop-compile. A pull
request from a fork never reaches it. `.github/workflows/parity.yml` ("Runner
routing") has the reasons. (The file keeps its old name.)

A self-hosted machine keeps its disk between jobs, so which jobs can land on it
matters more than for a GitHub-hosted runner. This guard holds that:

a. Exactly the routed jobs (batch_runner_routing.ROUTED: six in parity.yml,
   `compile` in develop-compile.yml) carry the routing expression, and every
   copy is the same text (`env` is not available in `runs-on`, so the
   expression cannot be written once).
b. The expression picks the self-hosted labels only when BOTH conditions hold
   (switch on; not a pull request, or a pull request whose head repository is
   this one, so never a fork), and falls back to `macos-15`. The conditions are
   also EVALUATED for each kind of run, not only read.
c. No other job, in any workflow file, mentions a self-hosted runner, and no
   other workflow file mentions it at all. commit-gate stays on GitHub's
   runners (it is given a token for another repository), nightly-aggregate runs
   on ubuntu-latest like pr-aggregate, parity-metrics.yml stays (it pushes a
   branch).
c2. No secret reaches a routed job: the workflow-level `env` of a file with
   routed jobs holds no `secrets.` value, and no routed job names one.
d. Each routed job points cargo at the persistent target dir, in a step that
   runs only on the self-hosted runner, straight after checkout (checkout wipes
   the workspace, `target/` included), and uses rust-cache only on GitHub's
   runners. The step runs scripts/ci_self_hosted_target_dir.sh, which also
   caps the directory. The directory is per runner,
   `$HOME/ci-target-<RUNNER_NAME>`: several runner instances share the machine
   and its label, and two jobs must never build in one target dir. Cargo never
   collects old artifacts, so before choosing it the script deletes it when it
   holds more than 80 GB, when all the runners' dirs together hold more than
   200 GB, or when its volume has under 150 GB free. It deletes that one path
   and nothing else (never another runner's dir, never the old shared
   `$HOME/ci-target`), refuses to run when HOME is unset, empty, relative,
   missing or the root directory, or when RUNNER_NAME is unset, empty or holds
   anything but letters, digits, `.`, `_` and `-`, and prints sizes in GB
   without paths. The script is RUN here against a temporary HOME with stub
   `du` and `df`.
e. The swarm finds the binary it just built: scripts/parity_lib.py reads
   CARGO_TARGET_DIR, and is unchanged when it is unset.
f. The swarm jobs (pr-swarm, nightly-swarm), the routed jobs that need node and
   Python, get them the old way on GitHub's runners (setup-node 20,
   setup-python 3.11, the image's Rust) and from the machine on the self-hosted
   runner: the setup actions are skipped there, the pinned Rust toolchain is
   installed there only, Homebrew's node and Python 3.11 go on PATH there only,
   and a later step fails the job unless python3 is 3.11.x and node is 18 or
   newer. That last step is RUN here against stub tools, not just read, and its
   copies in the two jobs are the same.
g. The steps conditioned on the runner's kind are exactly the ones listed in
   EXPECTED_GATES, in every workflow file, and no Homebrew path appears
   anywhere outside a step that runs on the self-hosted runner only: a
   GitHub-hosted job must not start resolving tools from a path that exists
   on one machine.
h. Each routed job puts Homebrew's rustup proxies on PATH, on the self-hosted
   runner only, BEFORE its dtolnay/rust-toolchain step, and fails with a clear
   message when the proxy is not there. The action calls `rustc +<version>`
   and does not add a proxy directory when rustup is already installed; the
   first trial run (2026-12-02) failed in it with `rustc: command not found`.
   The step is RUN here against a stand-in directory.

The conditions are routing, not a security boundary: a fork PR runs the fork's
copy of the workflow. The protection there is the repository setting "Require
approval for all external contributors", which no file in this repository can
check.

Run: python3 scripts/tests/test_batch_macos_runner_routing.py
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import yaml

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import batch_runner_routing as routing  # noqa: E402
import parity_lib  # noqa: E402
from posix_bash import posix_bash  # noqa: E402


class NoBash(Exception):
    """The step's shell cannot run here: the behavioural cases are skipped, said so."""


REPO_ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS = REPO_ROOT / ".github" / "workflows"
PARITY = WORKFLOWS / "parity.yml"


def _workflow_files():
    files = sorted(list(WORKFLOWS.glob("*.yml")) + list(WORKFLOWS.glob("*.yaml")))
    assert PARITY in files, f"no {PARITY}"
    return files


def _jobs(path):
    return yaml.safe_load(path.read_text(encoding="utf-8")).get("jobs") or {}


def _routed():
    """Every routed job, name -> job, across the routed workflow files (names are unique)."""
    out = {}
    for file_name, names in routing.ROUTED.items():
        path = WORKFLOWS / file_name
        assert path.is_file(), f"no {path}"
        jobs = _jobs(path)
        missing = [name for name in names if name not in jobs]
        assert not missing, f"jobs gone from {file_name}: {missing}"
        for name in names:
            assert name not in out, f"routed job name {name} is used twice"
            out[name] = jobs[name]
    return out


def _is_routed(path, name):
    return name in routing.ROUTED.get(path.name, ())


def test_exactly_the_routed_jobs_are_routed_and_the_copies_are_identical():
    for file_name, names in routing.ROUTED.items():
        with_expression = {
            name for name, job in _jobs(WORKFLOWS / file_name).items() if "${{" in str(job.get("runs-on", ""))
        }
        assert with_expression == set(names), (
            f"{file_name}: jobs with an expression in runs-on: {sorted(with_expression)}; "
            f"want exactly {sorted(names)}"
        )
    copies = {name: job["runs-on"] for name, job in _routed().items()}
    distinct = set(copies.values())
    assert len(distinct) == 1, f"the routing expression differs between jobs: {copies}"


def test_the_jobs_left_off_the_self_hosted_runner_stay_where_they_were_meant_to():
    jobs = _jobs(PARITY)
    assert jobs["commit-gate"]["runs-on"] == "macos-15", jobs["commit-gate"]["runs-on"]
    assert jobs["nightly-aggregate"]["runs-on"] == jobs["pr-aggregate"]["runs-on"] == "ubuntu-latest", (
        jobs["nightly-aggregate"]["runs-on"], jobs["pr-aggregate"]["runs-on"])
    metrics = _jobs(WORKFLOWS / "parity-metrics.yml")
    assert {name: job["runs-on"] for name, job in metrics.items()} == {"collect-metrics": "macos-15"}, metrics


def test_no_other_workflow_file_has_an_expression_in_runs_on():
    # baseline-audit, parity-metrics and r1-label name plain labels. An
    # expression there is a second routing nobody has reviewed.
    for path in _workflow_files():
        if path.name in routing.ROUTED:
            continue
        for name, job in _jobs(path).items():
            runs_on = job.get("runs-on", "")
            assert isinstance(runs_on, str) and "${{" not in runs_on, (
                f"{path.name}:{name} runs-on is not a plain label: {runs_on!r}"
            )


def test_the_self_hosted_runner_needs_both_conditions_and_falls_back_to_macos15():
    for name, job in _routed().items():
        parts = routing.assert_guarded_routing(job["runs-on"], name)
        assert sorted(parts["conditions"]) == sorted(routing.CONDITIONS), (name, parts["conditions"])
        for condition in routing.CONDITIONS:
            assert condition in job["runs-on"], f"{name}: runs-on lacks `{condition}`"
        assert job["runs-on"].rstrip().endswith("|| 'macos-15' }}"), (
            f"{name}: runs-on does not end in the macos-15 fallback: {job['runs-on']!r}"
        )
        assert routing.github_hosted_runner(job["runs-on"], name) == "macos-15"


def test_the_conditions_send_every_non_fork_run_and_no_fork_run_to_the_self_hosted_runner():
    repo = "owner/repo"
    runs = [
        # (switch, event, head repository, want the self-hosted runner)
        ("on", "pull_request", repo, True),
        ("on", "pull_request", "someone/fork", False),
        ("on", "pull_request", "", False),
        ("on", "push", None, True),
        ("on", "schedule", None, True),
        ("on", "workflow_dispatch", None, True),
        ("off", "pull_request", repo, False),
        ("off", "schedule", None, False),
        (None, "push", None, False),
        (None, "workflow_dispatch", None, False),
        # Actions compares strings ignoring case: `ON` routes like `on`.
        ("ON", "schedule", None, True),
        ("on", "pull_request", repo.upper(), True),
    ]
    for name, job in _routed().items():
        for switch, event, head, want in runs:
            got = routing.routes_to_self_hosted(job["runs-on"], switch=switch, event=event,
                                                head_repo=head, repository=repo)
            assert got is want, (
                f"{name}: switch={switch!r} event={event} head={head!r}: "
                f"{'self-hosted' if got else 'GitHub-hosted'}, want {'self-hosted' if want else 'GitHub-hosted'}"
            )


def test_no_secret_reaches_a_routed_job():
    for file_name in routing.ROUTED:
        document = yaml.safe_load((WORKFLOWS / file_name).read_text(encoding="utf-8"))
        top = json.dumps(document.get("env") or {})
        assert "secrets." not in top, (
            f"{file_name}: the workflow-level env holds a secret, and every job (the routed ones too) gets it: {top}"
        )
    for name, job in _routed().items():
        assert "secrets." not in json.dumps(job), f"{name} names a secret; a routed job may not"


def test_no_other_job_in_any_workflow_mentions_a_self_hosted_runner():
    for path in _workflow_files():
        for name, job in _jobs(path).items():
            if _is_routed(path, name):
                continue
            text = json.dumps(job)
            for word in routing.SELF_HOSTED_WORDS:
                assert word not in text, f"{path.name}:{name} mentions `{word}`; only the routed jobs may"
        if path.name not in routing.ROUTED:
            # Comments included: nothing in the other workflow files is about this runner.
            raw = path.read_text(encoding="utf-8")
            for word in routing.SELF_HOSTED_WORDS:
                assert word not in raw, f"{path.name} mentions `{word}`"


def test_a_routed_job_mentions_the_self_hosted_runner_only_in_its_routing():
    # In a routed job the words belong to `runs-on` and to the steps whose
    # condition is exactly `runner.environment == 'self-hosted'` (their names
    # say so too), nowhere else: no second label list, no script naming it.
    # Which steps carry that condition is pinned by EXPECTED_GATES below.
    for name, job in _routed().items():
        rest = dict(job)
        rest.pop("runs-on")
        rest["steps"] = [step for step in job["steps"]
                         if str(step.get("if", "")).strip() != routing.SELF_HOSTED_IF]
        text = json.dumps(rest)
        for word in routing.SELF_HOSTED_WORDS:
            assert word not in text, (
                f"{name} mentions `{word}` outside runs-on and its self-hosted-only steps"
            )


def test_each_routed_job_sets_the_target_dir_on_the_self_hosted_runner_only():
    for name, job in _routed().items():
        steps = job["steps"]
        found = [i for i, step in enumerate(steps) if routing.is_target_dir_step(step)]
        assert len(found) == 1, (
            f"{name}: want one step with `if: {routing.TARGET_DIR_STEP_IF}` and "
            f"`run: {routing.TARGET_DIR_STEP_RUN}`, found {len(found)}"
        )
        at = found[0]
        assert at > 0 and str(steps[at - 1].get("uses", "")).startswith("actions/checkout@"), (
            f"{name}: the target-dir step must come straight after checkout"
        )
        # CARGO_TARGET_DIR is set by the script that step runs and nowhere in
        # the job itself: an ungated write would move GitHub-hosted builds out
        # of the directory rust-cache saves. Nothing else runs the script.
        writers = [i for i, step in enumerate(steps) if "CARGO_TARGET_DIR" in json.dumps(step)]
        assert writers == [], f"{name}: CARGO_TARGET_DIR is set in the job, outside the script (steps {writers})"
        callers = [i for i, step in enumerate(steps) if routing.TARGET_DIR_SCRIPT in json.dumps(step)]
        assert callers == [at], f"{name}: {routing.TARGET_DIR_SCRIPT} is run outside the self-hosted step (steps {callers})"
        cargo = [i for i, step in enumerate(steps)
                 if "cargo " in str(step.get("run", "")) or "parity_swarm.py" in str(step.get("run", ""))]
        assert cargo, f"{name}: no step runs cargo"
        assert at < min(cargo), f"{name}: cargo runs before the target dir is set"


def test_only_the_routed_jobs_run_the_target_dir_script():
    for path in _workflow_files():
        for name, job in _jobs(path).items():
            if _is_routed(path, name):
                continue
            assert routing.TARGET_DIR_SCRIPT not in json.dumps(job), (
                f"{path.name}:{name} runs {routing.TARGET_DIR_SCRIPT}; it deletes a directory and belongs "
                "to the self-hosted step of the routed jobs only"
            )


def _target_dir_script():
    path = REPO_ROOT / routing.TARGET_DIR_SCRIPT
    assert path.is_file(), f"no {routing.TARGET_DIR_SCRIPT}; the routed jobs' target-dir step runs it"
    return path


def _code_lines(text):
    return [line.strip() for line in text.splitlines() if line.strip() and not line.strip().startswith("#")]


def test_the_target_dir_script_pins_its_path_its_limits_and_its_one_rm():
    lines = _code_lines(_target_dir_script().read_text(encoding="utf-8"))
    assert lines.count(f"max_used_gb={routing.MAX_USED_GB}") == 1, f"the size cap is not {routing.MAX_USED_GB} GB"
    assert lines.count(f"min_free_gb={routing.MIN_FREE_GB}") == 1, f"the free-space floor is not {routing.MIN_FREE_GB} GB"
    assert lines.count(f"max_total_gb={routing.MAX_TOTAL_GB}") == 1, f"the total cap is not {routing.MAX_TOTAL_GB} GB"
    for variable in ("max_used_gb=", "max_total_gb=", "min_free_gb=", "runner=", "target="):
        assigned = [line for line in lines if line.startswith(variable)]
        assert len(assigned) == 1, f"`{variable}` is assigned {len(assigned)} times: {assigned}"
    assert routing.TARGET_DIR_ASSIGNMENT in lines, f"the target dir is not `{routing.TARGET_DIR_ASSIGNMENT}`"
    # One deletion in the whole script, of exactly the target dir.
    removers = [line for line in lines
                if any(word in line.replace(";", " ").split() for word in ("rm", "rmdir", "unlink", "find", "mv"))]
    assert removers == [routing.TARGET_DIR_RM], f"the script's deleting commands are {removers}, want only `{routing.TARGET_DIR_RM}`"
    assert lines.count(routing.TARGET_DIR_ENV_LINE) == 1, f"the script does not end in `{routing.TARGET_DIR_ENV_LINE}`"
    assert lines[-1] == routing.TARGET_DIR_ENV_LINE, "the script does something after choosing the target dir"
    # The HOME and RUNNER_NAME checks come before the path is built or anything is deleted.
    text = "\n".join(lines)
    refusals = [i for i, line in enumerate(lines) if "::error::" in line]
    assert len(refusals) == 2, f"want two refusals (bad HOME, bad RUNNER_NAME), found {len(refusals)}"
    assert lines.index(routing.TARGET_DIR_ASSIGNMENT) > max(refusals), (
        "the script must refuse a bad HOME or RUNNER_NAME before it builds the path"
    )
    assert text.find(routing.TARGET_DIR_ASSIGNMENT) < text.find(routing.TARGET_DIR_RM), (
        "the script must build the path before it deletes"
    )
    # The runner name is the only thing appended to HOME, and its allowed
    # characters exclude `/`, so the path stays one level below HOME.
    assert "''|*[!A-Za-z0-9._-]*)" in lines, "the RUNNER_NAME character check is not the pinned one"


GB_KB = 1024 * 1024


RUNNER = "runner-1"
OTHER_RUNNER = "runner-2"


def _run_target_dir_script(home="real", used_kb=13 * GB_KB, free_kb=400 * GB_KB, make_dir=True,
                           du_output=None, df_output=None, runner=RUNNER, other_kb=10 * GB_KB):
    """Run the target-dir script against a temporary HOME with stub `du`, `df` and `rm`.

    `home` is "real" (the temporary home), None (HOME unset) or the literal
    value to give HOME. `runner` is RUNNER_NAME (None: unset). The home also
    holds another runner's dir (`du` reports `other_kb` for it) and the old
    shared `ci-target`; neither may ever be deleted. The `rm` stub records its
    arguments and deletes only below the temporary directory, so a broken
    script cannot delete anything of this host's. Returns a dict: rc, out, env
    (lines written to $GITHUB_ENV), rm (the stub's calls), target_exists,
    sibling_exists (True only if the sibling file, the other runner's dir and
    the old shared dir all survived), home, target.
    """
    script = _target_dir_script()
    bash = posix_bash()
    real_rm = shutil.which("rm")
    if bash is None or real_rm is None or os.name == "nt":
        raise NoBash("no POSIX bash and rm on this host (see posix_bash.py)")
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp).resolve()
        real_home = tmp / "home"
        target = real_home / f"ci-target-{runner or RUNNER}"
        sibling = real_home / "keep" / "file"
        sibling.parent.mkdir(parents=True)
        sibling.write_text("keep", encoding="utf-8")
        keep = [sibling]
        for name in (f"ci-target-{OTHER_RUNNER}", "ci-target"):
            other = real_home / name / "debug" / "artifact.o"
            other.parent.mkdir(parents=True)
            other.write_text("x", encoding="utf-8")
            keep.append(other)
        relative = tmp / "relhome" / f"ci-target-{runner or RUNNER}" / "debug"
        relative.mkdir(parents=True)
        if make_dir:
            (target / "debug").mkdir(parents=True)
            (target / "debug" / "artifact.o").write_text("x", encoding="utf-8")
        stubs = tmp / "stubs"
        stubs.mkdir()
        rm_log = tmp / "rm.log"
        if df_output is None:
            df_output = ("Filesystem 1024-blocks Used Available Capacity Mounted on\n"
                         f"/dev/stub {free_kb * 2} {free_kb} {free_kb} 50% /stub")
        if du_output is not None:
            du_stub = f"#!{bash}\nprintf '%s\\n' '{du_output}'\n"
        else:
            # One line per path argument, sized by the dir's name, as `du -sk` prints.
            du_stub = (
                f"#!{bash}\n"
                "for arg in \"$@\"; do\n"
                "  case \"$arg\" in\n"
                "    -*) continue ;;\n"
                f"    */ci-target-{runner or RUNNER}) size={used_kb} ;;\n"
                f"    */ci-target-{OTHER_RUNNER}) size={other_kb} ;;\n"
                "    *) size=999999999 ;;\n"
                "  esac\n"
                "  printf '%s\\t%s\\n' \"$size\" \"$arg\"\n"
                "done\n"
            )
        (stubs / "du").write_bytes(du_stub.encode("utf-8"))
        (stubs / "df").write_bytes(f"#!{bash}\nprintf '%b\\n' '{df_output}'\n".encode("utf-8"))
        (stubs / "rm").write_bytes((
            f"#!{bash}\n"
            f"echo \"$*\" >> '{rm_log}'\n"
            "for arg in \"$@\"; do\n"
            "  case \"$arg\" in\n"
            f"    -*|'{tmp}'/*) ;;\n"
            "    *) echo 'stub rm: refused a path outside the test directory' >&2; exit 1 ;;\n"
            "  esac\n"
            "done\n"
            f"exec '{real_rm}' \"$@\"\n"
        ).encode("utf-8"))
        for stub in stubs.iterdir():
            stub.chmod(0o755)
        github_env = tmp / "github_env"
        github_env.touch()
        env = {"PATH": f"{stubs}{os.pathsep}{os.environ.get('PATH', '/usr/bin:/bin')}",
               "GITHUB_ENV": str(github_env)}
        if home == "real":
            env["HOME"] = str(real_home)
        elif home is not None:
            env["HOME"] = home
        if runner is not None:
            env["RUNNER_NAME"] = runner
        proc = subprocess.run([bash, str(script)], capture_output=True, text=True, env=env, cwd=str(tmp), encoding="utf-8")
        return {
            "rc": proc.returncode,
            "out": proc.stdout + proc.stderr,
            "env": github_env.read_text(encoding="utf-8").splitlines(),
            "rm": rm_log.read_text(encoding="utf-8").splitlines() if rm_log.exists() else [],
            "target_exists": target.exists(),
            "sibling_exists": all(path.exists() for path in keep),
            "relative_exists": relative.exists(),
            "home": str(real_home),
            "target": str(target),
        }


def _assert_chose_the_target_dir_and_printed_no_path(label, result):
    assert result["rc"] == 0, f"{label}: the script failed (rc={result['rc']})\n{result['out']}"
    assert result["env"] == [f"CARGO_TARGET_DIR={result['target']}"], f"{label}: $GITHUB_ENV got {result['env']}"
    assert result["target"].startswith(result["home"] + "/ci-target-"), result["target"]
    assert result["sibling_exists"], f"{label}: something beside this runner's target dir was deleted"
    assert result["home"] not in result["out"] and "ci-target" not in result["out"], (
        f"{label}: the script printed a path\n{result['out']}"
    )


def test_the_target_dir_is_kept_under_both_limits():
    try:
        cases = {
            "13 GB used, 400 GB free": dict(used_kb=13 * GB_KB, free_kb=400 * GB_KB),
            "exactly at the cap": dict(used_kb=routing.MAX_USED_GB * GB_KB, free_kb=400 * GB_KB),
            "exactly at the floor": dict(used_kb=13 * GB_KB, free_kb=routing.MIN_FREE_GB * GB_KB),
            "exactly at the total cap": dict(used_kb=60 * GB_KB, other_kb=(routing.MAX_TOTAL_GB - 60) * GB_KB),
        }
        for label, sizes in cases.items():
            result = _run_target_dir_script(**sizes)
            _assert_chose_the_target_dir_and_printed_no_path(label, result)
            assert result["target_exists"] and result["rm"] == [], f"{label}: the target dir was deleted\n{result['out']}"
            assert "kept" in result["out"] and "GB" in result["out"], f"{label}: no line saying it was kept\n{result['out']}"
        result = _run_target_dir_script(make_dir=False)
        _assert_chose_the_target_dir_and_printed_no_path("no target dir yet", result)
        assert result["rm"] == [], f"no target dir yet: rm ran: {result['rm']}"
    except NoBash as exc:
        _skip_or_raise(exc)


def test_the_target_dir_is_deleted_over_the_size_cap_or_under_the_free_space_floor():
    try:
        over = _run_target_dir_script(used_kb=routing.MAX_USED_GB * GB_KB + 1, free_kb=400 * GB_KB)
        low = _run_target_dir_script(used_kb=13 * GB_KB, free_kb=routing.MIN_FREE_GB * GB_KB - 1)
        big = _run_target_dir_script(used_kb=95 * GB_KB + GB_KB // 2, free_kb=400 * GB_KB)
        for label, result in (("over the size cap", over), ("under the free-space floor", low), ("95.5 GB", big)):
            _assert_chose_the_target_dir_and_printed_no_path(label, result)
            assert not result["target_exists"], f"{label}: the target dir is still there\n{result['out']}"
            assert result["rm"] == [f"-rf -- {result['target']}"], f"{label}: rm was called with {result['rm']}"
            said = [line for line in result["out"].splitlines() if line.strip()]
            assert len(said) == 1 and "wiped" in said[0], f"{label}: want one line saying it was wiped\n{result['out']}"
        assert f"{routing.MAX_USED_GB} GB cap" in over["out"] and "floor" not in over["out"], over["out"]
        assert f"{routing.MIN_FREE_GB} GB floor" in low["out"] and "cap" not in low["out"], low["out"]
        assert "freed 13.0 GB" in low["out"], f"the line does not give the size freed\n{low['out']}"
        assert "95.5 GB" in big["out"] and "freed 95.5 GB" in big["out"], big["out"]
    except NoBash as exc:
        _skip_or_raise(exc)


def test_the_target_dir_is_left_alone_when_a_size_cannot_be_read():
    try:
        cases = {
            "du prints nothing usable": dict(du_output="du: cannot read"),
            "df prints nothing usable": dict(df_output="df: no such volume"),
        }
        for label, outputs in cases.items():
            result = _run_target_dir_script(used_kb=500 * GB_KB, free_kb=1 * GB_KB, **outputs)
            _assert_chose_the_target_dir_and_printed_no_path(label, result)
            assert result["target_exists"] and result["rm"] == [], f"{label}: deleted on a size it could not read"
            assert "::warning::" in result["out"], f"{label}: no warning\n{result['out']}"
    except NoBash as exc:
        _skip_or_raise(exc)


def test_the_target_dir_script_refuses_a_home_that_could_widen_the_path():
    try:
        # Every case would be over the cap, so a script that went ahead would delete.
        homes = {
            "HOME unset": None,
            "HOME empty": "",
            "HOME is the root": "/",
            "HOME is the root, doubled": "//",
            "HOME resolves to the root": "/.",
            "HOME is relative": "relhome",
            "HOME does not exist": "/nonexistent-home-for-this-guard",
        }
        for label, home in homes.items():
            result = _run_target_dir_script(home=home, used_kb=500 * GB_KB, free_kb=1 * GB_KB)
            assert result["rc"] != 0, f"{label}: the script went ahead\n{result['out']}"
            assert "::error::" in result["out"], f"{label}: refused without saying why\n{result['out']}"
            assert result["rm"] == [], f"{label}: rm was called with {result['rm']}"
            assert result["env"] == [], f"{label}: $GITHUB_ENV got {result['env']}"
            assert result["relative_exists"] and result["target_exists"] and result["sibling_exists"], (
                f"{label}: something was deleted"
            )
    except NoBash as exc:
        _skip_or_raise(exc)


def test_each_runner_gets_its_own_target_dir():
    try:
        first = _run_target_dir_script(runner=RUNNER)
        second = _run_target_dir_script(runner="aftermath-2.b_c")
        for label, result in (("first runner", first), ("second runner", second)):
            _assert_chose_the_target_dir_and_printed_no_path(label, result)
        assert first["env"][0].endswith(f"/ci-target-{RUNNER}"), first["env"]
        assert second["env"][0].endswith("/ci-target-aftermath-2.b_c"), second["env"]
    except NoBash as exc:
        _skip_or_raise(exc)


def test_the_target_dir_is_deleted_when_the_runners_dirs_together_pass_the_total_cap():
    # Each dir is under the per-runner cap; together they are over the total.
    # Only THIS runner's dir goes; the other runner's (and the old shared one) stay.
    try:
        result = _run_target_dir_script(used_kb=60 * GB_KB, other_kb=(routing.MAX_TOTAL_GB - 60) * GB_KB + 1)
        _assert_chose_the_target_dir_and_printed_no_path("over the total cap", result)
        assert not result["target_exists"], f"over the total cap: the target dir is still there\n{result['out']}"
        assert result["rm"] == [f"-rf -- {result['target']}"], f"over the total cap: rm was called with {result['rm']}"
        assert f"{routing.MAX_TOTAL_GB} GB total cap" in result["out"] and "freed 60.0 GB" in result["out"], result["out"]
    except NoBash as exc:
        _skip_or_raise(exc)


def test_the_target_dir_script_refuses_a_runner_name_that_could_widen_the_path():
    try:
        names = {
            "RUNNER_NAME unset": None,
            "RUNNER_NAME empty": "",
            "a slash": "a/b",
            "a parent step": "../x",
            "only a slash": "/",
            "a space": "runner 1",
            "a glob": "runner*",
            "a command substitution": "$(true)",
            "a newline": "runner\n1",
        }
        for label, name in names.items():
            result = _run_target_dir_script(runner=name, used_kb=500 * GB_KB, free_kb=1 * GB_KB)
            assert result["rc"] != 0, f"{label}: the script went ahead\n{result['out']}"
            assert "::error::" in result["out"] and "RUNNER_NAME" in result["out"], (
                f"{label}: refused without saying why\n{result['out']}"
            )
            assert result["rm"] == [], f"{label}: rm was called with {result['rm']}"
            assert result["env"] == [], f"{label}: $GITHUB_ENV got {result['env']}"
            assert result["sibling_exists"], f"{label}: something was deleted"
    except NoBash as exc:
        _skip_or_raise(exc)


def test_rust_cache_runs_only_on_github_hosted_runners_in_routed_jobs():
    for name, job in _routed().items():
        for step in job["steps"]:
            if str(step.get("uses", "")).startswith("Swatinem/rust-cache@"):
                assert str(step.get("if", "")).strip() == "runner.environment == 'github-hosted'", (
                    f"{name}: rust-cache must run only on GitHub-hosted runners (if: {step.get('if')!r})"
                )


SH = routing.SELF_HOSTED_IF
GH = routing.GITHUB_HOSTED_IF
_SUITE_GATES = [("target-dir", SH), ("rustup-path", SH), ("Swatinem/rust-cache", GH)]
# Every step, in any workflow file, whose text mentions `runner.environment`:
# job -> [(step, condition)] in step order. Anything else conditioned on the
# runner's kind fails, in a routed job or out of one.
_SWARM_GATES = [
    ("target-dir", SH),
    ("actions/setup-node", GH),
    ("actions/setup-python", GH),
    ("rustup-path", SH),
    ("dtolnay/rust-toolchain", SH),
    (routing.PATH_STEP_NAME, SH),
    (routing.VERSION_STEP_NAME, SH),
]
# (workflow file, job) -> its gated steps.
EXPECTED_GATES = {
    ("parity.yml", "f1-test-compile"): _SUITE_GATES,
    ("parity.yml", "unit-suites"): _SUITE_GATES,
    ("parity.yml", "render-suites"): _SUITE_GATES,
    ("parity.yml", "capture-suites"): _SUITE_GATES,
    ("parity.yml", "pr-swarm"): _SWARM_GATES,
    ("parity.yml", "nightly-swarm"): _SWARM_GATES,
    ("develop-compile.yml", "compile"): _SUITE_GATES,
}


def _swarm_steps(job=routing.SWARM_JOB):
    return _routed()[job]["steps"]


def _one_step(steps, kind, job=routing.SWARM_JOB):
    found = [(i, step) for i, step in enumerate(steps) if routing.step_kind(step) == kind]
    assert len(found) == 1, f"{job}: want one `{kind}` step, found {len(found)}"
    return found[0]


def test_the_steps_conditioned_on_the_runner_kind_are_exactly_the_known_ones():
    for path in _workflow_files():
        for name, job in _jobs(path).items():
            gated = [
                (routing.step_kind(step), str(step.get("if", "")).strip())
                for step in job.get("steps") or []
                if "runner.environment" in json.dumps(step)
            ]
            want = EXPECTED_GATES.get((path.name, name), [])
            assert gated == want, (
                f"{path.name}:{name}: steps conditioned on the runner's kind are {gated}; want {want}"
            )
            rest = {k: v for k, v in job.items() if k != "steps"}
            assert "runner.environment" not in json.dumps(rest), (
                f"{path.name}:{name} mentions runner.environment outside its steps"
            )


def test_the_swarm_jobs_use_the_setup_actions_on_github_hosted_runners_only_and_unchanged():
    for job in routing.SWARM_JOBS:
        steps = _swarm_steps(job)
        _, node = _one_step(steps, "actions/setup-node", job)
        _, python = _one_step(steps, "actions/setup-python", job)
        for step in (node, python):
            assert str(step.get("if", "")).strip() == GH, (
                f"{job}: {step['uses']} must run only on GitHub-hosted runners (if: {step.get('if')!r})"
            )
        # What a GitHub-hosted run gets is what it got before the routing.
        assert node == {"uses": "actions/setup-node@v4", "if": GH, "with": {"node-version": "20"}}, node
        assert python == {"uses": "actions/setup-python@v5", "if": GH, "with": {"python-version": "3.11"}}, python


def test_only_the_swarm_jobs_install_their_toolchain_on_the_self_hosted_runner_alone():
    for name, job in _routed().items():
        toolchains = [s for s in job["steps"] if str(s.get("uses", "")).startswith("dtolnay/rust-toolchain@")]
        assert len(toolchains) == 1, f"{name}: want one rust-toolchain step, found {len(toolchains)}"
        step = toolchains[0]
        assert step["uses"] == "dtolnay/rust-toolchain@1.91.0", f"{name}: {step['uses']}"
        if name in routing.SWARM_JOBS:
            # The swarm jobs had no toolchain step: GitHub's image supplies
            # cargo. A step that also ran there would change the GitHub-hosted job.
            assert str(step.get("if", "")).strip() == SH, (
                f"{name}: the toolchain step must run only on the self-hosted runner (if: {step.get('if')!r})"
            )
        else:
            assert "if" not in step, f"{name}: the toolchain step has always run on every runner (if: {step['if']!r})"


def test_the_swarm_jobs_put_homebrew_on_path_then_check_versions_before_using_the_tools():
    checks = {}
    for job in routing.SWARM_JOBS:
        steps = _swarm_steps(job)
        writers = [i for i, step in enumerate(steps) if "GITHUB_PATH" in json.dumps(step)]
        at_path, path_step = _one_step(steps, routing.PATH_STEP_NAME, job)
        at_rustup, _ = _one_step(steps, "rustup-path", job)
        # The rustup-path step writes first, so the Python 3.11 line is still the
        # last one written and `python3` still resolves there.
        assert writers == [at_rustup, at_path], (
            f"{job}: steps writing $GITHUB_PATH are {writers}, want the rustup-path step "
            f"({at_rustup}) and then the PATH step ({at_path})"
        )
        assert str(path_step.get("if", "")).strip() == SH, f"{job}: PATH step is not self-hosted only: {path_step.get('if')!r}"
        lines = [line.strip() for line in str(path_step.get("run", "")).splitlines() if line.strip()]
        assert lines == routing.PATH_STEP_RUN_LINES, (
            f"{job}: the PATH step runs {lines}; want {routing.PATH_STEP_RUN_LINES} "
            "(in this order: the last line written to $GITHUB_PATH comes first on PATH)"
        )
        at_check, check = _one_step(steps, routing.VERSION_STEP_NAME, job)
        assert str(check.get("if", "")).strip() == SH, f"{job}: version check is not self-hosted only: {check.get('if')!r}"
        at_toolchain, _ = _one_step(steps, "dtolnay/rust-toolchain", job)
        # A $GITHUB_PATH write reaches later steps only, so the check is its own
        # step after the PATH step; cargo comes from the toolchain step before it.
        assert at_toolchain < at_check and at_path < at_check, (job, at_toolchain, at_path, at_check)
        users = [i for i, step in enumerate(steps)
                 if i != at_check and any(tool in str(step.get("run", "")) for tool in ("npm ", "cargo ", "python3 "))]
        assert users, f"{job}: no step uses npm, cargo or python3"
        assert at_check < min(users), f"{job}: step {min(users)} uses the tools before the version check (step {at_check})"
        checks[job] = check
    first = checks[routing.SWARM_JOB]
    for job, check in checks.items():
        assert check == first, f"the version check in {job} differs from the one in {routing.SWARM_JOB}; it is RUN here from pr-swarm only"


def _strip_self_hosted_steps(node):
    """A copy of a parsed workflow without the steps that run on the self-hosted runner only."""
    if isinstance(node, dict):
        out = {}
        for key, value in node.items():
            if key == "steps" and isinstance(value, list):
                value = [s for s in value
                         if not (isinstance(s, dict) and str(s.get("if", "")).strip() == SH)]
            out[str(key)] = _strip_self_hosted_steps(value)
        return out
    if isinstance(node, list):
        return [_strip_self_hosted_steps(item) for item in node]
    return node


def test_no_homebrew_path_outside_a_self_hosted_only_step():
    for path in _workflow_files():
        document = yaml.safe_load(path.read_text(encoding="utf-8"))
        # The steps that name a Homebrew path are the two known ones.
        for name, job in (document.get("jobs") or {}).items():
            for step in job.get("steps") or []:
                if routing.HOMEBREW_MARK in json.dumps(step):
                    kind = routing.step_kind(step)
                    assert _is_routed(path, name) and (
                        kind == "rustup-path" or (name in routing.SWARM_JOBS and kind == routing.PATH_STEP_NAME)
                    ), f"{path.name}:{name}: step `{kind}` names a Homebrew path"
        rest = json.dumps(_strip_self_hosted_steps(document))
        assert routing.HOMEBREW_MARK not in rest, (
            f"{path.name}: `{routing.HOMEBREW_MARK}` appears outside a step with `if: {SH}`; "
            "a GitHub-hosted job must not depend on that machine's paths"
        )


def test_each_routed_job_puts_the_rustup_proxies_on_path_before_the_toolchain_step():
    copies = {}
    for name, job in _routed().items():
        steps = job["steps"]
        found = [i for i, step in enumerate(steps) if routing.is_rustup_path_step(step)]
        assert len(found) == 1, (
            f"{name}: want one `{routing.RUSTUP_STEP_NAME}` step (if: {SH}; checks "
            f"{routing.RUSTUP_BIN}/rustc, then `{routing.RUSTUP_STEP_PATH_LINE}`), found {len(found)}"
        )
        at = found[0]
        toolchain = [i for i, step in enumerate(steps)
                     if str(step.get("uses", "")).startswith("dtolnay/rust-toolchain@")]
        assert len(toolchain) == 1, f"{name}: want one rust-toolchain step, found {len(toolchain)}"
        assert at < toolchain[0], (
            f"{name}: the rustup-path step (step {at}) must come before dtolnay/rust-toolchain "
            f"(step {toolchain[0]}): the action runs `rustc +<version>` and a $GITHUB_PATH write "
            "reaches later steps only"
        )
        # Every mention of the proxy directory in the job is that step.
        mentions = [i for i, step in enumerate(steps) if routing.RUSTUP_BIN in json.dumps(step)]
        assert mentions == [at], f"{name}: {routing.RUSTUP_BIN} is named outside the rustup-path step (steps {mentions})"
        copies[name] = steps[at]
    first = copies[routing.ROUTED_JOBS[0]]
    for name, step in copies.items():
        assert step == first, f"the rustup-path step in {name} differs from the one in {routing.ROUTED_JOBS[0]}"


def _run_rustup_path_step(proxy):
    """Run the rustup-path step with the proxy directory replaced by a temporary one.

    `proxy` is "executable", "plain" (a file without the execute bit) or
    "missing". Returns (exit status, output, lines written to $GITHUB_PATH, the directory).
    """
    step = next(s for s in _routed()["unit-suites"]["steps"] if routing.is_rustup_path_step(s))
    bash = posix_bash()
    if bash is None or os.name == "nt":
        raise NoBash("no POSIX bash on this host (see posix_bash.py)")
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        bin_dir = tmp / "rustup" / "bin"
        bin_dir.mkdir(parents=True)
        if proxy != "missing":
            rustc = bin_dir / "rustc"
            rustc.write_bytes(b"#!/bin/sh\n")
            rustc.chmod(0o755 if proxy == "executable" else 0o644)
        run = str(step["run"])
        assert routing.RUSTUP_BIN in run
        script = tmp / "step.sh"
        script.write_bytes(run.replace(routing.RUSTUP_BIN, str(bin_dir)).encode("utf-8"))
        github_path = tmp / "github_path"
        github_path.touch()
        proc = subprocess.run([bash, str(script)], capture_output=True, text=True,
                              env={"PATH": os.environ.get("PATH", "/usr/bin:/bin"),
                                   "GITHUB_PATH": str(github_path)}, encoding="utf-8")
        written = github_path.read_text(encoding="utf-8").splitlines()
        return proc.returncode, proc.stdout + proc.stderr, written, str(bin_dir)


def test_the_rustup_path_step_adds_the_proxies_and_fails_clearly_without_them():
    try:
        rc, out, written, bin_dir = _run_rustup_path_step("executable")
        assert rc == 0, f"the step failed with an executable rustc proxy (rc={rc})\n{out}"
        assert written == [bin_dir], f"$GITHUB_PATH got {written}, want [{bin_dir!r}]"
        assert "::error::" not in out, out
        for proxy in ("missing", "plain"):
            rc, out, written, bin_dir = _run_rustup_path_step(proxy)
            assert rc != 0, f"rustc proxy {proxy}: the step passed\n{out}"
            assert "::error::" in out and f"{bin_dir}/rustc" in out, (
                f"rustc proxy {proxy}: the step failed without naming the file it wants\n{out}"
            )
            assert written == [], f"rustc proxy {proxy}: the step still wrote {written} to $GITHUB_PATH"
    except NoBash as exc:
        _skip_or_raise(exc)


def _run_version_check(tools):
    """Run pr-swarm's version-check step with stub tools. `tools` maps name -> `--version` output.

    PATH holds the stubs and `head` and nothing else, so a tool left out of
    `tools` is missing, whatever this host has installed. Returns (exit status, output).
    """
    _, step = _one_step(_swarm_steps(), routing.VERSION_STEP_NAME)
    bash = posix_bash()
    head = shutil.which("head")
    if bash is None or head is None or os.name == "nt":
        raise NoBash("no POSIX bash and head on this host (see posix_bash.py)")
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        bin_dir = tmp / "bin"
        bin_dir.mkdir()
        os.symlink(head, bin_dir / "head")
        for tool, version in tools.items():
            stub = bin_dir / tool
            stub.write_bytes(f"#!{bash}\necho '{version}'\n".encode("utf-8"))
            stub.chmod(0o755)
        script = tmp / "step.sh"
        script.write_bytes(str(step["run"]).encode("utf-8"))
        proc = subprocess.run([bash, str(script)], capture_output=True, text=True,
                              env={"PATH": str(bin_dir)}, encoding="utf-8")
        return proc.returncode, proc.stdout + proc.stderr


GOOD_TOOLS = {"python3": "Python 3.11.9", "node": "v26.1.0", "npm": "11.3.0", "cargo": "cargo 1.91.0 (ea2d97820 2025-10-10)"}


def _skip_or_raise(exc):
    if "pytest" in sys.modules and __name__ != "__main__":
        import pytest
        pytest.skip(str(exc))
    raise exc


def test_the_version_check_passes_python_311_and_node_18_or_newer():
    try:
        rc, out = _run_version_check(GOOD_TOOLS)
        assert rc == 0, f"the version check failed a good machine (rc={rc})\n{out}"
        for version in GOOD_TOOLS.values():
            assert version in out, f"`{version}` is not printed\n{out}"
        rc, out = _run_version_check({**GOOD_TOOLS, "node": "v18.0.0", "python3": "Python 3.11.0"})
        assert rc == 0, f"node 18.0.0 with Python 3.11.0 must pass (rc={rc})\n{out}"
    except NoBash as exc:
        _skip_or_raise(exc)


def test_the_version_check_fails_a_wrong_python_an_old_node_or_a_missing_tool():
    wrong = {
        "python 3.9 (the system one)": {**GOOD_TOOLS, "python3": "Python 3.9.6"},
        "python 3.13": {**GOOD_TOOLS, "python3": "Python 3.13.1"},
        "python 3.110": {**GOOD_TOOLS, "python3": "Python 3.110.0"},
        "python 2": {**GOOD_TOOLS, "python3": "Python 2.7.18"},
        "node 17": {**GOOD_TOOLS, "node": "v17.9.1"},
        "node 8": {**GOOD_TOOLS, "node": "v8.17.0"},
        "node unreadable": {**GOOD_TOOLS, "node": "not a version"},
    }
    for tool in GOOD_TOOLS:
        wrong[f"{tool} missing"] = {k: v for k, v in GOOD_TOOLS.items() if k != tool}
    try:
        for label, tools in wrong.items():
            rc, out = _run_version_check(tools)
            assert rc != 0, f"{label}: the version check passed\n{out}"
            assert "::error::" in out, f"{label}: the check failed without saying why\n{out}"
            assert "OK:" not in out, f"{label}: the check printed OK and failed\n{out}"
        rc, out = _run_version_check({**GOOD_TOOLS, "python3": "Python 3.9.6"})
        assert "3.11" in out and "3.9.6" in out, f"the Python message does not name both versions\n{out}"
        rc, out = _run_version_check({**GOOD_TOOLS, "node": "v17.9.1"})
        assert "18" in out and "v17.9.1" in out, f"the node message does not name both versions\n{out}"
        rc, out = _run_version_check({k: v for k, v in GOOD_TOOLS.items() if k != "cargo"})
        assert "cargo is not on PATH" in out, out
    except NoBash as exc:
        _skip_or_raise(exc)


def test_a_plain_self_hosted_label_or_an_unknown_expression_is_refused():
    # The reader the other guards use: it must not hand back a label for a
    # runs-on it cannot vouch for.
    good = _routed()["unit-suites"]["runs-on"]
    same_repo = " || github.event.pull_request.head.repo.full_name == github.repository"
    assert same_repo in good
    bad = [
        "self-hosted",
        ["self-hosted", "macOS", "ARM64", "aftermath"],
        "${{ vars.RUNNER }}",
        good.replace(same_repo, ""),
        good.replace(same_repo, " || true"),
        good.replace("vars.AFTERMATH_RUNNER == 'on' && ", ""),
        good.replace("vars.AFTERMATH_RUNNER == 'on'", "vars.AFTERMATH_RUNNER == 'on' || true"),
        good.replace("github.event_name != 'pull_request'", "github.event_name == 'push'"),
        good.replace("!= 'pull_request'", "!= 'pull_request_target'"),
        good.replace("'macos-15'", "'ubuntu-latest'"),
        good.replace('"aftermath"', '"other"'),
    ]
    for runs_on in bad:
        try:
            routing.github_hosted_runner(runs_on, "probe")
        except AssertionError:
            continue
        raise AssertionError(f"github_hosted_runner accepted {runs_on!r}")
    assert routing.github_hosted_runner("ubuntu-latest", "probe") == "ubuntu-latest"
    assert routing.github_hosted_runner(good, "probe") == "macos-15"


def test_the_swarm_finds_its_binary_under_cargo_target_dir():
    saved = os.environ.get("CARGO_TARGET_DIR")
    try:
        os.environ.pop("CARGO_TARGET_DIR", None)
        assert parity_lib.parity_capture_binary() == parity_lib.REPO_ROOT / "target" / "release" / ("parity-capture.exe" if os.name == "nt" else "parity-capture")
        os.environ["CARGO_TARGET_DIR"] = ""
        assert parity_lib.cargo_target_dir() == parity_lib.REPO_ROOT / "target"
        absolute = str(Path(os.sep) / "somewhere" / "ci-target")
        os.environ["CARGO_TARGET_DIR"] = absolute
        assert parity_lib.parity_capture_binary() == Path(absolute) / "release" / "parity-capture"
        os.environ["CARGO_TARGET_DIR"] = "elsewhere"
        assert parity_lib.cargo_target_dir() == parity_lib.REPO_ROOT / "elsewhere"
    finally:
        if saved is None:
            os.environ.pop("CARGO_TARGET_DIR", None)
        else:
            os.environ["CARGO_TARGET_DIR"] = saved
    # No path to the binary is spelled out past the helper.
    source = (REPO_ROOT / "scripts" / "parity_lib.py").read_text(encoding="utf-8")
    assert source.count('"release" / "parity-capture"') == 1, (
        "parity_lib.py builds the parity-capture path somewhere other than parity_capture_binary()"
    )


if __name__ == "__main__":
    assert PARITY.exists(), f"no workflow at {PARITY}"
    failed = 0
    for name, fn in sorted(globals().items()):
        if name.startswith("test_") and callable(fn):
            try:
                fn()
                print(f"ok  {name}")
            except NoBash as exc:
                print(f"skip {name}: {exc}")
            except AssertionError as exc:
                failed = 1
                print(f"FAIL {name}: {exc}")
    if failed:
        sys.exit(1)
    print("PASS: only switch-on, non-fork runs reach the self-hosted runner, with no secret")
