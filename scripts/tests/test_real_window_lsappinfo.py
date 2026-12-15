#!/usr/bin/env python3
"""The real-window driver reads the frontmost app's pid from lsappinfo on macOS 26 and 27 (tools/real_window/driver.py).

macOS 27 changed `lsappinfo info -only pid` from `"pid"=2429` to a record with `pid = 2429`; the driver's old
`=(\\d+)` read None, so every real-window run stopped with "pid N is not frontmost (frontmost None)" (batch 159 on
this Mac after its 27.2.1 update, and Aftermath on 27.2). Both outputs are fed here.

Pure Python standard library only (script-guards CI lane). Run: python3 scripts/tests/test_real_window_lsappinfo.py
"""
import pathlib
import sys
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[2] / "tools" / "real_window"))
import driver  # noqa: E402

MACOS_26 = '"pid"=2429\n'
MACOS_27 = ('[ NULL ]  [ NULL ]  \n    bundleID=[ NULL ] \n    bundle path=[ NULL ] \n    executable path=[ NULL ] \n'
            '    pid = 2429 !cgsConnection !signalled type=[ NULL ]  flavor=[ NULL ]  Version=[ NULL ]  Arch=!!none \n')


class LsappinfoPid(unittest.TestCase):
    def test_both_formats_give_the_pid(self):
        self.assertEqual(driver.lsappinfo_pid(MACOS_26), 2429)
        self.assertEqual(driver.lsappinfo_pid(MACOS_27), 2429)

    def test_no_pid_is_none(self):
        self.assertIsNone(driver.lsappinfo_pid(""))
        self.assertIsNone(driver.lsappinfo_pid("bundleID=[ NULL ]\n"))
        self.assertIsNone(driver.lsappinfo_pid(None))


class GateDriverOverride(unittest.TestCase):
    def test_the_gate_runs_the_batch_drivers_unless_told_otherwise(self):
        import os
        sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "gate"))
        import stages
        old = os.environ.pop("GATE_RW_DRIVER", None)
        try:
            self.assertEqual(stages.rw_driver(), "tools/real_window/driver.py")
            os.environ["GATE_RW_DRIVER"] = "/elsewhere/tools/real_window/driver.py"
            self.assertEqual(stages.rw_driver(), "/elsewhere/tools/real_window/driver.py")
        finally:
            os.environ.pop("GATE_RW_DRIVER", None)
            if old is not None:
                os.environ["GATE_RW_DRIVER"] = old


if __name__ == "__main__":
    unittest.main()
