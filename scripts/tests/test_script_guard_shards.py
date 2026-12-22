"""SCRIPT-GUARDS-SHARDS: CI's script-guards job runs the guard files in shards, each file in exactly one.

The job ran every `scripts/tests/test_*.py` twice in one runner (`python3 <file>`, then pytest), and
grew from about a minute to 9.6 min at p90 (December 2026 runs: the python3 loop about 300 s, pytest
about 230 s), past its 10-minute timeout on #1986 and #2051 with no test failing. The job now runs
in `SHARDS` matrix shards; `scripts/maint/guard_shards.py` deals the files to them, the slowest first
onto the lightest shard, so no file is dropped and no shard carries the slow ones together.

Run by CI's script-guards job (python3 and pytest) and the gate's scripts stage.
Run: python3 scripts/tests/test_script_guard_shards.py
"""

import importlib.util
import sys
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[2]
WORKFLOW = ROOT / ".github" / "workflows" / "parity.yml"


def _shards():
    spec = importlib.util.spec_from_file_location("guard_shards", ROOT / "scripts" / "maint" / "guard_shards.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _job():
    return yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]["script-guards"]


def _files():
    return sorted(str(p.relative_to(ROOT)) for p in (ROOT / "scripts" / "tests").glob("test_*.py"))


def test_every_guard_file_is_in_exactly_one_shard():
    gs = _shards()
    files = _files()
    dealt = [f for shard in range(gs.SHARDS) for f in gs.shard(files, shard, gs.SHARDS)]
    assert sorted(dealt) == files, "a file is missing from every shard, or in two"


def test_a_new_file_joins_a_shard_without_a_weight():
    gs = _shards()
    files = ["scripts/tests/test_a.py", "scripts/tests/test_brand_new.py", "scripts/tests/test_stress_tool.py"]
    dealt = [f for shard in range(3) for f in gs.shard(files, shard, 3)]
    assert sorted(dealt) == files


def test_the_slow_files_are_spread_over_the_shards():
    gs = _shards()
    files = _files()
    loads = [sum(gs.weight(f) for f in gs.shard(files, s, gs.SHARDS)) for s in range(gs.SHARDS)]
    total = sum(loads)
    heaviest = max(gs.weight(f) for f in files)
    # Dealt slowest-first onto the lightest shard: no shard is over its even share by more than one file.
    assert max(loads) <= total / gs.SHARDS + heaviest, loads


def test_the_job_is_a_matrix_of_the_shards_both_runners_use():
    gs = _shards()
    job = _job()
    assert job["strategy"]["matrix"]["shard"] == list(range(gs.SHARDS))
    assert job["strategy"]["fail-fast"] is False, "one red shard must not cancel the others' receipts"
    runs = [str(s.get("run", "")) for s in job["steps"]]
    loop = next(r for r in runs if 'python3 "$t"' in r)
    pytest = next(r for r in runs if "-m pytest" in r and "scripts/tests" in r)
    for body in (loop, pytest):
        assert f"scripts/maint/guard_shards.py ${{{{ matrix.shard }}}} {gs.SHARDS} " in body, body
        assert "scripts/tests/test_*.py" in body, "globbed, so a new guard joins CI by existing"


def test_the_numpy_steps_run_in_one_shard():
    job = _job()
    for step in job["steps"]:
        if "numpy-ref" in str(step.get("run", "")):
            assert step.get("if") == "matrix.shard == 0", step["name"]


def test_the_timeout_is_twice_the_measured_p90():
    gs = _shards()
    assert _job()["timeout-minutes"] >= 2 * gs.UNSHARDED_P90_MINUTES


if __name__ == "__main__":
    failed = 0
    for name, fn in list(globals().items()):
        if name.startswith("test_") and callable(fn):
            try:
                fn()
                print(f"ok   {name}")
            except Exception as e:  # noqa: BLE001 - report every guard, then fail
                failed += 1
                print(f"FAIL {name}: {type(e).__name__}: {e}")
    sys.exit(1 if failed else 0)
