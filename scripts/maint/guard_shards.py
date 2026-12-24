#!/usr/bin/env python3
"""Deal CI's guard files to the script-guards job's shards (SCRIPT-GUARDS-SHARDS).

    python3 scripts/maint/guard_shards.py SHARD COUNT FILE...

prints the files shard SHARD (0-based) of COUNT runs, one per line. Every file goes to exactly one
shard: the slowest first, each onto the shard with the least time so far (ties to the lower shard),
so the slow files do not end up together. A file without a measured weight counts as DEFAULT_WEIGHT,
so a new guard joins a shard by existing.

WEIGHTS are seconds per file under `python3 <file>` in parity.yml's script-guards job, run 50506075690
(2026-12-19, the step's group timings); the pytest step takes about three quarters of that again.
Files under 2 s are left to the default. Re-measure when a shard runs well over its share.
"""

import sys
from pathlib import Path

# The job's matrix size. parity.yml's `strategy.matrix.shard` lists 0..SHARDS-1
# (scripts/tests/test_script_guard_shards.py checks it).
SHARDS = 4

# The unsharded job's p90 wall-clock over its completed December 2026 runs (9.6 min; the slowest
# runs hit the 10-minute timeout instead). The job's timeout is at least twice this.
UNSHARDED_P90_MINUTES = 9.6

DEFAULT_WEIGHT = 1.0

WEIGHTS = {
    "test_stress_tool.py": 53,
    "test_gate_state_dirs.py": 40,
    "test_realsite_oracle_reap.py": 38,
    "test_paint_oracle_gate.py": 32,
    "test_replay_tools.py": 20,
    "test_disk_sweep.py": 19,
    "test_gate_replayset.py": 14,
    "test_gate_rw_smoke.py": 13,
    "test_ci_job_hook.py": 12,
    "test_receipt_no_host_paths.py": 12,
    "test_parity_image.py": 7,
    "test_realsite_oracle_blocked.py": 5,
    "test_no_personal_names.py": 4,
    "test_gate_lanes.py": 4,
    "test_test262_driver.py": 4,
    "test_sg_diff.py": 3,
    "test_no_unguarded_nullable_diff.py": 3,
    "test_batch_macos_runner_routing.py": 2,
    "test_census2x.py": 2,
}


def weight(path: str) -> float:
    return float(WEIGHTS.get(Path(path).name, DEFAULT_WEIGHT))


def shard(files, index: int, count: int) -> list:
    """The files of shard `index` of `count`, in name order."""
    if not 0 <= index < count:
        raise ValueError(f"shard {index} is not in 0..{count - 1}")
    loads = [0.0] * count
    dealt = [[] for _ in range(count)]
    for f in sorted(set(files), key=lambda f: (-weight(f), f)):
        lightest = min(range(count), key=lambda s: (loads[s], s))
        loads[lightest] += weight(f)
        dealt[lightest].append(f)
    return sorted(dealt[index])


def main(argv) -> int:
    if len(argv) < 3:
        print(__doc__.strip().splitlines()[2].strip(), file=sys.stderr)
        return 2
    index, count, files = int(argv[0]), int(argv[1]), argv[2:]
    for f in shard(files, index, count):
        print(f)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
