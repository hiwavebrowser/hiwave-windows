"""
test_disk_leftovers_tool.py: runs tools/disk/test_leftovers.py (DISK-LEFTOVERS) from CI's script-guards job
and the Mac gate's scripts stage (pytest scripts/tests). The tool's tests are plain unittest beside the tool.
"""
import pathlib
import subprocess
import sys
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]


class DiskLeftoversTool(unittest.TestCase):
    def test_tool_tests_pass(self):
        r = subprocess.run([sys.executable, str(ROOT / "tools" / "disk" / "test_leftovers.py")],
                           capture_output=True, text=True, encoding="utf-8")
        self.assertEqual(r.returncode, 0, r.stdout[-2000:] + r.stderr[-2000:])


if __name__ == "__main__":
    unittest.main()
