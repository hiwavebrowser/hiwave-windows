"""
test_stress_tool.py: runs tools/stress/tests (pytest) from CI's script-guards job.

The stress tool's own tests use pytest fixtures, and script-guards runs every scripts/tests/test_*.py
with plain python3, so nothing in CI ran them; run directly, the file defines its tests and exits 0
having run none. The Mac gate's stresspy stage runs them too. The one test that needs macOS's
sandbox-exec is skipped elsewhere (skipif, not deleted). Exits with pytest's code.
"""

import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]

if __name__ == "__main__":
    sys.exit(subprocess.call([sys.executable, "-m", "pytest", "-q", str(ROOT / "tools" / "stress" / "tests")]))
