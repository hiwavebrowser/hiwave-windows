"""
test_replay_tools.py: runs tools/replay/test_replay.py (unittest) from CI's script-guards job.

The replay server's own tests (URL normalisation, the server, concat assembly, the trace diff and the
Chrome helper's self-test) lived beside the tool and nothing in CI ran them. script-guards runs every
scripts/tests/test_*.py with plain python3 and sets up node, which the Chrome helper's self-test
needs. Exits with unittest's code. Under pytest, test_replay_tool_suite runs the same suite.
"""

import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]


def run_suite() -> int:
    return subprocess.call([sys.executable, "-m", "unittest", "-v", str(ROOT / "tools" / "replay" / "test_replay.py")], cwd=str(ROOT))


def test_replay_tool_suite():
    # pytest (the gate's runner) collects this; script-guards runs the file with plain python3.
    assert run_suite() == 0


if __name__ == "__main__":
    sys.exit(run_suite())
