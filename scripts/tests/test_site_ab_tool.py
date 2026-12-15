"""
test_site_ab_tool.py: runs tools/site_ab/tests (pytest) from CI's script-guards job.

Like test_stress_tool.py: the site A/B tool's tests use pytest fixtures, and nothing ran them (rule 13,
Talos's R1 on #1533). ab.py needs numpy, which the guard loop's python deliberately lacks (it exercises the
scripts' numpy-free paths), so there this file skips and says so; CI's numpy-reference step runs it again
with SITE_AB_REQUIRE_NUMPY=1, where a missing numpy is a failure, not a skip. The Mac gate's scripts stage
runs tools/site_ab/tests directly (sitepy). Exits with pytest's code.
"""

import importlib.util
import os
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]

if __name__ == "__main__":
    if importlib.util.find_spec("numpy") is None:
        if os.environ.get("SITE_AB_REQUIRE_NUMPY") == "1":
            print("FAIL: numpy is missing and SITE_AB_REQUIRE_NUMPY=1")
            sys.exit(1)
        print("SKIP: numpy is missing here; CI's numpy-reference step runs tools/site_ab/tests")
        sys.exit(0)
    sys.exit(subprocess.call([sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider", str(ROOT / "tools" / "site_ab" / "tests")]))
